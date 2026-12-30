//! Decorated far-terrain chunks kept on disk, beside a dimension's save, so a
//! world opened again shows them without generating them again. One append-only
//! file per 32x32 chunk region; a file written by another build, block registry
//! or format is replaced only on a write.
use super::{Column, Span, Surface};
use crate::fast_hash::FxBuild;
use horizon_world::{region::RegionFileId, registry::BlockStateId};
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    hash::BuildHasher,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

const MAGIC: &[u8; 4] = b"HLOD";
const FORMAT: u32 = 2;
// Store the signed region once. Each record packs its 10-bit local address
// and 22-bit (compressed length - 1) into one word followed by a CRC32.
const HEADER: u64 = 24;
const RECORD: u64 = 8;
/// Columns of a chunk are a few kilobytes deflated; anything larger is damage.
const MAX_RECORD: u32 = 1 << 22;
const MAX_RAW: usize = MAX_RECORD as usize * 8;

// A single DiskCache keeps at most 64 region handles, including during a miss.
// Only locked, current files belong in the index.
const SHARDS: usize = 8;
const REGIONS_PER_SHARD: usize = 8;
type Regions = Vec<((i32, i32), Region)>;
type Columns = Arc<[Column; 256]>;

mod entries;
use entries::{Entry, Index};

fn record_crc(key: u64, (x, z): (i32, i32), bytes: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(&key.to_le_bytes());
    crc.update(&x.to_le_bytes());
    crc.update(&z.to_le_bytes());
    crc.update(&(bytes.len() as u32).to_le_bytes());
    crc.update(bytes);
    crc.sum()
}

fn descriptor(x: i32, z: i32, len: u32) -> u32 {
    debug_assert!((1..=MAX_RECORD).contains(&len));
    ((len - 1) << 10) | ((z as u32 & 31) << 5) | (x as u32 & 31)
}

struct Region {
    key: u64,
    file: File,
    owner: RegionFileId,
    path: PathBuf,
    /// Each chunk's latest record: the offset of its deflated columns, and
    /// their length.
    index: Index,
    /// Only a complete append advances this boundary.
    end: u64,
}

impl Drop for Region {
    fn drop(&mut self) {
        // Release before closing. A fork may have copied this descriptor
        // into an unrelated child that has not reached exec yet.
        let _ = self.file.unlock();
    }
}

impl Region {
    fn current(&self) -> bool {
        self.owner.check_owner(&self.path).is_ok()
    }

    fn read(&mut self, entry: Entry) -> Option<Vec<u8>> {
        let mut bytes = vec![0; entry.len()];
        self.file.seek(SeekFrom::Start(entry.offset)).ok()?;
        self.file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }

    // A complete record header alone cannot veto a replacement. Check a cold
    // record once, including neighbours delivered without a preceding get.
    fn contains(&mut self, key: (i32, i32)) -> bool {
        let Some(entry) = self.index.get(key) else {
            return false;
        };
        if !entry.checked() {
            let Some(bytes) = self.read(entry) else {
                return true; // An I/O failure is not evidence of corrupt data.
            };
            if record_crc(self.key, key, &bytes) != entry.checksum || decode(&bytes).is_none() {
                self.index.remove(key);
                return false;
            }
            self.index.get_mut(key).unwrap().mark_checked();
        }
        true
    }
}

pub struct DiskCache {
    dir: PathBuf,
    key: u64,
    // A region's file cursor, index, append and eviction all share one lock.
    // Other shards can read and write while it waits for disk.
    regions: [Mutex<Regions>; SHARDS],
}

impl DiskCache {
    /// `key`: what the cached columns depend on (`build_key`); files with
    /// another yield a miss and are replaced only when new data is written.
    pub fn new(dir: PathBuf, key: u64) -> Self {
        Self {
            dir,
            key,
            regions: Default::default(),
        }
    }

    fn shard(&self, x: i32, z: i32) -> &Mutex<Regions> {
        let hash = FxBuild::default().hash_one((x >> 5, z >> 5));
        &self.regions[hash as usize % SHARDS]
    }

    pub fn get(&self, x: i32, z: i32) -> Option<Columns> {
        self.get_with(x, z, |bytes| decode(&bytes).map(Arc::new))
    }

    fn get_with(
        &self,
        x: i32,
        z: i32,
        materialize: impl FnOnce(Vec<u8>) -> Option<Columns>,
    ) -> Option<Columns> {
        let mut regions = self.shard(x, z).lock().ok()?;
        let region = self.region(&mut regions, x, z, false)?;
        let entry = region.index.get((x, z))?;
        let bytes = region.read(entry)?;
        drop(regions);
        let result = if record_crc(self.key, (x, z), &bytes) == entry.checksum {
            materialize(bytes)
        } else {
            None
        };
        // Decode outside the lock. A racing repair may already have appended
        // a replacement, so update only the record we actually examined.
        if (!entry.checked() || result.is_none())
            && let Ok(mut regions) = self.shard(x, z).lock()
            && let Some((_, current)) = regions.iter_mut().find(|r| r.0 == (x >> 5, z >> 5))
            && let Some(prior) = current.index.get_mut((x, z))
            && prior.offset == entry.offset
            && prior.checksum == entry.checksum
        {
            if result.is_some() {
                prior.mark_checked();
            } else {
                current.index.remove((x, z));
            }
        }
        result
    }

    fn contains(&self, x: i32, z: i32) -> bool {
        let Ok(mut regions) = self.shard(x, z).lock() else {
            return false;
        };
        self.region(&mut regions, x, z, false)
            .is_some_and(|region| region.contains((x, z)))
    }

    /// Writes a chunk not cached yet. One already cached stays as it is: the
    /// build key clears stale ones, and a generation batch hands back
    /// neighbours cached before, which appended again grew the files each
    /// session.
    pub fn put(&self, x: i32, z: i32, columns: &[Column; 256]) {
        WriteBatch::default().put(self, x, z, columns);
    }

    fn append(&self, x: i32, z: i32, record: &[u8], checksum: u32) {
        let Ok(mut regions) = self.shard(x, z).lock() else {
            return;
        };
        // Reopen once on a changed tail. A failed write may have written a
        // prefix, which must be cut off before any later record can follow.
        for _ in 0..2 {
            let Some(region) = self.region(&mut regions, x, z, true) else {
                return;
            };
            // Another sampler may have written it while this one encoded.
            if region.contains((x, z)) {
                return;
            }
            // Checking a cold duplicate can decode a full record. Recheck
            // the name at the write boundary as well as the file length.
            if region.file.seek(SeekFrom::End(0)).ok() != Some(region.end) || !region.current() {
                regions.remove(0);
                continue;
            }
            if region.file.write_all(record).is_err() {
                regions.remove(0);
                return;
            }
            let mut entry = Entry::new(
                region.end + RECORD,
                (record.len() - RECORD as usize) as u32,
                checksum,
            );
            entry.mark_checked();
            region.index.insert((x, z), entry);
            region.end += record.len() as u64;
            return;
        }
    }

