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

fn different_columns() -> Columns {
    let mut columns = (*columns()).clone();
    for column in &mut columns {
        if let Some(surface) = &mut column.surface {
            surface.height += 20;
        }
    }
    Arc::new(columns)
}

fn store_four(terrain: &ServerTerrain, columns: &Columns) {
    for x in 0..4 {
        terrain.store((x, 0), columns).unwrap();
    }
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
        let terrain = ServerTerrain::new(dir.clone());
        assert_eq!(terrain.chunk(-33, 5), None);
        terrain.store((-33, 5), &columns).unwrap();
    }
    let terrain = ServerTerrain::new(dir.clone());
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
fn matching_rejoin_keeps_a_seedless_cache() {
    let dir = scratch("server-terrain-match");
    let columns = columns();
    let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
    store_four(&terrain, &columns);
    drop(terrain);

    let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
    assert!(terrain.chunk(0, 0).is_none());
    store_four(&terrain, &columns);
    assert!(!terrain.invalidated());
    assert!(terrain.chunk(0, 0).is_some());
    assert!(dir.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn different_seedless_world_drops_the_cache_after_three_chunks() {
    let dir = scratch("server-terrain-mismatch");
    let columns = columns();
    let different = different_columns();
    let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
    store_four(&terrain, &columns);
    drop(terrain);

    let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
    terrain.store((0, 0), &different).unwrap();
    assert!(!terrain.invalidated());
    terrain.store((1, 0), &different).unwrap();
    terrain.store((2, 0), &different).unwrap();
    terrain.store((3, 0), &different).unwrap();
    assert!(terrain.invalidated());
    assert!(!dir.exists());
    terrain.store((4, 0), &columns).unwrap();
    assert!(terrain.chunk(0, 0).is_none());
    assert!(!dir.exists());
}

#[test]
fn surface_state_changes_reject_same_height_worlds() {
    let dir = scratch("server-terrain-state-mismatch");
    let original = columns();
    let mut changed = (*original).clone();
    for column in &mut changed {
        if let Some(surface) = &mut column.surface {
            surface.state = BlockStateId(surface.state.0 + 1);
        }
    }
    let changed = Arc::new(changed);
    let terrain = ServerTerrain::new(dir.clone());
    store_four(&terrain, &original);
    drop(terrain);
    let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
    for x in 0..4 {
        terrain.store((x, 0), &changed).unwrap();
    }
    assert!(terrain.invalidated());
    assert!(!dir.exists());
}

#[test]
fn edited_chunks_are_tolerated_when_most_overlaps_match() {
    let dir = scratch("server-terrain-edits");
    let original = columns();
    let edited = different_columns();
    let terrain = ServerTerrain::new(dir.clone());
    store_four(&terrain, &original);
    drop(terrain);
    let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
    terrain.store((0, 0), &edited).unwrap();
    terrain.store((1, 0), &edited).unwrap();
    terrain.store((2, 0), &original).unwrap();
    terrain.store((3, 0), &original).unwrap();
    assert!(!terrain.invalidated());
    assert!(terrain.validation_accepted());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn unmatched_chunks_do_not_end_validation_or_write() {
    let dir = scratch("server-terrain-no-overlap");
    let original = columns();
    let terrain = ServerTerrain::new(dir.clone());
    store_four(&terrain, &original);
    drop(terrain);
    let before = std::fs::read_dir(&dir).unwrap().count();
    let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
    terrain.store((20, 0), &original).unwrap();
    assert!(!terrain.validation_accepted());
    assert!(terrain.chunk(20, 0).is_none());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_smaller_budget_keeps_recent_observations_and_the_validation_evidence() {
    let dir = scratch("server-terrain-validation-budget");
    let original = columns();
    let edited = different_columns();
    store_four(&ServerTerrain::new(dir.clone()), &original);
    let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
    terrain.store((0, 0), &original).unwrap();
    for x in 10..=12 {
        terrain.store((x, 0), &original).unwrap();
    }
    terrain.store((10, 0), &edited).unwrap();
    // Only two summaries fit now. The edit is newer than 11 and 12.
    terrain.state.lock().unwrap().pending.trim(2);
    assert!(!terrain.validation_accepted());
    assert!(ServerTerrain::new(dir.clone()).chunk(10, 0).is_none());
    // The match at 0 still counts even though its summary is gone.
    for x in 1..4 {
        terrain.store((x, 0), &original).unwrap();
    }
    assert!(terrain.validation_accepted());
    drop(terrain);
    let reopened = ServerTerrain::new(dir.clone());
    assert_eq!(reopened.chunk(10, 0), Some(edited));
    assert_eq!(reopened.chunk(11, 0), None);
    assert_eq!(reopened.chunk(12, 0), Some(original));
    drop(reopened);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn new_observation_wins_while_a_buffered_chunk_is_being_encoded() {
    let dir = scratch("server-terrain-flush-race");
    let terrain = ServerTerrain::new(dir.clone());
    let stale = columns();
    let newer = different_columns();
    // Pause the flusher after taking its snapshot, then evict the new
    // observation from memory to exercise the durable ordering guarantee.
    terrain
        .state
        .lock()
        .unwrap()
        .pending
        .insert((3, 0), &stale, 1);
    terrain.store((3, 0), &newer).unwrap();
    terrain.state.lock().unwrap().chunks.clear();
    terrain.write((3, 0), &stale, Source::Buffered).unwrap();
    drop(terrain);
    assert_eq!(ServerTerrain::new(dir.clone()).chunk(3, 0), Some(newer));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_region_does_not_discard_later_pending_chunks() {
    let dir = scratch("server-terrain-flush-error");
    let original = columns();
    store_four(&ServerTerrain::new(dir.clone()), &original);
    let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
    std::fs::create_dir(region_path(&dir, (1, 0))).unwrap();
    terrain.store((32, 0), &original).unwrap();
    terrain.store((64, 0), &original).unwrap();
    for x in 0..3 {
        terrain.store((x, 0), &original).unwrap();
    }
    assert!(terrain.store((3, 0), &original).is_err());
    drop(terrain);
    assert_eq!(ServerTerrain::new(dir.clone()).chunk(64, 0), Some(original));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pending_budget_counts_heap_storage_even_when_spans_have_spare_capacity() {
    let mut pending = Pending::default();
    let first = columns();
    let weak = Arc::downgrade(&first);
    pending.insert((0, 0), &first, 2);
    drop(first);
    let mut second = columns();
    Arc::make_mut(&mut second)[0].spans.reserve(32);
    pending.insert((1, 0), &second, 2);
    assert!(weak.upgrade().is_none(), "the oldest summary was released");
    assert_eq!(pending.pop_front(), Some(((1, 0), second)));
}

#[test]
fn duplicate_overlap_does_not_validate() {
    let dir = scratch("server-terrain-duplicate");
    let columns = columns();
    let terrain = ServerTerrain::new(dir.clone());
    store_four(&terrain, &columns);
    drop(terrain);
    let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
    for _ in 0..4 {
        terrain.store((0, 0), &columns).unwrap();
    }
    assert!(!terrain.validation_accepted());
    assert!(terrain.chunk(0, 0).is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn wide_cells_are_drawn_where_most_of_them_was_kept() {
    let dir = scratch("server-terrain-wide");
    let columns = columns();
    let terrain = ServerTerrain::new(dir.clone());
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
    let terrain = ServerTerrain::new(dir.clone());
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
    let terrain = ServerTerrain::with_bobby(own.clone(), Some(bobby(&theirs)));
    // Counted for wide cells before they are read.
    assert_eq!(terrain.kept(-4, 4, 4), (3, Some((-3, 5))));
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
    let kept = ServerTerrain::new(own.clone());
    assert_eq!(kept.chunk(-2, 5), Some(expected));
    assert_eq!(kept.chunk(-3, 5), None);
    assert_eq!(std::fs::read(&region).unwrap(), before);
    // Another game version's chunk is none.
    let old = ServerTerrain::with_bobby(dir.join("own-old"), Some(bobby(&theirs.join("old"))));
    assert_eq!(old.chunk(-3, 5), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[derive(Default)]
struct FakeRemoteState {
    grid_calls: usize,
    detail_requests: Vec<Vec<(i32, i32)>>,
    observed: Vec<(i32, i32)>,
    approximate: Vec<bool>,
    forks_left: usize,
    fail_grid: bool,
    details: Vec<LodDetail>,
}

struct FakeRemote {
    column: Column,
    waiting: Option<usize>,
    state: Mutex<FakeRemoteState>,
}

impl FakeRemote {
    fn new(state_id: u32, height: i32, waiting: Option<usize>, forks: usize) -> Arc<Self> {
        Arc::new(Self {
            column: Column {
                surface: Some(Surface {
                    height,
                    state: BlockStateId(state_id),
                    water: None,
                    biome: 2,
                }),
                spans: vec![Span {
                    min: -64,
                    max: height as i16,
                    state: BlockStateId(state_id),
                    biome: 2,
                    light: 0xF0,
                }]
                .into(),
            },
            waiting,
            state: Mutex::new(FakeRemoteState {
                forks_left: forks,
                ..Default::default()
            }),
        })
    }
}

struct FakeRemoteSampler {
    source: Arc<FakeRemote>,
}

impl LodSource for FakeRemote {
    fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
        Box::new(FakeRemoteSampler { source: self })
    }
    fn waiting_samplers(&self) -> Option<usize> {
        self.waiting
    }
}

impl LodSampler for FakeRemoteSampler {
    fn fork(&self) -> Option<Box<dyn LodSampler>> {
        let mut state = self.source.state.lock().unwrap();
        if state.forks_left == 0 {
            return None;
        }
        state.forks_left -= 1;
        Some(Box::new(Self {
            source: self.source.clone(),
        }))
    }
    fn request_detail(&mut self, chunks: &[(i32, i32)], _center: [i32; 2]) {
        self.source
            .state
            .lock()
            .unwrap()
            .detail_requests
            .push(chunks.to_vec());
    }
    fn drain_details(&mut self) -> Vec<LodDetail> {
        std::mem::take(&mut self.source.state.lock().unwrap().details)
    }
    fn observed(&mut self, key: (i32, i32), _columns: &Columns) {
        self.source.state.lock().unwrap().observed.push(key);
    }
    fn set_approximate(&mut self, approximate: bool) {
        self.source
            .state
            .lock()
            .unwrap()
            .approximate
            .push(approximate);
    }
    fn sample(&mut self, _x: i32, _z: i32) -> Option<Surface> {
        self.source.column.surface
    }
    fn grid(&mut self, _x: i32, _z: i32, _stride: i32, side: usize) -> Vec<Column> {
        let mut state = self.source.state.lock().unwrap();
        state.grid_calls += 1;
        if state.fail_grid {
            return Vec::new();
        }
        vec![self.source.column.clone(); side * side]
    }
}

#[test]
fn overlay_local_chunks_override_fallback_and_unobserved_fall_back() {
    let dir = scratch("server-terrain-overlay-basic");
    let local_cols = columns();
    let terrain = ServerTerrain::new(dir.clone());
    // Store chunk (-1, 0) locally; chunk (0, 0) stays unobserved.
    // Note: index 0 in `columns()` is `Column::default()` (empty/void),
    // which must still win over the non-empty fallback.
    terrain.store((-1, 0), &local_cols).unwrap();

    let fallback = FakeRemote::new(99, 80, Some(16), 1);
    let overlay = terrain.overlay(fallback.clone());
    let mut sampler = overlay.sampler();

    // Local chunk wins (including empty column at local offset 0).
    assert_eq!(sampler.sample(-16, 0), None);
    assert_eq!(sampler.column(-16, 0), Column::default());
    assert_eq!(sampler.sample(-15, 0), local_cols[1].surface);
    // Unobserved chunk falls back to remote.
    assert_eq!(sampler.sample(0, 0), fallback.column.surface);
    assert_eq!(sampler.column(0, 0), fallback.column);

    // Fully-local level-0 grid returns directly without hitting fallback.
    let full_local = sampler.grid(-16, 0, 1, 16);
    assert_eq!(full_local, local_cols.to_vec());
    assert_eq!(fallback.state.lock().unwrap().grid_calls, 0);

    // Fully-unobserved grid delegates directly to fallback.
    let full_remote = sampler.grid(0, 0, 1, 16);
    assert_eq!(full_remote, vec![fallback.column.clone(); 256]);
    assert_eq!(fallback.state.lock().unwrap().grid_calls, 1);

    // Partially-observed grid (stride=2: covers chunks (-1,0) and (0,0) along x)
    // overrides local cells and keeps fallback for unobserved cells.
    let partial = sampler.grid(-16, 0, 2, 16);
    assert_eq!(partial.len(), 256);
    assert_eq!(fallback.state.lock().unwrap().grid_calls, 2);
    // dx=0 (wx=-16) is local chunk (-1, 0).
    assert_eq!(partial[0], Column::reduced(&local_cols, 0, 0, 2));
    // dx=8 (wx=0) is unobserved chunk (0, 0) -> fallback.
    assert_eq!(partial[8], fallback.column);

    // If fallback fails on a partially-observed tile, return empty so Lod retries.
    fallback.state.lock().unwrap().fail_grid = true;
    assert!(sampler.grid(-16, 0, 2, 16).is_empty());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn overlay_request_detail_emits_only_local_chunks_and_forwards_missing() {
    let dir = scratch("server-terrain-overlay-detail");
    let local_cols = columns();
    let terrain = ServerTerrain::new(dir.clone());
    terrain.store((0, 0), &local_cols).unwrap();

    let fallback = FakeRemote::new(77, 64, Some(8), 2);
    let fallback_detail = ((2, 0), different_columns());
    fallback
        .state
        .lock()
        .unwrap()
        .details
        .push(fallback_detail.clone());

    let mut sampler = terrain.overlay(fallback.clone()).sampler();
    sampler.request_detail(&[(0, 0), (1, 0)], [0, 0]);

    // Only (1, 0) is forwarded; (0, 0) is answered locally without emitting
    // empty defaults for (1, 0).
    assert_eq!(
        fallback.state.lock().unwrap().detail_requests,
        vec![vec![(1, 0)]]
    );
    let drained = sampler.drain_details();
    assert_eq!(drained.len(), 2);
    assert_eq!(drained[0], ((0, 0), local_cols));
    assert_eq!(drained[1], fallback_detail);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn overlay_observed_edits_propagate_and_metadata_delegates() {
    let dir = scratch("server-terrain-overlay-observed");
    let original = columns();
    let edited = different_columns();
    let terrain = ServerTerrain::new(dir.clone());
    terrain.store((2, 3), &original).unwrap();

    let fallback = FakeRemote::new(55, 70, Some(12), 1);
    let overlay = terrain.clone().overlay(fallback.clone());
    assert!(overlay.keeps_observed());
    assert_eq!(overlay.waiting_samplers(), Some(12));

    let mut sampler = overlay.clone().sampler();
    assert!(sampler.fork().is_some());
    assert!(sampler.fork().is_none(), "must honor fallback fork cap");
    sampler.set_approximate(true);
    assert_eq!(fallback.state.lock().unwrap().approximate, vec![true]);

    // Initial read serves original local chunk.
    assert_eq!(sampler.sample(2 * 16 + 1, 3 * 16), original[1].surface);

    // Observing an edit updates local storage and overrides immediately.
    sampler.observed((2, 3), &edited);
    assert_eq!(fallback.state.lock().unwrap().observed, vec![(2, 3)]);
    assert_eq!(sampler.sample(2 * 16 + 1, 3 * 16), edited[1].surface);
    assert_eq!(sampler.grid(2 * 16, 3 * 16, 1, 16), edited.to_vec());

    // Also persists to disk.
    drop(sampler);
    drop(overlay);
    drop(terrain);
    let reopened = ServerTerrain::new(dir.clone());
    assert_eq!(reopened.chunk(2, 3), Some(edited));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn overlay_coarse_grid_uses_majority_threshold_and_falls_back_otherwise() {
    let dir = scratch("server-terrain-overlay-coarse");
    let local_cols = columns();
    let terrain = ServerTerrain::new(dir.clone());
    // Cell (0, 0) at stride=32 covers 2x2 chunks: (0,0), (1,0), (0,1), (1,1).
    // Store 1 chunk there (1*2 < 4) -> fallback.
    terrain.store((0, 0), &local_cols).unwrap();
    // Cell (1, 0) at stride=32 covers (2,0), (3,0), (2,1), (3,1).
    // Store 2 chunks there (2*2 >= 4) -> local reduced.
    terrain.store((2, 0), &local_cols).unwrap();
    terrain.store((3, 0), &local_cols).unwrap();

    let fallback = FakeRemote::new(42, 60, Some(8), 0);
    let mut sampler = terrain.overlay(fallback.clone()).sampler();

    let grid = sampler.grid(0, 0, 32, 2);
    assert_eq!(grid.len(), 4);
    assert_eq!(grid[0], fallback.column);
    assert_eq!(grid[1], Column::reduced(&local_cols, 0, 0, 16));
    assert_eq!(grid[2], fallback.column);
    assert_eq!(grid[3], fallback.column);
    assert_eq!(sampler.reduced_column(0, 0, 32), fallback.column);
    assert_eq!(
        sampler.reduced_column(32, 0, 32),
        Column::reduced(&local_cols, 0, 0, 16)
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn overlay_validation_pending_and_invalidation_fall_back_cleanly() {
    let dir = scratch("server-terrain-overlay-validate");
    let cached = columns();
    let different = different_columns();
    let seed = ServerTerrain::new(dir.clone());
    store_four(&seed, &cached);
    drop(seed);

    let fallback = FakeRemote::new(88, 90, Some(8), 0);
    let validating = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
    let overlay = validating.overlay(fallback.clone());
    let mut sampler = overlay.clone().sampler();

    // While validation is pending, reads fall back to remote without leaking unvalidated data.
    assert_eq!(sampler.sample(1, 0), fallback.column.surface);
    assert_eq!(
        sampler.grid(0, 0, 1, 16),
        vec![fallback.column.clone(); 256]
    );
    sampler.request_detail(&[(0, 0)], [0, 0]);
    assert!(sampler.drain_details().is_empty());
    assert_eq!(
        fallback.state.lock().unwrap().detail_requests,
        vec![vec![(0, 0)]]
    );

    // Four mismatching overlaps invalidate and delete the cache, while fallback stays intact.
    for x in 0..4 {
        sampler.observed((x, 0), &different);
    }
    assert!(overlay.invalidated());
    assert!(!dir.exists());
    assert_eq!(sampler.sample(1, 0), fallback.column.surface);
    assert_eq!(
        sampler.grid(0, 0, 1, 16),
        vec![fallback.column.clone(); 256]
    );
}
