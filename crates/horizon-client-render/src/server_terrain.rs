//! Far terrain on servers: every chunk a server sends is kept as its
//! far-terrain summary (`lod::Column`s), on disk per server, world and
//! dimension, and drawn beyond the server's view distance on this visit and
//! the next ones. A server never sends its seed, so its
//! distant terrain can't be generated as a local world's is.
//!
//! The summaries live in Anvil region files (`r.X.Z.mca`, one NBT record a
//! chunk), under `server-terrain/<server>/<hashed seed>/<namespace>/<level>/`.
//! A chunk it doesn't have may be in the player's Bobby cache of the same
//! level (`Bobby`), only ever read; past both, the server's BlueMap may fill
//! in (`bluemap`).
use crate::{
    blocks::BlockFacts,
    bluemap::{BlueMap, Found},
    chunk::Chunk,
    fast_hash::FxHashMap,
    lod::{Column, Span, Spans, Surface, state_kinds, summarize},
    streaming::{LodDetail, LodSampler, LodSource},
};
use horizon_core::position::ChunkPos;
use horizon_world::{
    DATA_VERSION,
    compression::Compression,
    nbt::{Limits, NamedTag, Tag},
    region::{ChunkRecord, RegionFile},
    registry::BlockStateId,
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Bumped when the summary layout changes; older records are ignored.
const FORMAT: i32 = 1;
/// Decoded chunks kept in memory, and open region files.
const MAX_CHUNKS: usize = 8192;
const MAX_REGIONS: usize = 64;
/// The widest cell, in chunks, drawn from the chunks kept under it
/// (`Sampler::reduced_column`): its regions all stay open.
const MAX_KEPT_SIDE: i32 = 128;

type Columns = Arc<[Column; 256]>;
type Kept = (usize, Option<(i32, i32)>);

/// The folder of a server's terrain: its address as typed, lowercased, with
/// the default port left out, and every character a file name can't hold
/// replaced (`play.example.net:25566` → `play.example.net_25566`).
pub fn server_folder(address: &str) -> String {
    let address = address.trim().to_ascii_lowercase();
    let address = address.strip_suffix(":25565").unwrap_or(&address);
    let name: String = address
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = name.trim_matches('.');
    if name.is_empty() {
        "_".into()
    } else {
        name.into()
    }
}

/// `root/<server>/<seed>/<namespace>/<path>` for a level key
/// (`minecraft:overworld`) and the login's hashed seed, which keeps
/// the worlds behind one address (a proxy's servers, a reset) apart.
pub fn level_dir(root: &Path, address: &str, hashed_seed: i64, level: &str) -> PathBuf {
    root.join(server_folder(address))
        .join(hashed_seed.to_string())
        .join(level_path(level))
}

/// The official launcher's game folder (`HORIZON_MINECRAFT_DIR` if set),
/// where Bobby keeps its cache (`.bobby`): as
/// `horizon_prepare::artifacts::minecraft_dir` finds it, which this crate
/// can't depend on.
pub fn minecraft_dir() -> PathBuf {
    let home = || {
        let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        std::env::var_os(var).map_or_else(|| PathBuf::from("."), PathBuf::from)
    };
    if let Some(dir) = std::env::var_os("HORIZON_MINECRAFT_DIR").filter(|d| !d.is_empty()) {
        let dir = PathBuf::from(dir);
        if let Ok(rest) = dir.strip_prefix("~") {
            return home().join(rest);
        }
        return dir;
    }
    if cfg!(target_os = "macos") {
        home().join("Library/Application Support/minecraft")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map_or_else(home, PathBuf::from)
            .join(".minecraft")
    } else {
        home().join(".minecraft")
    }
}

/// Bobby's folder of a level under `root` (`.bobby`), as Bobby leaves it on
/// disk: `<address as typed, ':' as '_'>/<hashed seed>/<namespace>/<path>`.
/// Names are compared without case, and `host` and `host_25565` both stand
/// for the default port: neither was seen, so both are taken.
pub fn bobby_level_dir(
    root: &Path,
    address: &str,
    hashed_seed: i64,
    level: &str,
) -> Option<PathBuf> {
    let typed = address.trim().replace(':', "_");
    let bare = typed.strip_suffix("_25565").unwrap_or(&typed);
    if bare.is_empty() {
        return None;
    }
    let names = [bare.to_owned(), format!("{bare}_25565")];
    let mut servers: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| names.iter().any(|n| n.eq_ignore_ascii_case(name)))
        })
        .map(|entry| entry.path())
        .collect();
    servers.sort();
    servers
        .into_iter()
        .map(|server| server.join(hashed_seed.to_string()).join(level_path(level)))
        .find(|dir| dir.is_dir())
}

/// `<namespace>/<path>` of a level key.
fn level_path(level: &str) -> PathBuf {
    let (namespace, path) = level.split_once(':').unwrap_or(("minecraft", level));
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>()
            .trim_matches('.')
            .to_owned()
    };
    let mut dir = PathBuf::from(clean(namespace));
    for part in path.split('/').map(clean).filter(|p| !p.is_empty()) {
        dir.push(part);
    }
    dir
}

struct Region {
    file: RegionFile,
    present: [bool; 1024],
}

#[derive(PartialEq, Eq)]
enum Source {
    Server,
    Bobby,
}

/// Open region files by region; `None`: the file doesn't exist.
type Regions = FxHashMap<(i32, i32), Option<Region>>;

#[derive(Default)]
struct State {
    regions: Regions,
    /// Bobby's, opened read-only.
    bobby: Regions,
    /// `None`: the chunk isn't stored.
    chunks: FxHashMap<(i32, i32), Option<Columns>>,
}