    fn region<'a>(
        &self,
        regions: &'a mut Regions,
        x: i32,
        z: i32,
        create: bool,
    ) -> Option<&'a mut Region> {
        let at @ (rx, rz) = (x >> 5, z >> 5);
        // Most recent first. A hit on the current region moves nothing.
        if let Some(i) = regions.iter().position(|entry| entry.0 == at) {
            // An exclusive file lock survives a rename. Never reuse its
            // index or let it suppress an append at the new location.
            if regions[i].1.current() {
                regions[..=i].rotate_right(1);
                return Some(&mut regions[0].1);
            }
            regions.remove(i);
        }
        // A different sampler may publish a region immediately after a miss.
        // Probe again on each read, before evicting a useful open file.
        let path = self.dir.join(format!("r.{rx}.{rz}.hlod"));
        if !create && !path.try_exists().ok()? {
            return None;
        }
        if regions.len() == REGIONS_PER_SHARD {
            regions.pop(); // Close the oldest before opening the replacement.
        }
        let region = self.open(&path, at, create).ok()??;
        regions.insert(0, (at, region));
        Some(&mut regions[0].1)
    }

    fn open(
        &self,
        path: &Path,
        (rx, rz): (i32, i32),
        create: bool,
    ) -> std::io::Result<Option<Region>> {
        if create {
            std::fs::create_dir_all(&self.dir)?;
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let file = match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => options.open(path)?,
            Ok(_) => return Ok(None),
            // Never follow a dangling link when creating a new cache.
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => {
                options.create_new(true).open(path)?
            }
            Err(e) => return Err(e),
        };
        let owner = RegionFileId::of(&file)?;
        // Hold a nonblocking OS lock for the entire lifetime of the index.
        // A second sampler must never truncate the region beneath our cursor,
        // even if the replacement would have exactly the same length.
        // Contention or an unsupported lock means an uncached region.
        file.try_lock()?;
        // Acquire the guard before fallible I/O so errors also release it.
        let mut region = Region {
            key: self.key,
            file,
            owner,
            path: path.to_owned(),
            index: Index::default(),
            end: HEADER,
        };
        owner.check_owner(path)?;
        let file = &mut region.file;
        let mut header = [0; HEADER as usize];
        let size = file.metadata()?.len();
        if size >= HEADER {
            file.read_exact(&mut header)?;
        }
        let current = header[..4] == *MAGIC
            && header[4..8] == FORMAT.to_le_bytes()
            && header[8..16] == self.key.to_le_bytes()
            && header[16..20] == rx.to_le_bytes()
            && header[20..24] == rz.to_le_bytes();
        let mut at = HEADER;
        if current {
            let mut record = [0; RECORD as usize];
            while at + RECORD <= size {
                file.seek(SeekFrom::Start(at))?;
                file.read_exact(&mut record)?;
                let field = |i: usize| u32::from_le_bytes(record[i..i + 4].try_into().unwrap());
                let word = field(0);
                let len = (word >> 10) + 1;
                if at + RECORD + u64::from(len) > size {
                    break;
                }
                let x = rx * 32 + (word & 31) as i32;
                let z = rz * 32 + ((word >> 5) & 31) as i32;
                region
                    .index
                    .insert((x, z), Entry::new(at + RECORD, len, field(4)));
                at += RECORD + u64::from(len);
            }
            // A malformed length can look like a torn append while hiding
            // an intact suffix. Reading must never discard those bytes.
            // A new put reopens a changed tail in write mode before repair.
            if create && at < size {
                owner.check_owner(path)?;
                file.set_len(at)?;
            }
        } else {
            if !create {
                return Ok(None);
            }
            owner.check_owner(path)?;
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            let mut header = Vec::with_capacity(HEADER as usize);
            header.extend_from_slice(MAGIC);
            header.extend_from_slice(&FORMAT.to_le_bytes());
            header.extend_from_slice(&self.key.to_le_bytes());
            header.extend_from_slice(&rx.to_le_bytes());
            header.extend_from_slice(&rz.to_le_bytes());
            file.write_all(&header)?;
        }
        region.end = at;
        Ok(Some(region))
    }
}

/// What cached columns depend on: this build (its commit, or for a local
/// build the executable's own time, so a rebuilt generator starts afresh),
/// the block states and the biomes.
pub fn build_key(
    states: &horizon_world::registry::BlockRegistry,
    properties: &crate::assets::Properties,
    biomes: &[crate::biome::BiomeInfo],
    generation: impl std::hash::Hash,
) -> u64 {
    use horizon_world::{heightmap::HeightmapState, worldgen::terrain::TerrainBlockStates};
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    FORMAT.hash(&mut hasher);
    env!("CARGO_PKG_VERSION").hash(&mut hasher);
    match option_env!("HORIZON_COMMIT") {
        Some(commit) => commit.hash(&mut hasher),
        None => std::env::current_exe()
            .and_then(|exe| exe.metadata()?.modified())
            .ok()
            .hash(&mut hasher),
    }
    generation.hash(&mut hasher);
    // Traverse in numeric ID order, independent of any randomized map order.
    states.len().hash(&mut hasher);
    for n in 0..states.len() {
        let id = BlockStateId(n as u32);
        let state = states.state(id).expect("registry state");
        state.name.hash(&mut hasher);
        state.properties.len().hash(&mut hasher);
        for property in &state.properties {
            property.hash(&mut hasher);
        }
        let facts = properties.heightmap_state(id);
        (
            states.default_state(&state.name) == Some(id),
            facts.is_air(),
            facts.is_air_block(),
            facts.has_fluid(),
            facts.blocks_motion_in_heightmap(),
            facts.blocks_motion_in_heightmap_no_leaves(),
        )
            .hash(&mut hasher);
    }
    biomes.len().hash(&mut hasher);
    for biome in biomes {
        (
            &biome.name,
            biome.temperature.to_bits(),
            biome.frozen,
            biome.downfall.to_bits(),
            biome.precipitation,
            &biome.features,
        )
            .hash(&mut hasher);
    }
    hasher.finish()
}

// Size the exact canonical buffer before allocating. A record that the
// reader cannot represent must never suppress a later valid put.
fn raw_size<'a>(columns: impl IntoIterator<Item = &'a Column>) -> Option<usize> {
    let mut bytes = 0;
    for column in columns {
        let count = u16::try_from(column.spans.len()).ok()?;
        let prefix = match column.surface {
            None => 3,
            Some(s) if s.water.is_none() => 13,
            Some(_) => 21,
        };
        bytes += prefix + 12 * usize::from(count);
        if bytes > MAX_RAW {
            return None;
        }
    }
    Some(bytes)
}

struct ReadPayload {
    bytes: Box<[u8]>,
    columns: Weak<[Column; 256]>,
}