/// A saved full chunk with its stored light, or `None` (`save::decode_lit`
/// in the game).
pub type DecodeChunk = Box<dyn Fn(&NamedTag) -> Option<Chunk> + Send + Sync>;

/// The chunks the player's Bobby kept of the same level: vanilla chunk NBT
/// in region files, as Bobby leaves them on disk. Only ever read; a chunk
/// far terrain needs from there is kept in the level's own folder.
pub struct Bobby {
    dir: PathBuf,
    decode: DecodeChunk,
    /// `lod::state_kinds`, to summarize its chunks as loaded ones are.
    kinds: Vec<u8>,
}

impl Bobby {
    pub fn new(dir: PathBuf, decode: DecodeChunk, facts: &BlockFacts) -> Self {
        Self {
            dir,
            decode,
            kinds: state_kinds(facts),
        }
    }
}

/// One level's stored terrain, shared by the far-terrain threads. A chunk
/// it doesn't have comes from Bobby's cache, else the server's BlueMap, if
/// the player named it or Find BlueMap found it.
pub struct ServerTerrain {
    dir: PathBuf,
    blue_map: Option<Arc<BlueMap>>,
    bobby: Option<Bobby>,
    state: Mutex<State>,
    warned: std::sync::atomic::AtomicBool,
}

impl ServerTerrain {
    pub fn new(dir: PathBuf, blue_map: Option<Arc<BlueMap>>) -> Arc<Self> {
        Self::with_bobby(dir, blue_map, None)
    }

    pub fn with_bobby(
        dir: PathBuf,
        blue_map: Option<Arc<BlueMap>>,
        bobby: Option<Bobby>,
    ) -> Arc<Self> {
        Arc::new(Self {
            dir,
            blue_map,
            bobby,
            state: Mutex::default(),
            warned: Default::default(),
        })
    }

    /// BlueMap's coarser levels at block (x, z) (a void there is `Ready`).
    fn coarser(&self, x: i32, z: i32) -> Found<Column> {
        self.blue_map
            .as_ref()
            .map_or(Found::Absent, |map| map.coarser_column(x, z))
    }

    /// A chunk's columns: stored, else BlueMap's (`Waiting`: on its way).
    fn chunk_or_map(&self, x: i32, z: i32) -> io::Result<Found<Columns>> {
        Ok(match self.try_chunk(x, z)? {
            Some(columns) => Found::Ready(columns),
            None => self
                .blue_map
                .as_ref()
                .map_or(Found::Absent, |map| map.chunk(x, z)),
        })
    }

    /// The stored chunk nearest the middle of the `side` × `side` chunks
    /// from `(x, z)`, found in the region headers without reading any.
    #[cfg(test)]
    fn nearest(&self, x: i32, z: i32, side: i32) -> Option<(i32, i32)> {
        self.kept(x, z, side).unwrap().1
    }

    /// How many of the `side` × `side` chunks from `(x, z)` are stored here
    /// or in Bobby's cache, and the one nearest their middle (`nearest`).
    fn kept(&self, x: i32, z: i32, side: i32) -> io::Result<Kept> {
        let mut state = self.state.lock().unwrap();
        let middle = (x * 2 + side, z * 2 + side);
        let mut count = 0;
        let mut best: Option<(i64, (i32, i32))> = None;
        for rz in z >> 5..=(z + side - 1) >> 5 {
            for rx in x >> 5..=(x + side - 1) >> 5 {
                let mut present = region(&mut state.regions, &self.dir, (rx, rz))?
                    .map_or([false; 1024], |r| r.present);
                if let Some(bobby) = &self.bobby
                    && let Some(theirs) = read_only(&mut state.bobby, &bobby.dir, (rx, rz))?
                {
                    for (here, there) in present.iter_mut().zip(theirs.present) {
                        *here |= there;
                    }
                }
                for (i, _) in present.iter().enumerate().filter(|(_, p)| **p) {
                    let (cx, cz) = (rx * 32 + (i % 32) as i32, rz * 32 + (i / 32) as i32);
                    if cx < x || cz < z || cx >= x + side || cz >= z + side {
                        continue;
                    }
                    count += 1;
                    let (dx, dz) = (
                        i64::from(cx * 2 + 1 - middle.0),
                        i64::from(cz * 2 + 1 - middle.1),
                    );
                    let distance = dx * dx + dz * dz;
                    if best.is_none_or(|(d, _)| distance < d) {
                        best = Some((distance, (cx, cz)));
                    }
                }
            }
        }
        Ok((count, best.map(|(_, chunk)| chunk)))
    }

    /// A stored chunk's columns, else Bobby's (kept here from then on).
    pub fn chunk(&self, x: i32, z: i32) -> Option<Columns> {
        self.try_chunk(x, z).ok().flatten()
    }

    // A failed lookup must not cache a hole or let an older source replace
    // the server's chunk. The sampler retries it like a pending map tile.
    fn try_chunk(&self, x: i32, z: i32) -> io::Result<Option<Columns>> {
        if let Some(known) = self.state.lock().unwrap().chunks.get(&(x, z)) {
            return Ok(known.clone());
        }
        let columns = match self.stored(x, z)? {
            Some(columns) => Some(columns),
            None => self.bobby_chunk(x, z)?,
        };
        let mut state = self.state.lock().unwrap();
        // Stored by another thread meanwhile (`write`): that, newer than
        // what was read here.
        if let Some(Some(stored)) = state.chunks.get(&(x, z)) {
            return Ok(Some(stored.clone()));
        }
        remember(&mut state, (x, z), columns.clone());
        Ok(columns)
    }

    /// The chunk's record in the level's own folder; one of another game
    /// version or layout is none.
    fn stored(&self, x: i32, z: i32) -> io::Result<Option<Columns>> {
        let record = {
            let mut state = self.state.lock().unwrap();
            read(
                region(&mut state.regions, &self.dir, (x >> 5, z >> 5))?,
                x,
                z,
            )?
        };
        checked_summary(record, x, z)
    }

    /// A chunk in Bobby's cache, summarized and kept here. One of another
    /// game version, or that doesn't decode, is none.
    fn bobby_chunk(&self, x: i32, z: i32) -> io::Result<Option<Columns>> {
        let Some(bobby) = &self.bobby else {
            return Ok(None);
        };
        let record = {
            let mut state = self.state.lock().unwrap();
            let key = (x >> 5, z >> 5);
            read(read_only(&mut state.bobby, &bobby.dir, key)?, x, z)?
        };
        let Some(chunk) = record
            .and_then(|r| r.nbt(Limits::default()).ok())
            .filter(|root| root.tag.get("DataVersion") == Some(&Tag::Int(DATA_VERSION)))
            .and_then(|root| (bobby.decode)(&root))
            .filter(|chunk| (chunk.x, chunk.z) == (x, z))
        else {
            return Ok(None);
        };
        let columns = summarize(&chunk, &bobby.kinds);
        self.write((x, z), &columns, Source::Bobby)
            .inspect_err(|e| self.warn_once(e))
            .map(Some)
    }

    /// A chunk couldn't be kept (disk full, a folder it can't write): said
    /// once a level, not for every chunk after.
    fn warn_once(&self, error: &std::io::Error) {
        if !self.warned.swap(true, std::sync::atomic::Ordering::Relaxed) {
            log::warn!("Horizon: far terrain can't keep the server's chunks: {error}");
        }
    }

    /// Keep a chunk's columns, unless they are what is stored already.
    pub fn store(&self, key: (i32, i32), columns: &Columns) -> std::io::Result<()> {
        let known = self.state.lock().unwrap().chunks.get(&key).cloned();
        let old = if let Some(known) = known {
            known
        } else {
            let old = self.stored(key.0, key.1)?;
            let mut state = self.state.lock().unwrap();
            if !state.chunks.contains_key(&key) {
                remember(&mut state, key, old.clone());
            }
            old
        };
        if old.is_some_and(|old| *old == **columns) {
            return Ok(());
        }
        self.write(key, columns, Source::Server).map(drop)
    }

    /// Return the winning columns. A server update may arrive while a
    /// worker decodes an older chunk, even through a different handle.
    fn write(&self, (x, z): (i32, i32), columns: &Columns, source: Source) -> io::Result<Columns> {
        let root = NamedTag {
            name: "".into(),
            tag: encode(x, z, columns),
        };
        let record = ChunkRecord::from_nbt(&root, Compression::Zlib, now(), Limits::default())?;
        let mut state = self.state.lock().unwrap();
        let key = (x >> 5, z >> 5);
        if source == Source::Bobby
            && let Some(Some(current)) = state.chunks.get(&(x, z))
        {
            return Ok(current.clone());
        }
        if region(&mut state.regions, &self.dir, key)?.is_none() {
            std::fs::create_dir_all(&self.dir)?;
            let file = RegionFile::open_writable(region_path(&self.dir, key), true)?;
            state.regions.insert(key, Some(Region::new(file)));
        }
        let region = region(&mut state.regions, &self.dir, key)?.expect("region just opened");
        // Check the live slot after opening or creating the destination.
        // Another instance may have created this file during the import.
        if source == Source::Bobby
            && let Some(newer) = checked_summary(read(Some(region), x, z)?, x, z)?
        {
            return Ok(newer);
        }
        if let Err(error) = region.file.write(ChunkPos::new(x, z), &record) {
            // A sibling slot can also invalidate the writer's allocation
            // map. Open a fresh index on the next attempt.
            state.regions.remove(&key);
            return Err(error);
        }
        region.present[slot(x, z)] = true;
        remember(&mut state, (x, z), Some(columns.clone()));
        Ok(columns.clone())
    }
}

fn region_path(dir: &Path, (rx, rz): (i32, i32)) -> PathBuf {
    dir.join(format!("r.{rx}.{rz}.mca"))
}

/// A region of `dir`, opened on first use.
fn region<'a>(
    regions: &'a mut Regions,
    dir: &Path,
    key: (i32, i32),
) -> io::Result<Option<&'a mut Region>> {
    open(regions, key, || {
        RegionFile::open_writable(region_path(dir, key), false)
    })
}

/// A region of Bobby's `dir`, opened for reading only.
fn read_only<'a>(
    regions: &'a mut Regions,
    dir: &Path,
    key: (i32, i32),
) -> io::Result<Option<&'a mut Region>> {
    open(regions, key, || RegionFile::open(region_path(dir, key)))
}

fn open(
    regions: &mut Regions,
    key: (i32, i32),
    file: impl FnOnce() -> std::io::Result<RegionFile>,
) -> io::Result<Option<&mut Region>> {
    if !regions.contains_key(&key) {
        let opened = match file() {
            Ok(file) => Some(Region::new(file)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if regions.len() >= MAX_REGIONS {
            regions.clear();
        }
        regions.insert(key, opened);
    }
    Ok(regions.get_mut(&key).and_then(Option::as_mut))
}

fn read(region: Option<&mut Region>, x: i32, z: i32) -> io::Result<Option<ChunkRecord>> {
    let Some(region) = region else {
        return Ok(None);
    };
    // The index describes the region at open time. Even a previously
    // absent slot can now be pending or contain a newly committed record.
    let record = region.file.read(ChunkPos::new(x, z))?;
    region.present[slot(x, z)] = record.is_some();
    Ok(record)
}

fn checked_summary(record: Option<ChunkRecord>, x: i32, z: i32) -> io::Result<Option<Columns>> {
    let Some(record) = record else {
        return Ok(None);
    };
    let root = record.nbt(Limits::default())?;
    let tag = &root.tag;
    if tag.get("DataVersion") != Some(&Tag::Int(DATA_VERSION))
        || tag.get("HorizonFarTerrain") != Some(&Tag::Int(FORMAT))
    {
        return Ok(None);
    }
    if tag.get("xPos") != Some(&Tag::Int(x)) || tag.get("zPos") != Some(&Tag::Int(z)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "wrong terrain chunk",
        ));
    }
    decode(tag)
        .map(Some)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid terrain summary"))
}