/// Scratch for one explicit request for generated detail. A matching
/// payload can share columns that are still alive in this delivery. Always
/// read and check the addressed record first, including on a repeat.
#[derive(Default)]
pub struct ReadBatch {
    recent: VecDeque<ReadPayload>,
    decoder: Option<flate2::Decompress>,
    raw: Vec<u8>,
}
impl ReadBatch {
    const FRAMES: usize = 16;
    const PAYLOAD: usize = 4096;
    const SCRATCH: usize = 128 * 1024;

    pub fn get(&mut self, cache: &DiskCache, x: i32, z: i32) -> Option<Columns> {
        cache.get_with(x, z, |bytes| self.read(bytes))
    }

    fn read(&mut self, bytes: Vec<u8>) -> Option<Columns> {
        if bytes.len() <= Self::PAYLOAD
            && let Some(i) = self
                .recent
                .iter()
                .position(|prior| prior.bytes.as_ref() == bytes)
        {
            if let Some(ready) = self.recent[i].columns.upgrade() {
                return Some(ready);
            }
            self.recent.remove(i);
        }
        let decoder = match self.decoder.as_mut() {
            Some(decoder) => {
                decoder.reset(false);
                decoder
            }
            None => self.decoder.insert(flate2::Decompress::new(false)),
        };
        self.raw.clear();
        self.raw.reserve_exact(8192);
        let result = decode_with(&bytes, decoder, &mut self.raw);
        if self.raw.capacity() > Self::SCRATCH {
            self.raw = Vec::new();
        }
        let columns = Arc::new(result?);
        if bytes.len() <= Self::PAYLOAD {
            if self.recent.len() == Self::FRAMES {
                self.recent.pop_front();
            }
            self.recent.push_back(ReadPayload {
                bytes: bytes.into_boxed_slice(),
                columns: Arc::downgrade(&columns),
            });
        }
        Some(columns)
    }
}

// One batch can revisit air, water or layered terrain after other chunks.
// Check every canonical byte before using an earlier compressed frame.
#[derive(Default)]
struct Recurring {
    hints: [Hint; 32],
    frames: VecDeque<Frame>,
    bytes: usize,
}

#[derive(Clone, Copy, Default)]
struct Hint {
    key: u32,
    bytes: u16,
}

struct Frame {
    raw: Box<[u8]>,
    record: Box<[u8]>,
}

impl Recurring {
    const BYTES: usize = 384 * 1024;
    const LIMIT: usize = 32;

    fn find(&self, raw: &[u8]) -> Option<&[u8]> {
        self.frames
            .iter()
            .find(|e| e.raw.as_ref() == raw)
            .map(|e| e.record.as_ref())
    }

    fn observe(&mut self, raw: &[u8], record: &[u8]) {
        if record.len() > 4096 || raw.len() > 32 * 1024 {
            return;
        }
        // Track misses that could fit in this batch. A compressed hash
        // collision can only admit a frame early. It cannot produce a hit.
        let bytes = raw.len() + record.len();
        let key = FxBuild::default().hash_one(record) as u32;
        let mut recent = 0;
        let mut seen = false;
        for hint in &self.hints {
            recent += usize::from(hint.bytes);
            if hint.bytes == 0 || recent > Self::BYTES {
                break;
            }
            if hint.key == key {
                seen = true;
                break;
            }
        }
        self.hints.copy_within(..Self::LIMIT - 1, 1);
        self.hints[0] = Hint {
            key,
            bytes: bytes as u16,
        };
        if !seen {
            return;
        }
        while self.frames.len() == Self::LIMIT || self.bytes + bytes > Self::BYTES {
            let old = self.frames.pop_front().unwrap();
            self.bytes -= old.raw.len() + old.record.len();
        }
        self.frames.push_back(Frame {
            raw: raw.into(),
            record: record.into(),
        });
        self.bytes += bytes;
    }
}

/// Temporary buffers for one delivery of generated chunks. Dropping the batch
/// frees the compressor, including when the sampler stays idle. Every put
/// checks and appends independently, with the same locking as DiskCache::put.
#[derive(Default)]
pub struct WriteBatch {
    raw: Vec<u8>,
    previous: Vec<u8>,
    recurring: Recurring,
    record: Vec<u8>,
    stream: Option<flate2::write::DeflateEncoder<Vec<u8>>>,
}

impl WriteBatch {
    /// Keep only small buffers between chunks. Large records are still
    /// written in full and use the same representation limits as reads.
    const KEEP: usize = 64 * 1024;
    const COMPARE: usize = 12 * 1024;

    pub fn put(&mut self, cache: &DiskCache, x: i32, z: i32, columns: &[Column; 256]) {
        if cache.contains(x, z) {
            return;
        }
        if let Some(checksum) = self.encode(cache.key, x, z, columns) {
            cache.append(x, z, &self.record, checksum);
        }
        // A single exceptional record must not pin its capacity for the
        // rest of the delivery. This also covers a rejected partial encode.
        if self.raw.capacity() > Self::KEEP {
            self.raw = Vec::new();
        }
        if self.record.capacity() > Self::KEEP {
            self.record = Vec::new();
            self.previous.clear();
        }
    }

    fn encode(&mut self, key: u64, x: i32, z: i32, columns: &[Column; 256]) -> Option<u32> {
        let out = &mut self.raw;
        out.clear();
        out.reserve_exact(raw_size(columns)?);
        serialize(columns, out)?;
        // Identical air, water or flat chunks can share the compressed
        // payload. Compare every canonical byte and always rebind the header
        // and checksum to the new key and position.
        let record = &mut self.record;
        if *out != self.previous {
            self.previous.clear();
            record.clear();
            if let Some(bytes) = self.recurring.find(out) {
                record.extend_from_slice(bytes);
            } else {
                record.resize(RECORD as usize, 0);
                let target = std::mem::take(record);
                let mut stream = match self.stream.take() {
                    Some(mut stream) => {
                        stream.reset(target).ok()?;
                        stream
                    }
                    None => {
                        flate2::write::DeflateEncoder::new(target, flate2::Compression::default())
                    }
                };
                stream.write_all(out).ok()?;
                // Finish before exposing the frame. Only reset if another frame
                // actually needs compression, including after a single put.
                stream.try_finish().ok()?;
                *record = std::mem::take(stream.get_mut());
                self.stream = Some(stream);
                self.recurring.observe(out, record);
            }
            if record.len() <= 256 && out.len() <= Self::COMPARE {
                std::mem::swap(out, &mut self.previous);
            }
        }
        let (header, bytes) = record.split_at_mut(RECORD as usize);
        if bytes.is_empty() || bytes.len() > MAX_RECORD as usize {
            return None;
        }
        let checksum = record_crc(key, (x, z), bytes);
        header[..4].copy_from_slice(&descriptor(x, z, bytes.len() as u32).to_le_bytes());
        header[4..].copy_from_slice(&checksum.to_le_bytes());
        Some(checksum)
    }
}