impl Region {
    fn new(file: RegionFile) -> Self {
        let mut present = [false; 1024];
        for (pos, _) in file.chunks() {
            present[slot(pos.x, pos.z)] = true;
        }
        Self { file, present }
    }
}

fn slot(x: i32, z: i32) -> usize {
    (x & 31) as usize + (z & 31) as usize * 32
}

fn remember(state: &mut State, key: (i32, i32), columns: Option<Columns>) {
    if state.chunks.len() >= MAX_CHUNKS {
        state.chunks.clear();
    }
    state.chunks.insert(key, columns);
}

fn now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32)
}

/// The columns as one int array: per column a surface (`0`, or `1`, height,
/// state, water flag, water height, water state, biome), the span count, and
/// three ints a span (min and max, state, biome and light).
fn encode(x: i32, z: i32, columns: &[Column; 256]) -> Tag {
    let mut ints = Vec::with_capacity(256 * 8);
    for column in columns {
        match column.surface {
            None => ints.push(0),
            Some(s) => {
                let (water, water_height, water_state) = s
                    .water
                    .map_or((0, 0, 0), |(h, state)| (1, h, state.0 as i32));
                ints.extend([
                    1,
                    s.height,
                    s.state.0 as i32,
                    water,
                    water_height,
                    water_state,
                    i32::from(s.biome),
                ]);
            }
        }
        ints.push(column.spans.len() as i32);
        for span in &column.spans {
            ints.extend([
                i32::from(span.min as u16) << 16 | i32::from(span.max as u16),
                span.state.0 as i32,
                i32::from(span.biome) << 16 | i32::from(span.light),
            ]);
        }
    }
    Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("HorizonFarTerrain", Tag::Int(FORMAT)),
        ("xPos", Tag::Int(x)),
        ("zPos", Tag::Int(z)),
        ("columns", Tag::IntArray(ints)),
    ])
}

/// `encode`'s columns, or `None` for a record of another game version or
/// layout (their block states and biomes are numbered differently).
fn decode(tag: &Tag) -> Option<Columns> {
    if tag.get("DataVersion") != Some(&Tag::Int(DATA_VERSION))
        || tag.get("HorizonFarTerrain") != Some(&Tag::Int(FORMAT))
    {
        return None;
    }
    let Some(Tag::IntArray(ints)) = tag.get("columns") else {
        return None;
    };
    let mut ints = ints.iter().copied();
    let mut next = || ints.next();
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column::default());
    for column in &mut columns {
        column.surface = match next()? {
            0 => None,
            1 => {
                let height = next()?;
                let state = BlockStateId(next()? as u32);
                let water = next()?;
                let water_height = next()?;
                let water_state = BlockStateId(next()? as u32);
                let biome = next()? as u16;
                Some(Surface {
                    height,
                    state,
                    water: (water != 0).then_some((water_height, water_state)),
                    biome,
                })
            }
            _ => return None,
        };
        let count = usize::try_from(next()?).ok().filter(|&n| n <= 4096)?;
        column.spans = Spans::with_capacity(count);
        for _ in 0..count {
            let range = next()?;
            let state = BlockStateId(next()? as u32);
            let material = next()?;
            column.spans.push(Span {
                min: (range >> 16) as i16,
                max: range as i16,
                state,
                biome: (material >> 16) as u16,
                light: material as u16,
            });
        }
    }
    next().is_none().then(|| Arc::new(columns))
}

impl LodSource for ServerTerrain {
    fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
        Box::new(Sampler {
            terrain: self,
            details: Vec::new(),
            waited: false,
        })
    }
    fn keeps_observed(&self) -> bool {
        true
    }
}

impl Sampler {
    /// For a column whose chunk of the map is on its way: its coarser
    /// levels' meanwhile, as they come first (a void there is drawn as
    /// one). None there either is a hole (`waited`: the sample isn't drawn);
    /// either way the column is sampled again when its tile arrives
    /// (`Lod::refresh`).
    fn coarser(&mut self, x: i32, z: i32) -> Column {
        match self.terrain.coarser(x, z) {
            Found::Ready(column) => column,
            Found::Waiting | Found::Absent => {
                self.waited = true;
                Column::default()
            }
        }
    }
}

struct Sampler {
    terrain: Arc<ServerTerrain>,
    details: Vec<LodDetail>,
    /// A column was left empty for BlueMap's on its way, with no coarser
    /// level to stand in (`waited`).
    waited: bool,
}

impl LodSampler for Sampler {
    fn fork(&self) -> Option<Box<dyn LodSampler>> {
        Some(Box::new(Self {
            terrain: self.terrain.clone(),
            details: Vec::new(),
            waited: false,
        }))
    }
    /// Stored chunks come back whole, else BlueMap's (its coarser levels'
    /// where the finest is out of reach); the others are known empty. One
    /// whose BlueMap tile is still downloading is asked again later.
    fn request_detail(&mut self, chunks: &[(i32, i32)], _center: [i32; 2]) {
        for &(x, z) in chunks {
            let columns = match self.terrain.chunk_or_map(x, z) {
                Ok(Found::Ready(columns)) => columns,
                Ok(Found::Waiting) | Err(_) => continue,
                Ok(Found::Absent) => Arc::new(std::array::from_fn(|_| Column::default())),
            };
            self.details.push(((x, z), columns));
        }
    }
    fn drain_details(&mut self) -> Vec<LodDetail> {
        std::mem::take(&mut self.details)
    }
    fn observed(&mut self, key: (i32, i32), columns: &Columns) {
        if let Err(e) = self.terrain.store(key, columns) {
            self.terrain.warn_once(&e);
        }
    }
    fn sample(&mut self, x: i32, z: i32) -> Option<Surface> {
        self.column(x, z).surface
    }
    fn column(&mut self, x: i32, z: i32) -> Column {
        match self.terrain.chunk_or_map(x >> 4, z >> 4) {
            Ok(Found::Ready(c)) => c[((z & 15) * 16 + (x & 15)) as usize].clone(),
            Ok(Found::Waiting) => self.coarser(x, z),
            Ok(Found::Absent) => Column::default(),
            Err(_) => self.retry(),
        }
    }
    fn waited(&mut self) -> bool {
        std::mem::take(&mut self.waited)
    }
    fn reduced_column(&mut self, x: i32, z: i32, width: i32) -> Column {
        self.try_reduced(x, z, width)
            .unwrap_or_else(|_| self.retry())
    }

    // Abort this sample at the first failed access. Otherwise a single
    // locked file can stall all 256 columns and get drawn as empty space.
    fn grid(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<Column> {
        let mut columns = Vec::with_capacity(side * side);
        for dz in 0..side {
            for dx in 0..side {
                let Ok(c) =
                    self.try_reduced(x + dx as i32 * stride, z + dz as i32 * stride, stride)
                else {
                    return Vec::new();
                };
                columns.push(c);
            }
        }
        columns
    }
}

impl Sampler {
    fn retry(&mut self) -> Column {
        self.waited = true;
        Column::default()
    }