fn serialize(columns: &[Column; 256], out: &mut Vec<u8>) -> Option<()> {
    for column in columns {
        match column.surface {
            None => out.push(0),
            Some(s) => {
                out.push(1 + u8::from(s.water.is_some()));
                out.extend_from_slice(&s.height.to_le_bytes());
                out.extend_from_slice(&s.state.0.to_le_bytes());
                out.extend_from_slice(&s.biome.to_le_bytes());
                if let Some((height, state)) = s.water {
                    out.extend_from_slice(&height.to_le_bytes());
                    out.extend_from_slice(&state.0.to_le_bytes());
                }
            }
        }
        out.extend_from_slice(&(column.spans.len() as u16).to_le_bytes());
        for span in &column.spans {
            if span.min >= span.max {
                return None;
            }
            out.extend_from_slice(&span.min.to_le_bytes());
            out.extend_from_slice(&span.max.to_le_bytes());
            out.extend_from_slice(&span.state.0.to_le_bytes());
            out.extend_from_slice(&span.biome.to_le_bytes());
            out.extend_from_slice(&span.light.to_le_bytes());
        }
    }
    Some(())
}

fn decode(bytes: &[u8]) -> Option<[Column; 256]> {
    decode_with(
        bytes,
        &mut flate2::Decompress::new(false),
        &mut Vec::with_capacity(8192),
    )
}