    /// A cell of `width` blocks from one stored chunk: its own area up to a
    /// chunk, else the stored chunk nearest the cell's middle (the server
    /// sent only the chunks a player came near), when most of the cell is
    /// stored. With a BlueMap, a wider
    /// cell takes the chunk at its middle if stored, else the map's pixel
    /// there, and the nearest stored chunk only while the map has none.
    fn try_reduced(&mut self, x: i32, z: i32, width: i32) -> io::Result<Column> {
        if width <= 16 {
            let chunk = match self.terrain.chunk_or_map(x >> 4, z >> 4)? {
                Found::Ready(chunk) => chunk,
                Found::Waiting => return Ok(self.coarser(x, z)),
                Found::Absent => return Ok(Column::default()),
            };
            let width = width.max(1) as usize;
            let lx = (x & 15) as usize & !(width - 1);
            let lz = (z & 15) as usize & !(width - 1);
            return Ok(Column::reduced(&chunk, lx, lz, width));
        }
        let mut waiting = false;
        if let Some(map) = &self.terrain.blue_map {
            let (mx, mz) = ((x + width / 2) >> 4, (z + width / 2) >> 4);
            if let Some(chunk) = self.terrain.try_chunk(mx, mz)? {
                return Ok(Column::reduced(&chunk, 0, 0, 16));
            }
            match map.reduced_column(x, z, width) {
                Found::Ready(column) => return Ok(column),
                Found::Waiting => waiting = true,
                Found::Absent => {}
            }
        }
        // Only over a cell the server sent most of, as `Column::reduced`
        // keeps what fills half a cell: one chunk drawn as a whole cell stood
        // as a flat slab far wider than anything seen there, until finer
        // tiles replaced it with the nothing they know of.
        let side = width >> 4;
        // Wider cells are never mostly sent, and counting them would open
        // thousands of region files.
        if side > MAX_KEPT_SIDE {
            self.waited |= waiting;
            return Ok(Column::default());
        }
        let (count, nearest) = self.terrain.kept(x >> 4, z >> 4, side)?;
        if count * 2 >= (side * side) as usize
            && let Some((cx, cz)) = nearest
            && let Some(chunk) = self.terrain.try_chunk(cx, cz)?
        {
            return Ok(Column::reduced(&chunk, 0, 0, 16));
        }
        self.waited |= waiting;
        Ok(Column::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns() -> Columns {
        Arc::new(std::array::from_fn(|i| {
            if i % 3 == 0 {
                return Column::default();
            }
            Column {
                surface: Some(Surface {
                    height: 63 + i as i32 % 7,
                    state: BlockStateId(9 + i as u32),
                    water: (i % 2 == 0).then_some((62, BlockStateId(86))),
                    biome: (i % 5) as u16,
                }),
                spans: vec![
                    Span {
                        min: -64,
                        max: 40,
                        state: BlockStateId(1),
                        biome: 3,
                        light: 0,
                    },
                    Span {
                        min: 40,
                        max: 63 + i as i16 % 7,
                        state: BlockStateId(9),
                        biome: 7,
                        light: 0xF0,
                    },
                ]
                .into(),
            }
        }))
    }

    #[test]
    fn columns_survive_their_encoding() {
        let columns = columns();
        assert_eq!(decode(&encode(3, -4, &columns)), Some(columns));
    }

    #[test]
    fn records_of_another_version_are_ignored() {
        let mut tag = encode(0, 0, &columns());
        if let Tag::Compound(map) = &mut tag {
            map.insert("DataVersion".into(), Tag::Int(DATA_VERSION - 1));
        }
        assert_eq!(decode(&tag), None);
    }

    #[test]
    fn server_folders_are_plain_names() {
        assert_eq!(server_folder("Play.Example.net"), "play.example.net");
        assert_eq!(server_folder("play.example.net:25565"), "play.example.net");
        assert_eq!(
            server_folder("play.example.net:25566"),
            "play.example.net_25566"
        );
        assert_eq!(server_folder("[::1]:25570"), "___1__25570");
        assert_eq!(server_folder("../.."), "_");
        assert_eq!(
            level_dir(Path::new("/c"), "a", -7, "minecraft:the_nether"),
            Path::new("/c/a/-7/minecraft/the_nether")
        );
        assert_eq!(
            level_dir(Path::new("/c"), "a", 0, "mod:../../x"),
            Path::new("/c/a/0/mod/x")
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("horizon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn stored_chunks_come_back_after_a_restart() {
        let dir = scratch("server-terrain");
        let columns = columns();
        {
            let terrain = ServerTerrain::new(dir.clone(), None);
            assert_eq!(terrain.chunk(-33, 5), None);
            terrain.store((-33, 5), &columns).unwrap();
        }
        let terrain = ServerTerrain::new(dir.clone(), None);
        assert_eq!(terrain.chunk(-33, 5), Some(columns.clone()));
        assert_eq!(terrain.nearest(-64, 0, 64), Some((-33, 5)));
        assert_eq!(terrain.nearest(-32, 0, 64), None);
        let mut sampler = terrain.clone().sampler();
        assert_eq!(sampler.sample(-33 * 16 + 1, 5 * 16), columns[1].surface);
        assert_eq!(sampler.column(0, 0), Column::default());
        // One chunk doesn't stand for a far cell of 64 × 64.
        assert_eq!(sampler.reduced_column(-64 * 16, 0, 1024), Column::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn busy_open_is_neither_an_empty_detail_nor_a_missing_region() {
        let dir = scratch("server-busy-open");
        let expected = columns();
        let written = ServerTerrain::new(dir.clone(), None);
        for key in [(0, 0), (1, 1)] {
            written.store(key, &expected).unwrap();
        }
        drop(written);
        let terrain = ServerTerrain::new(dir.clone(), None);
        let mut sampler = terrain.clone().sampler();
        let pending = dir.join("r.0.0.mca.horizon-pending");
        std::fs::write(&pending, b"pending").unwrap();
        sampler.request_detail(&[(0, 0)], [0, 0]);
        assert!(sampler.drain_details().is_empty());
        assert_eq!(sampler.reduced_column(0, 0, 32), Column::default());
        assert!(sampler.waited());
        assert!(sampler.grid(0, 0, 1, 16).is_empty());
        assert!(sampler.grid(0, 0, 32, 16).is_empty());
        assert!(!terrain.state.lock().unwrap().regions.contains_key(&(0, 0)));
        assert_eq!(std::fs::read(&pending).unwrap(), b"pending");
        std::fs::remove_file(&pending).unwrap();
        sampler.request_detail(&[(0, 0)], [0, 0]);
        assert_eq!(sampler.drain_details(), vec![((0, 0), expected.clone())]);
        assert_eq!(sampler.grid(0, 0, 1, 16), expected.as_slice());
        assert_eq!(sampler.grid(-256, 0, 1, 16), vec![Column::default(); 256]);
        assert_eq!(
            sampler.reduced_column(0, 0, 32),
            Column::reduced(&expected, 0, 0, 16)
        );
        assert!(!sampler.waited());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn busy_retained_record_does_not_admit_an_older_bobby_chunk() {
        let dir = scratch("server-busy-retained");
        let (own, theirs) = (dir.join("own"), dir.join("bobby"));
        let expected = columns();
        ServerTerrain::new(own.clone(), None)
            .store((-2, 5), &expected)
            .unwrap();
        bobby_region(&theirs, &[(-2, 5), (-3, 5)], DATA_VERSION);
        let bobby = Bobby {
            dir: theirs.clone(),
            decode: Box::new(stone),
            kinds: vec![4, 1],
        };
        let terrain = ServerTerrain::with_bobby(own.clone(), None, Some(bobby));
        assert_eq!(terrain.nearest(-2, 5, 1), Some((-2, 5)));
        let path = region_path(&own, (-1, 0));
        let image = std::fs::read(&path).unwrap();
        let pending = path.with_extension("mca.horizon-pending");
        std::fs::write(&pending, b"pending").unwrap();
        assert!(terrain.chunk(-2, 5).is_none());
        let mut sampler = terrain.clone().sampler();
        assert_eq!(sampler.column(-31, 80), Column::default());
        assert!(sampler.waited());
        assert!(!terrain.state.lock().unwrap().chunks.contains_key(&(-2, 5)));
        std::fs::remove_file(&pending).unwrap();
        assert_eq!(terrain.chunk(-2, 5), Some(expected));
        assert_eq!(std::fs::read(&path).unwrap(), image);
        let pending = theirs.join("r.-1.0.mca.horizon-pending");
        std::fs::write(&pending, b"pending").unwrap();
        sampler.request_detail(&[(-3, 5)], [0, 0]);
        assert!(sampler.drain_details().is_empty());
        std::fs::remove_file(&pending).unwrap();
        assert!(terrain.chunk(-3, 5).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn server_write_wins_while_importing_into_a_missing_region() {
        check_bobby_race("terrain-import-create", false);
    }

    #[test]
    fn server_write_wins_while_importing_into_an_open_region() {
        check_bobby_race("terrain-import-open", true);
    }

    fn check_bobby_race(name: &str, existing: bool) {
        let dir = scratch(name);
        let (own, theirs) = (dir.join("own"), dir.join("bobby"));
        let expected = columns();
        let writer = ServerTerrain::new(own.clone(), None);
        if existing {
            writer.store((-1, 5), &expected).unwrap();
        }
        bobby_region(&theirs, &[(-2, 5)], DATA_VERSION);
        let bobby = Bobby {
            dir: theirs,
            decode: Box::new(move |root| {
                // A different region handle publishes during the slow decode.
                writer.store((-2, 5), &columns()).unwrap();
                stone(root)
            }),
            kinds: vec![4, 1],
        };
        let terrain = ServerTerrain::with_bobby(own.clone(), None, Some(bobby));
        let immediate = terrain.chunk(-2, 5);
        let fresh = ServerTerrain::new(own, None);
        let kept = fresh.chunk(-2, 5);
        assert!(
            kept.as_ref() == Some(&expected),
            "server record was replaced"
        );
        assert!(immediate == kept, "returned an older cache record");
        assert!(terrain.chunk(-2, 5) == kept, "cached an older record");
        if existing {
            assert!(fresh.chunk(-1, 5) == kept);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pending_slot_in_a_retained_empty_index_does_not_publish_bobby() {
        let dir = scratch("terrain-import-hole");
        let (own, theirs) = (dir.join("own"), dir.join("bobby"));
        let writer = ServerTerrain::new(own.clone(), None);
        writer.store((-1, 5), &columns()).unwrap();
        bobby_region(&theirs, &[(-2, 5)], DATA_VERSION);
        let bobby = Bobby {
            dir: theirs,
            decode: Box::new(stone),
            kinds: vec![4, 1],
        };
        let terrain = ServerTerrain::with_bobby(own.clone(), None, Some(bobby));
        assert!(terrain.chunk(-1, 5).is_some());
        let pending = own.join("r.-1.0.mca.horizon-pending");
        std::fs::write(&pending, []).unwrap();
        assert!(terrain.try_chunk(-2, 5).is_err());
        assert!(!terrain.state.lock().unwrap().chunks.contains_key(&(-2, 5)));
        std::fs::remove_file(pending).unwrap();
        writer.store((-2, 5), &columns()).unwrap();
        assert!(terrain.chunk(-2, 5) == Some(columns()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_mismatched_server_summary_cannot_represent_its_neighbor() {
        let dir = scratch("terrain-wrong-position");
        std::fs::create_dir_all(&dir).unwrap();
        let path = region_path(&dir, (-1, 0));
        let root = NamedTag {
            name: "".into(),
            tag: encode(-3, 5, &columns()),
        };
        let record = ChunkRecord::from_nbt(&root, Compression::Zlib, 0, Limits::default()).unwrap();
        let mut file = RegionFile::open_writable(&path, true).unwrap();
        file.write(ChunkPos::new(-2, 5), &record).unwrap();
        let terrain = ServerTerrain::new(dir.clone(), None);
        assert!(terrain.try_chunk(-2, 5).is_err());
        assert!(!terrain.state.lock().unwrap().chunks.contains_key(&(-2, 5)));
        let root = NamedTag {
            name: "".into(),
            tag: encode(-2, 5, &columns()),
        };
        let fixed = ChunkRecord::from_nbt(&root, Compression::Zlib, 1, Limits::default()).unwrap();
        file.write(ChunkPos::new(-2, 5), &fixed).unwrap();
        assert!(terrain.chunk(-2, 5) == Some(columns()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wide_cells_are_drawn_where_most_of_them_was_kept() {
        let dir = scratch("server-terrain-wide");
        let columns = columns();
        let terrain = ServerTerrain::new(dir.clone(), None);
        let mut sampler = terrain.clone().sampler();
        // A cell of 4 × 4 chunks, and a chunk of it kept.
        terrain.store((2, 1), &columns).unwrap();
        assert_eq!(sampler.reduced_column(0, 0, 64), Column::default());
        for (x, z) in [(0, 0), (1, 0), (2, 0), (3, 0), (0, 1), (1, 1)] {
            terrain.store((x, z), &columns).unwrap();
            assert_eq!(sampler.reduced_column(0, 0, 64), Column::default());
        }
        // Half of it: drawn from the kept chunk nearest its middle.
        terrain.store((2, 2), &columns).unwrap();
        assert_eq!(
            sampler.reduced_column(0, 0, 64),
            Column::reduced(&columns, 0, 0, 16)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Far terrain samples a cell before the server sent its chunk, then
    /// again once it is kept: nothing remembers the empty sample.
    #[test]
    fn a_chunk_kept_after_an_empty_sample_is_sampled_next_time() {
        let dir = scratch("server-terrain-late");
        let columns = columns();
        let terrain = ServerTerrain::new(dir.clone(), None);
        let mut sampler = terrain.clone().sampler();
        let mut other = sampler.fork().expect("a sampling thread's own");
        for width in [1, 4, 16] {
            assert_eq!(other.reduced_column(-16, 32, width), Column::default());
        }
        assert_eq!(other.grid(-16, 32, 1, 16), vec![Column::default(); 256]);
        // `Job::Observe` stores it on the far-terrain worker.
        sampler.observed((-1, 2), &columns);
        assert_eq!(other.grid(-16, 32, 1, 16), columns.to_vec());
        assert_eq!(
            other.reduced_column(-16, 32, 16),
            Column::reduced(&columns, 0, 0, 16)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bobby_folders_follow_the_address_as_typed() {
        let root = scratch("bobby-folders");
        for dir in [
            "127.0.0.1/-9030034075591913594/minecraft/overworld",
            "127.0.0.1/-9030034075591913594/minecraft/the_nether",
            "127.0.0.1/4696776658964135993/minecraft/overworld",
            "localhost_25566/-7181178862026813658/minecraft/overworld",
            "Play.Example.net_25565/5/minecraft/overworld",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let find = |address: &str, seed: i64, level: &str| {
            bobby_level_dir(&root, address, seed, level)
                .map(|dir| dir.strip_prefix(&root).unwrap().to_owned())
        };
        let overworld = "minecraft:overworld";
        let first = Some(PathBuf::from(
            "127.0.0.1/-9030034075591913594/minecraft/overworld",
        ));
        assert_eq!(find("127.0.0.1", -9030034075591913594, overworld), first);
        assert_eq!(
            find("127.0.0.1:25565", -9030034075591913594, overworld),
            first
        );
        assert_eq!(
            find("127.0.0.1", -9030034075591913594, "minecraft:the_nether"),
            Some(PathBuf::from(
                "127.0.0.1/-9030034075591913594/minecraft/the_nether"
            ))
        );
        assert_eq!(
            find("127.0.0.1", 4696776658964135993, overworld),
            Some(PathBuf::from(
                "127.0.0.1/4696776658964135993/minecraft/overworld"
            ))
        );
        let other_port = Some(PathBuf::from(
            "localhost_25566/-7181178862026813658/minecraft/overworld",
        ));
        assert_eq!(
            find("localhost:25566", -7181178862026813658, overworld),
            other_port
        );
        assert_eq!(
            find("LocalHost:25566", -7181178862026813658, overworld),
            other_port
        );
        assert_eq!(
            find("play.example.net", 5, overworld),
            Some(PathBuf::from(
                "Play.Example.net_25565/5/minecraft/overworld"
            ))
        );
        // Another world behind the address, another dimension, another port.
        assert_eq!(find("127.0.0.1", 1111, overworld), None);
        assert_eq!(
            find("127.0.0.1", -9030034075591913594, "minecraft:the_end"),
            None
        );
        assert_eq!(find("localhost", -7181178862026813658, overworld), None);
        assert_eq!(
            find("localhost:25567", -7181178862026813658, overworld),
            None
        );
        assert_eq!(find("", 0, overworld), None);
        assert_eq!(
            bobby_level_dir(&root.join("none"), "127.0.0.1", 0, overworld),
            None
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A Bobby-shaped region of chunk records, written with `version`.
    fn bobby_region(dir: &Path, chunks: &[(i32, i32)], version: i32) {
        std::fs::create_dir_all(dir).unwrap();
        let (rx, rz) = (chunks[0].0 >> 5, chunks[0].1 >> 5);
        let mut file = RegionFile::open_writable(region_path(dir, (rx, rz)), true).unwrap();
        for &(x, z) in chunks {
            let root = NamedTag {
                name: "".into(),
                tag: Tag::compound([
                    ("DataVersion", Tag::Int(version)),
                    ("Status", Tag::String("full".into())),
                    ("xPos", Tag::Int(x)),
                    ("zPos", Tag::Int(z)),
                ]),
            };
            let record = ChunkRecord::from_nbt(&root, Compression::Zlib, 0, Limits::default());
            file.write(ChunkPos::new(x, z), &record.unwrap()).unwrap();
        }
    }

    /// Stone from y 60 to 70 in every column (the game decodes vanilla chunk NBT
    /// with `save::decode_lit`; its palettes are tested there).
    fn stone(root: &NamedTag) -> Option<Chunk> {
        let (Some(Tag::Int(x)), Some(Tag::Int(z))) = (root.tag.get("xPos"), root.tag.get("zPos"))
        else {
            return None;
        };
        let mut chunk = Chunk::empty(*x, *z);
        for i in 0..256 {
            for y in 60..70 {
                chunk.set(i & 15, y, i >> 4, 1);
            }
        }
        Some(chunk)
    }

    #[test]
    fn chunks_only_bobby_has_are_read_once_and_kept() {
        let dir = scratch("server-terrain-bobby");
        let (own, theirs) = (dir.join("own"), dir.join("bobby"));
        bobby_region(&theirs, &[(-3, 5), (-2, 5), (-1, 6)], DATA_VERSION);
        bobby_region(&theirs.join("old"), &[(-3, 5)], DATA_VERSION - 1);
        let region = region_path(&theirs, (-1, 0));
        let before = std::fs::read(&region).unwrap();
        // State 0 air, state 1 a kept block (`lod::state_kinds`).
        let bobby = |dir: &Path| Bobby {
            dir: dir.to_owned(),
            decode: Box::new(stone),
            kinds: vec![4, 1],
        };
        let terrain = ServerTerrain::with_bobby(own.clone(), None, Some(bobby(&theirs)));
        // Counted for wide cells before they are read.
        assert_eq!(terrain.kept(-4, 4, 4).unwrap(), (3, Some((-3, 5))));
        let expected = summarize(
            &stone(&NamedTag {
                name: "".into(),
                tag: Tag::compound([("xPos", Tag::Int(-2)), ("zPos", Tag::Int(5))]),
            })
            .unwrap(),
            &[4, 1],
        );
        assert!(expected[0].surface.is_some());
        assert_eq!(terrain.chunk(-2, 5), Some(expected.clone()));
        assert_eq!(terrain.chunk(-2, 6), None);
        let mut sampler = terrain.clone().sampler();
        assert_eq!(sampler.column(-2 * 16 + 3, 5 * 16), expected[3]);
        drop(sampler);
        drop(terrain);
        // Kept in the level's own folder; Bobby's left as it was.
        let kept = ServerTerrain::new(own.clone(), None);
        assert_eq!(kept.chunk(-2, 5), Some(expected));
        assert_eq!(kept.chunk(-3, 5), None);
        assert_eq!(std::fs::read(&region).unwrap(), before);
        // Another game version's chunk is none.
        let old =
            ServerTerrain::with_bobby(dir.join("own-old"), None, Some(bobby(&theirs.join("old"))));
        assert_eq!(old.chunk(-3, 5), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