fn decode_with(
    bytes: &[u8],
    decoder: &mut flate2::Decompress,
    raw: &mut Vec<u8>,
) -> Option<[Column; 256]> {
    // Require a complete stream consuming exactly the advertised payload.
    // A short read can otherwise still contain 256 decodable columns.
    loop {
        let before = (decoder.total_in(), decoder.total_out());
        let status = decoder
            .decompress_vec(
                &bytes[before.0 as usize..],
                raw,
                flate2::FlushDecompress::None,
            )
            .ok()?;
        if raw.len() > MAX_RAW {
            return None;
        }
        if status == flate2::Status::StreamEnd {
            if decoder.total_in() as usize != bytes.len() {
                return None;
            }
            break;
        }
        if before == (decoder.total_in(), decoder.total_out()) {
            return None;
        }
        if raw.len() == raw.capacity() {
            raw.reserve_exact(raw.len().min(MAX_RAW + 1 - raw.len()));
        }
    }
    let mut at = 0;
    let mut take = |n: usize| {
        let field = raw.get(at..at + n)?;
        at += n;
        Some(field)
    };
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column::default());
    for column in &mut columns {
        let i32_ = |b: &[u8]| i32::from_le_bytes(b.try_into().unwrap());
        let u32_ = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        let u16_ = |b: &[u8]| u16::from_le_bytes(b.try_into().unwrap());
        let i16_ = |b: &[u8]| i16::from_le_bytes(b.try_into().unwrap());
        let tag = take(1)?[0];
        if tag > 2 {
            return None;
        }
        if tag > 0 {
            let height = i32_(take(4)?);
            let state = BlockStateId(u32_(take(4)?));
            let biome = u16_(take(2)?);
            let water = if tag == 2 {
                Some((i32_(take(4)?), BlockStateId(u32_(take(4)?))))
            } else {
                None
            };
            column.surface = Some(Surface {
                height,
                state,
                water,
                biome,
            });
        }
        let count = u16_(take(2)?);
        // Reject a truncated length before reserving space for missing spans.
        let spans = take(usize::from(count) * 12)?;
        // The complete span count is known. Avoid rounding each deep
        // column up to a power of two. Short columns still fit inline.
        column.spans = super::Spans::with_capacity(count.into());
        for data in spans.as_chunks::<12>().0 {
            let span = Span {
                min: i16_(&data[..2]),
                max: i16_(&data[2..4]),
                state: BlockStateId(u32_(&data[4..8])),
                biome: u16_(&data[8..10]),
                light: u16_(&data[10..]),
            };
            if span.min >= span.max {
                return None;
            }
            column.spans.push(span);
        }
    }
    (at == raw.len()).then_some(columns)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(columns: &[Column; 256]) -> Vec<u8> {
        let mut batch = WriteBatch::default();
        batch.encode(0, 0, 0, columns).unwrap();
        batch.record.split_off(RECORD as usize)
    }

    fn columns(seed: u32) -> [Column; 256] {
        std::array::from_fn(|i| {
            let i = i as u32 + seed;
            Column {
                surface: (!i.is_multiple_of(3)).then(|| Surface {
                    height: 60 + (i % 7) as i32,
                    state: BlockStateId(i),
                    water: (i.is_multiple_of(2)).then_some((63, BlockStateId(9))),
                    biome: (i % 5) as u16,
                }),
                spans: (0..i % 4)
                    .map(|n| Span {
                        min: (n * 10) as i16 - 64,
                        max: (n * 10 + 4) as i16 - 64,
                        state: BlockStateId(n + i),
                        biome: 2,
                        light: 240,
                    })
                    .collect(),
            }
        })
    }

    fn owner_fixture(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "horizon-lod-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn read_batch_shares_equal_bodies_without_merging_the_addresses() {
        let dir = owner_fixture("batch-share");
        let cache = DiskCache::new(dir.clone(), 23);
        let mut batch = ReadBatch::default();
        let original = columns(0);
        assert!(encode(&original).len() <= 4096);
        let mut changed = original.clone();
        changed[255].spans.last_mut().unwrap().light ^= 1;
        for (x, y) in [(-1, &original), (-2, &changed), (0, &original)] {
            cache.put(x, -33, y);
        }
        let first = batch.get(&cache, -1, -33).unwrap();
        let other = batch.get(&cache, -2, -33).unwrap();
        let last = batch.get(&cache, 0, -33).unwrap();
        assert_eq!(*first, original);
        assert_eq!(*other, changed);
        assert_eq!(*last, original);
        assert!(batch.get(&cache, 1, -33).is_none());
        drop(cache);
        std::fs::remove_dir_all(dir).unwrap();
        assert!(!Arc::ptr_eq(&first, &other));
        assert!(Arc::ptr_eq(&first, &last), "allocated a second copy");
    }

    #[test]
    fn read_batch_checks_each_address_even_if_the_payload_is_identical() {
        let dir = owner_fixture("batch-crc");
        let file = dir.join("r.0.0.hlod");
        let cache = DiskCache::new(dir.clone(), 23);
        let value = columns(0);
        cache.put(0, 0, &value);
        drop(cache);
        let mut frame = std::fs::read(&file).unwrap().split_off(HEADER as usize);
        // Change the slot without rebinding its checksum.
        frame[0] = 1;
        OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(&frame)
            .unwrap();
        let cache = DiskCache::new(dir.clone(), 23);
        let mut batch = ReadBatch::default();
        let good = batch.get(&cache, 0, 0).unwrap();
        assert!(batch.get(&cache, 1, 0).is_none());
        cache.put(1, 0, &value);
        let repaired = batch.get(&cache, 1, 0).unwrap();
        assert_eq!(*repaired, value);
        drop(cache);
        std::fs::remove_dir_all(dir).unwrap();
        assert!(
            Arc::ptr_eq(&good, &repaired),
            "repair allocated a second copy"
        );
    }

    #[test]
    fn read_batch_resets_after_bad_streams_and_drops_large_buffers() {
        let mut batch = ReadBatch::default();
        let mut large = columns(0);
        let mut n = 1u32;
        for column in &mut large {
            for j in 0..48 {
                n = n.wrapping_mul(1664525).wrapping_add(1013904223);
                column.spans.push(Span {
                    min: j,
                    max: j + 1,
                    state: BlockStateId(n),
                    biome: n as u16,
                    light: (n >> 16) as u16,
                });
            }
        }
        let bytes = encode(&large);
        assert!(bytes.len() > ReadBatch::PAYLOAD);
        assert_eq!(*batch.read(bytes.clone()).unwrap(), large);
        assert!(batch.raw.capacity() <= ReadBatch::SCRATCH);
        assert!(batch.recent.is_empty());
        let mut trailing = bytes.clone();
        trailing.push(1);
        let mut truncated = bytes;
        truncated.truncate(truncated.len() / 2);
        for (i, invalid) in [trailing, truncated, vec![255], Vec::new()]
            .into_iter()
            .enumerate()
        {
            assert!(batch.read(invalid).is_none());
            assert!(batch.raw.capacity() <= ReadBatch::SCRATCH);
            let valid = columns(i as u32 + 10);
            assert_eq!(*batch.read(encode(&valid)).unwrap(), valid);
        }
    }

    #[test]
    fn read_batch_does_not_keep_dead_results_or_reuse_a_mutated_answer() {
        let mut batch = ReadBatch::default();
        let source = columns(0);
        let bytes = encode(&source);
        let mut first = batch.read(bytes.clone()).unwrap();
        assert_eq!(Arc::strong_count(&first), 1);
        let weak = Arc::downgrade(&first);
        Arc::make_mut(&mut first)[255].spans[0].light ^= 1;
        assert!(weak.upgrade().is_none());
        let clean = batch.read(bytes.clone()).unwrap();
        assert_eq!(*clean, source);
        assert_ne!(first, clean);
        for i in 1..=ReadBatch::FRAMES {
            let payload = encode(&columns(i as u32));
            assert!(payload.len() <= ReadBatch::PAYLOAD);
            batch.read(payload).unwrap();
        }
        assert_eq!(batch.recent.len(), ReadBatch::FRAMES);
        assert!(!Arc::ptr_eq(&clean, &batch.read(bytes).unwrap()));
    }

    #[test]
    fn read_batch_reopens_a_displaced_file_before_matching_bytes() {
        let dir = owner_fixture("batch-rename");
        let path = dir.join("r.-1.0.hlod");
        let cache = DiskCache::new(dir.clone(), 77);
        let mut batch = ReadBatch::default();
        cache.put(-7, 19, &columns(2));
        let old = batch.get(&cache, -7, 19).unwrap();
        std::fs::rename(&path, dir.join("old")).unwrap();
        assert!(batch.get(&cache, -7, 19).is_none());
        DiskCache::new(dir.clone(), 77).put(-7, 19, &columns(3));
        let fresh = batch.get(&cache, -7, 19).unwrap();
        assert_eq!(*old, columns(2));
        assert_eq!(*fresh, columns(3));
        drop(cache);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn region_name_controls_a_warm_hit_even_when_the_key_matches() {
        let dir = owner_fixture("replace");
        let path = dir.join("r.-1.0.hlod");
        let cache = DiskCache::new(dir.clone(), 7);
        cache.put(-7, 19, &columns(1));
        assert_eq!(*cache.get(-7, 19).unwrap(), columns(1));
        std::fs::rename(&path, dir.join("old")).unwrap();
        DiskCache::new(dir.clone(), 7).put(-7, 19, &columns(2));
        assert_eq!(*cache.get(-7, 19).expect("replacement"), columns(2));
        std::fs::rename(&path, dir.join("moved")).unwrap();
        assert!(cache.get(-7, 19).is_none());
        drop(cache);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn region_name_controls_both_duplicate_detection_and_appends() {
        let dir = owner_fixture("redirect");
        let path = dir.join("r.-1.0.hlod");
        let backup = dir.join("old");
        DiskCache::new(dir.clone(), 7).put(-7, 19, &columns(1));
        let before = std::fs::read(&path).unwrap();
        let cache = DiskCache::new(dir.clone(), 7);
        assert!(cache.get(-7, 19).is_some());
        std::fs::rename(&path, &backup).unwrap();
        DiskCache::new(dir.clone(), 7).put(-8, 19, &columns(2));
        cache.put(-7, 19, &columns(3));
        cache.put(-6, 19, &columns(4));
        drop(cache);
        assert!(std::fs::read(backup).unwrap() == before);
        let read = DiskCache::new(dir.clone(), 7);
        for (x, seed) in [(-8, 2), (-7, 3), (-6, 4)] {
            assert_eq!(*read.get(x, 19).unwrap(), columns(seed));
        }
        drop(read);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn region_name_must_be_unique_before_open_and_while_retained() {
        let dir = owner_fixture("linked");
        let path = dir.join("r.0.0.hlod");
        let backup = dir.join("backup");
        DiskCache::new(dir.clone(), 7).put(5, 1, &columns(1));
        let before = std::fs::read(&path).unwrap();
        let cache = DiskCache::new(dir.clone(), 7);
        assert!(cache.get(5, 1).is_some());
        std::fs::hard_link(&path, &backup).unwrap();
        cache.put(6, 1, &columns(2));
        assert!(cache.get(5, 1).is_none());
        drop(cache);
        DiskCache::new(dir.clone(), 8).put(6, 1, &columns(3));
        assert!(std::fs::read(&backup).unwrap() == before);
        std::fs::remove_file(backup).unwrap();
        let cache = DiskCache::new(dir.clone(), 7);
        assert_eq!(*cache.get(5, 1).unwrap(), columns(1));
        cache.put(6, 1, &columns(4));
        assert_eq!(*cache.get(6, 1).unwrap(), columns(4));
        drop(cache);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn region_name_cannot_create_a_missing_link_target() {
        let dir = owner_fixture("link");
        let path = dir.join("r.0.0.hlod");
        let other = dir.join("other");
        std::os::unix::fs::symlink(&other, &path).unwrap();
        let cache = DiskCache::new(dir.clone(), 7);
        cache.put(1, 2, &columns(1));
        assert!(!other.try_exists().unwrap());
        std::fs::write(&other, b"keep").unwrap();
        cache.put(1, 2, &columns(2));
        assert!(cache.get(1, 2).is_none());
        assert_eq!(std::fs::read(other).unwrap(), b"keep");
        drop(cache);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_files_preserve_the_bounded_open_regions() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-evict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), 7);
        let limit = SHARDS * REGIONS_PER_SHARD;
        let count = (limit * 2) as i32;
        let check_limit = || {
            for shard in &cache.regions {
                assert!(shard.lock().unwrap().len() <= REGIONS_PER_SHARD);
            }
        };
        for i in 0..count {
            cache.put(-1 - i * 32, 0, &columns(i as u32));
            check_limit();
        }
        let keys = || {
            cache.regions.each_ref().map(|shard| {
                shard
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|r| r.0)
                    .collect::<Vec<_>>()
            })
        };
        let before = keys();
        assert!(before.iter().any(|keys| keys.len() == REGIONS_PER_SHARD));
        for _ in 0..2 {
            for i in 0..count {
                assert!(cache.get(32 * i, 0).is_none());
                check_limit();
            }
            assert_eq!(keys(), before);
        }
        // A miss can become a hit without waiting for eviction.
        cache.put((count - 1) * 32, 0, &columns(9));
        assert_eq!(*cache.get((count - 1) * 32, 0).unwrap(), columns(9));
        // Reopening a displaced file must recover the original record and
        // preserve first-writer-wins, even when the new put comes before get.
        for i in 0..count {
            let x = -1 - i * 32;
            cache.put(x, 0, &columns(999));
            assert_eq!(*cache.get(x, 0).unwrap(), columns(i as u32));
            check_limit();
        }
        drop(cache);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn simultaneous_reads_and_appends_keep_one_record_per_chunk() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), 7);
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for worker in 1..=4 {
                let (cache, start) = (&cache, &start);
                scope.spawn(move || {
                    let mine = columns(worker);
                    start.wait();
                    for i in 0..8 {
                        // Race for the same chunk and interleave writes to
                        // distinct chunks that share its file cursor.
                        cache.put(0, -1, &mine);
                        cache.put(worker as i32, -1, &mine);
                        cache.put((worker as i32 + i * 4) * 32, -1, &mine);
                        assert_eq!(*cache.get(worker as i32, -1).unwrap(), mine);
                        assert!(cache.get(0, -1).is_some());
                    }
                });
            }
        });
        let first = cache.get(0, -1).unwrap();
        assert!((1..=4).any(|seed| *first == columns(seed)));
        drop(cache);
        let reopened = DiskCache::new(dir.clone(), 7);
        assert_eq!(reopened.get(0, -1).unwrap(), first);
        let mut size = HEADER + RECORD + encode(&first).len() as u64;
        for worker in 1..=4 {
            let expected = columns(worker as u32);
            assert_eq!(*reopened.get(worker, -1).unwrap(), expected);
            size += RECORD + encode(&expected).len() as u64;
        }
        assert_eq!(
            std::fs::metadata(dir.join("r.0.-1.hlod")).unwrap().len(),
            size
        );
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chunks_survive_reopening_and_a_torn_last_record() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), 7);
        assert!(cache.get(3, -40).is_none(), "nothing cached yet");
        cache.put(3, -40, &columns(0));
        cache.put(4, -40, &columns(1));
        let path = dir.join("r.0.-2.hlod");
        let size = std::fs::metadata(&path).unwrap().len();
        // A chunk cached already is not appended again.
        cache.put(3, -40, &columns(2));
        assert_eq!(*cache.get(3, -40).unwrap(), columns(0));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
        drop(cache);

        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(size + 7).unwrap();
        drop(file);
        let cache = DiskCache::new(dir.clone(), 7);
        assert_eq!(*cache.get(3, -40).unwrap(), columns(0));
        assert_eq!(*cache.get(4, -40).unwrap(), columns(1));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size + 7);
        cache.put(7, -40, &columns(4));
        let repaired = size + RECORD + encode(&columns(4)).len() as u64;
        assert_eq!(std::fs::metadata(&path).unwrap().len(), repaired);
        assert_eq!(*cache.get(7, -40).unwrap(), columns(4));
        drop(cache);

        // Reading with a different key must leave the old file byte-identical.
        let original = std::fs::read(&path).unwrap();
        let cache = DiskCache::new(dir.clone(), 8);
        assert!(cache.get(3, -40).is_none());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(
            *DiskCache::new(dir.clone(), 7).get(4, -40).unwrap(),
            columns(1)
        );
        cache.put(5, -40, &columns(3));
        assert!(cache.get(4, -40).is_none());
        assert_eq!(*cache.get(5, -40).unwrap(), columns(3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn registry_and_generation_semantics_change_the_key_even_at_equal_counts() {
        use crate::{
            assets::Properties,
            biome::{BiomeInfo, GrassModifier},
        };
        use horizon_world::registry::BlockRegistry;
        let registry = |axis: [&str; 2], default: u32| {
            let states = axis.map(|value| serde_json::json!(
                ["test:block", false, false, "", {"id":"test:block", "properties":{"axis":value}}]
            ));
            let facts = serde_json::json!({"states":states, "defaults":{"test:block":default}});
            BlockRegistry::from_facts_json(facts.to_string().as_bytes()).unwrap()
        };
        let biome = |name: &str| BiomeInfo {
            spawns: Default::default(),
            spawn_costs: Default::default(),
            creature_probability: 0.0,
            increased_fire_burnout: false,
            name: name.into(),
            temperature: 0.25,
            frozen: false,
            downfall: 0.5,
            precipitation: true,
            grass: 1,
            modifier: GrassModifier::None,
            foliage: 2,
            dry_foliage: 3,
            water: 4,
            sky: None,
            fog: None,
            water_fog: 5,
            features: vec![vec!["test:tree".into()]],
        };
        let states = registry(["x", "y"], 0);
        let facts = Properties::for_tests(&[(false, false, true, true); 2]);
        let mut biomes = [biome("test:a"), biome("test:b")];
        let key = build_key(&states, &facts, &biomes, 42);
        assert_eq!(
            key,
            build_key(&registry(["x", "y"], 0), &facts, &biomes, 42)
        );
        assert_ne!(
            key,
            build_key(&registry(["y", "x"], 0), &facts, &biomes, 42)
        );
        assert_ne!(
            key,
            build_key(&registry(["x", "y"], 1), &facts, &biomes, 42)
        );
        assert_ne!(key, build_key(&states, &facts, &biomes, 43));
        biomes.swap(0, 1);
        assert_ne!(key, build_key(&states, &facts, &biomes, 42));
        biomes.swap(0, 1);
        biomes[0].features[0][0] = "test:shrub".into();
        assert_ne!(key, build_key(&states, &facts, &biomes, 42));
    }

    #[test]
    fn interrupted_append_cannot_hide_the_next_good_record() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-torn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), 7);
        cache.put(0, 0, &columns(0));
        // Simulate short writes both within the header and within a payload
        // while this sampler still holds the pre-write index.
        let mut partial = [0; 15];
        partial[..4].copy_from_slice(&descriptor(0, 0, 100).to_le_bytes());
        for n in 1..=partial.len() {
            {
                let mut regions = cache.shard(0, 0).lock().unwrap();
                let file = &mut regions[0].1.file;
                file.seek(SeekFrom::End(0)).unwrap();
                file.write_all(&partial[..n]).unwrap();
            }
            cache.put(n as i32, 0, &columns(n as u32));
        }
        drop(cache);
        let reopened = DiskCache::new(dir.clone(), 7);
        for n in 0..=partial.len() {
            assert_eq!(*reopened.get(n as i32, 0).unwrap(), columns(n as u32));
        }
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_payload_is_replaced_even_when_put_precedes_get() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-repair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), 7);
        cache.put(0, 0, &columns(0));
        let path = dir.join("r.0.0.hlod");
        drop(cache);
        // Two complete records with malformed DEFLATE followed by a good one.
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        for x in [1_i32, 2] {
            let header = descriptor(x, 0, 3);
            let checksum = record_crc(7, (x, 0), &[255; 3]);
            f.write_all(&header.to_le_bytes()).unwrap();
            f.write_all(&checksum.to_le_bytes()).unwrap();
            f.write_all(&[255; 3]).unwrap();
        }
        drop(f);
        let cache = DiskCache::new(dir.clone(), 7);
        cache.put(3, 0, &columns(3));
        assert!(cache.get(1, 0).is_none());
        cache.put(1, 0, &columns(1));
        cache.put(2, 0, &columns(2));
        drop(cache);
        let reopened = DiskCache::new(dir.clone(), 7);
        for x in 0..4 {
            assert_eq!(*reopened.get(x, 0).unwrap(), columns(x as u32));
        }
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_length_cannot_truncate_a_region_on_read() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-length-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("r.0.0.hlod");
        let cache = DiskCache::new(dir.clone(), 7);
        cache.put(0, 0, &columns(0));
        cache.put(1, 0, &columns(1));
        drop(cache);
        let mut original = std::fs::read(&path).unwrap();
        original[HEADER as usize + 3] ^= 128;
        std::fs::write(&path, &original).unwrap();
        assert!(DiskCache::new(dir.clone(), 7).get(1, 0).is_none());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn address_damage_never_turns_one_valid_chunk_into_another() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-slot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("r.-1.0.hlod");
        DiskCache::new(dir.clone(), 7).put(-32, 0, &columns(2));
        let original = std::fs::read(&path).unwrap();
        for bit in 0..10 {
            let mut damaged = original.clone();
            damaged[HEADER as usize + bit / 8] ^= 1 << (bit % 8);
            std::fs::write(&path, damaged).unwrap();
            let cache = DiskCache::new(dir.clone(), 7);
            let x = -32 + ((1 << bit) & 31);
            let z = (1 << bit) >> 5;
            assert!(cache.get(x, z).is_none());
            assert!(cache.get(-32, 0).is_none());
            cache.put(x, z, &columns(3));
            assert_eq!(*cache.get(x, z).unwrap(), columns(3));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn next_read_observes_an_external_write_after_a_missing_or_stale_region() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-publish-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let reader = DiskCache::new(dir.clone(), 7);
        for x in [-7, 32] {
            if x == 32 {
                DiskCache::new(dir.clone(), 8).put(x, 19, &columns(2));
            }
            assert!(reader.get(x, 19).is_none());
            let writer = DiskCache::new(dir.clone(), 7);
            writer.put(x, 19, &columns(1));
            assert_eq!(*writer.get(x, 19).unwrap(), columns(1));
            drop(writer);
            assert_eq!(
                *reader.get(x, 19).expect("external publication"),
                columns(1)
            );
        }
        drop(reader);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reader_retries_after_a_busy_region_is_released_without_a_write() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let owner = DiskCache::new(dir.clone(), 7);
        let reader = DiskCache::new(dir.clone(), 7);
        owner.put(-7, 19, &columns(1));
        assert!(reader.get(-7, 19).is_none());
        drop(owner);
        assert_eq!(
            *reader.get(-7, 19).expect("owner released the file"),
            columns(1)
        );
        drop(reader);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_forked_descriptor_cannot_hold_a_dropped_region_lock() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-inherit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let owner = DiskCache::new(dir.clone(), 7);
        let reader = DiskCache::new(dir.clone(), 7);
        owner.put(-7, 19, &columns(1));
        let _inherited = {
            let mut shard = owner.shard(-7, 19).lock().unwrap();
            let region = owner.region(&mut shard, -7, 19, false).unwrap();
            region.file.try_clone().unwrap()
        };
        assert!(reader.get(-7, 19).is_none());
        drop(owner);
        assert_eq!(
            *reader.get(-7, 19).expect("region lease dropped"),
            columns(1)
        );
        drop(reader);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn busy_write_does_not_leave_an_earlier_negative_entry_in_place() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-busy-put-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let reader = DiskCache::new(dir.clone(), 45);
        assert!(reader.get(-7, 19).is_none());
        let owner = DiskCache::new(dir.clone(), 45);
        owner.put(-7, 19, &columns(1));
        reader.put(-7, 19, &columns(2));
        drop(owner);
        assert_eq!(*reader.get(-7, 19).unwrap(), columns(1));
        drop(reader);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn independent_indexes_cannot_mix_keys_and_retry_after_release() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-owner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = DiskCache::new(dir.clone(), 7);
        let next = DiskCache::new(dir.clone(), 8);
        first.put(0, 0, &columns(1));
        next.put(0, 0, &columns(2));
        assert!(next.get(0, 0).is_none());
        first.put(1, 0, &columns(3));
        assert_eq!(*first.get(0, 0).unwrap(), columns(1));
        drop(first);
        next.put(0, 0, &columns(2));
        assert!(next.get(1, 0).is_none());
        assert_eq!(*next.get(0, 0).unwrap(), columns(2));
        drop(next);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn full_negative_region_reopens_without_aliasing_or_duplicate_writes() {
        let dir = std::env::temp_dir().join(format!("horizon-lod-dense-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), 29);
        // All 1,024 slots in a scrambled order. Distinct last-column
        // sentinels distinguish omissions from swaps between two addresses.
        let sample = |i: i32| {
            let mut data: [Column; 256] = std::array::from_fn(|_| Column::default());
            data[255].surface = Some(Surface {
                state: BlockStateId(11),
                height: i - 512,
                water: None,
                biome: i as u16,
            });
            data
        };
        for i in 0..1024 {
            let k = (i * 809) % 1024;
            cache.put(-64 + k % 32, -32 + k / 32, &sample(k));
        }
        drop(cache);
        let file = dir.join("r.-2.-1.hlod");
        let before = std::fs::read(&file).unwrap();
        let cache = DiskCache::new(dir.clone(), 29);
        for k in (0..1024).rev() {
            let (x, z) = (-64 + k % 32, -32 + k / 32);
            cache.put(x, z, &sample(1025));
            assert_eq!(*cache.get(x, z).unwrap(), sample(k));
            assert!(cache.get(x + 32, z).is_none());
        }
        drop(cache);
        assert_eq!(std::fs::read(&file).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_reuses_only_the_payload_and_detects_a_change_in_the_last_field() {
        let cell = columns(1)[0].clone();
        let flat = std::array::from_fn(|_| cell.clone());
        let mut changed = flat.clone();
        changed[255].spans[0].light ^= 1;
        let mut batch = WriteBatch::default();
        for (key, x, z, input) in [
            (7, -1, -33, &flat),
            (8, -1, -33, &flat),
            (8, 1, 0, &flat),
            (8, 1, 1, &changed),
            (8, 2, 1, &flat),
        ] {
            let mut raw = Vec::new();
            serialize(input, &mut raw).unwrap();
            let mut prior = flate2::write::DeflateEncoder::new(
                vec![0; RECORD as usize],
                flate2::Compression::default(),
            );
            prior.write_all(&raw).unwrap();
            let framed = prior.finish().unwrap();
            let payload = &framed[RECORD as usize..];
            let checksum = record_crc(key, (x, z), payload);
            assert_eq!(batch.encode(key, x, z, input), Some(checksum));
            assert_eq!(batch.previous, raw);
            assert_eq!(
                &batch.record[..4],
                &descriptor(x, z, payload.len() as u32).to_le_bytes()
            );
            assert_eq!(&batch.record[4..8], &checksum.to_le_bytes());
            assert_eq!(&batch.record[8..], payload);
            assert_eq!(&decode(&batch.record[8..]).unwrap(), input);
        }
    }

    #[test]
    fn interleaved_frames_rebind_the_address_without_running_the_compressor() {
        let cell = columns(1)[0].clone();
        let first = std::array::from_fn(|_| cell.clone());
        let mut second = first.clone();
        second[255].spans[0].light ^= 1;
        let mut batch = WriteBatch::default();
        for (i, input) in [&first, &second, &first, &second].into_iter().enumerate() {
            batch.encode(7, i as i32, 4, input).unwrap();
            assert_eq!(batch.recurring.frames.len(), (i + 1).saturating_sub(2));
        }

        let mut damaged = first.clone();
        damaged[255].spans[0].max = damaged[255].spans[0].min;
        assert!(batch.encode(7, 0, 4, &damaged).is_none());
        batch.stream = None;
        for (key, x, z, input) in [
            (u64::MAX, i32::MIN, 0, &first),
            (0, -65, -33, &second),
            (19, 31, i32::MAX, &first),
        ] {
            let mut raw = Vec::new();
            serialize(input, &mut raw).unwrap();
            let mut compressor =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            compressor.write_all(&raw).unwrap();
            let payload = compressor.finish().unwrap();
            let len = payload.len() as u32;
            let mut crc = flate2::Crc::new();
            crc.update(&key.to_le_bytes());
            crc.update(&x.to_le_bytes());
            crc.update(&z.to_le_bytes());
            crc.update(&len.to_le_bytes());
            crc.update(&payload);
            let word = ((len - 1) << 10) | ((z as u32 & 31) << 5) | (x as u32 & 31);
            assert_eq!(batch.encode(key, x, z, input), Some(crc.sum()));
            assert!(batch.stream.is_none());
            assert_eq!(&batch.record[..4], &word.to_le_bytes());
            assert_eq!(&batch.record[4..8], &crc.sum().to_le_bytes());
            assert_eq!(&batch.record[8..], &payload);
            assert_eq!(&decode(&batch.record[8..]).unwrap(), input);
        }
    }

    #[test]
    fn a_repeated_hint_cannot_select_a_different_frame() {
        let mut history = Recurring::default();
        // Simulate a collision without relying on a particular hash function.
        let mut raw = [1; 768];
        let frame = [3; 64];
        let key = FxBuild::default().hash_one(frame.as_slice()) as u32;
        history.hints[0] = Hint { key, bytes: 832 };
        history.observe(&raw, &frame);
        assert_eq!(history.find(&raw), Some(frame.as_slice()));
        raw[767] ^= 1;
        assert!(history.find(&raw).is_none());
        assert!(history.find(&raw[..767]).is_none());
    }

    #[test]
    fn frame_retention_is_bounded_by_count_and_bytes() {
        let mut history = Recurring::default();
        let mut raw = vec![0; 8192];
        let mut frame = vec![0; 4096];
        for pass in 0..2 {
            for i in 0..32 {
                raw[0] = i;
                frame[8] = i;
                history.observe(&raw, &frame);
            }
            if pass == 0 {
                assert_eq!(history.frames.capacity(), 0);
            }
        }
        assert_eq!(history.bytes, Recurring::BYTES);
        assert_eq!(history.frames.len(), Recurring::LIMIT);
        for _ in 0..2 {
            history.observe(&vec![0; 32769], &frame);
            history.observe(&raw, &vec![0; 4097]);
        }
        assert_eq!(history.frames.len(), Recurring::LIMIT);
        assert_eq!(history.bytes, Recurring::BYTES);
        frame[8] = 33;
        let bigger = vec![4; 32768];
        for _ in 0..2 {
            history.observe(&bigger, &frame);
        }
        assert_eq!(history.frames.len(), 30);
        assert_eq!(history.bytes, Recurring::BYTES);
        for i in 0..32 {
            raw[0] = i;
            assert_eq!(history.find(&raw).is_some(), i >= 3);
        }
        assert_eq!(history.find(&bigger), Some(frame.as_slice()));
    }

    #[test]
    fn unrepresentable_records_cannot_block_the_next_valid_put() {
        let dir =
            std::env::temp_dir().join(format!("horizon-lod-span-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), 7);
        let mut values: [Column; 256] = std::array::from_fn(|_| Column::default());
        let span = Span {
            min: i16::MIN,
            max: i16::MAX,
            state: BlockStateId(u32::MAX),
            biome: u16::MAX,
            light: 0xbeef,
        };
        for _ in 0..u16::MAX {
            values[0].spans.push(span);
        }
        assert!(raw_size(std::iter::repeat_n(&values[0], 42)).is_some());
        assert!(raw_size(std::iter::repeat_n(&values[0], 43)).is_none());
        let mut batch = WriteBatch::default();
        batch.put(&cache, -1, 32, &values);
        assert!(batch.raw.capacity() <= WriteBatch::KEEP);
        assert!(batch.previous.is_empty());
        assert_eq!(*cache.get(-1, 32).unwrap(), values);
        let file = dir.join("r.-1.1.hlod");
        let before = std::fs::metadata(&file).unwrap().len();
        values[0].spans.push(span);
        batch.put(&cache, -2, 32, &values);
        values[0] = Column::default();
        values[0].spans.push(Span {
            min: 8,
            max: 8,
            ..span
        });
        batch.put(&cache, -3, 32, &values);
        assert_eq!(std::fs::metadata(&file).unwrap().len(), before);
        for x in [-2, -3] {
            batch.put(&cache, x, 32, &columns(9));
            assert_eq!(*cache.get(x, 32).unwrap(), columns(9));
        }
        drop(cache);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn damaged_records_read_as_missing() {
        let bytes = encode(&columns(0));
        assert_eq!(decode(&bytes).unwrap(), columns(0));
        assert!(decode(&bytes[..bytes.len() / 2]).is_none());
        assert!(decode(b"not deflate").is_none());
        assert!(decode(&bytes[..bytes.len() - 1]).is_none());
        assert!(decode(&[&bytes[..], b"extra"].concat()).is_none());
    }
}
