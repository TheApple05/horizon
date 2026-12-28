//! Real region writes, decoder and saved-grid overlays, with three synthetic states.
use super::*;
use crate::{
    assets::{Assets, Properties},
    lod::Surface,
    streaming::{LodSampler, Proto},
};

const KEY: (i32, i32) = (-33, 32);
const STATES: [&str; 3] = ["minecraft:air", "test:stone", "test:dirt"];

struct Seed;
impl ChunkGenerator for Seed {
    type Worker = ();
    fn worker(&self) {}
    fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
        panic!("far sampling must not create gameplay chunks")
    }
    fn finish(&self, _: Proto) -> Chunk {
        unreachable!()
    }
    fn lod_surface(&self, _: &mut (), _: i32, _: i32) -> Option<Surface> {
        Some(Surface {
            height: 42,
            state: BlockStateId(1),
            biome: 0,
            water: None,
        })
    }
}

struct Directory(PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn palette() -> Tag {
    Tag::List(
        STATES
            .map(|name| Tag::compound([("id", string(name))]))
            .into(),
    )
}

fn fixture() -> (Directory, Arc<Persistent<Seed>>) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nonce = NEXT.fetch_add(1, Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("horizon-save-lod-{}-{nonce}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let dir = Directory(path.clone());
    let maps = path.join("assets/minecraft/textures/colormap");
    fs::create_dir_all(&maps).unwrap();
    for name in ["grass", "foliage", "dry_foliage"] {
        let file = fs::File::create(maps.join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(file, 1, 1);
        encoder.set_color(png::ColorType::Rgb);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[1, 2, 3])
            .unwrap();
    }
    let biomes = path.join("data/minecraft/worldgen/biome");
    fs::create_dir_all(&biomes).unwrap();
    fs::write(biomes.join("plains.json"), "{}").unwrap();
    static REGISTRY: OnceLock<BlockRegistry> = OnceLock::new();
    let registry = REGISTRY.get_or_init(|| {
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("states", palette()),
            (
                "defaults",
                Tag::compound([
                    (STATES[0], Tag::Int(0)),
                    (STATES[1], Tag::Int(1)),
                    (STATES[2], Tag::Int(2)),
                ]),
            ),
        ]))
        .unwrap()
    });
    let assets = Assets {
        registry,
        properties: Properties::for_tests(&[
            (true, false, false, false),
            (false, false, true, true),
            (false, false, true, true),
        ]),
        material_states: [BlockStateId(1); 6],
        blocks_fluid_flow: Default::default(),
    };
    let world = Arc::new(Persistent {
        inner: Arc::new(Seed),
        save: Arc::new(SaveDir::new(path.clone(), LevelShape::OVERWORLD)),
        registry: Arc::new(assets),
        biomes: Arc::new(Biomes::load(&path).unwrap()),
    });
    (dir, world)
}

fn saved(y: Option<i32>) -> NamedTag {
    let sections = y.map(|y| {
        // One dense 4x4 dirt patch, then one stone in each of 15 other
        // patches. Direct reduction must choose dirt 16:15. Reducing the
        // width-4 winners again chooses stone 15:1 instead.
        let mut packed = vec![0i64; 256];
        for z in 0..16 {
            for x in 0..16 {
                let state = if x < 4 && z < 4 {
                    2
                } else {
                    i64::from(x % 4 == 3 && z % 4 == 3)
                };
                packed[(y as usize % 16) * 16 + z] |= state << (4 * x);
            }
        }
        Tag::compound([
            ("Y", Tag::Byte((y / 16) as i8)),
            (
                "block_states",
                Tag::compound([("palette", palette()), ("data", Tag::LongArray(packed))]),
            ),
        ])
    });
    NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("Status", string("minecraft:full")),
            ("xPos", Tag::Int(KEY.0)),
            ("zPos", Tag::Int(KEY.1)),
            ("sections", Tag::List(sections.into_iter().collect())),
        ]),
    }
}

fn write(world: &Persistent<Seed>, value: Option<NamedTag>) {
    world
        .save
        .write_records("region", vec![(KEY, value)], true)
        .unwrap();
}

fn check(sampler: &mut dyn LodSampler, y: Option<i16>) {
    for (stride, reduced) in [(16, false), (4, false), (4, true)] {
        sampler.set_approximate(reduced);
        let side = 16 / stride as usize;
        let grid = sampler.grid(KEY.0 * 16, KEY.1 * 16, stride, side);
        assert_eq!(grid.len(), side * side);
        for (i, column) in grid.iter().enumerate() {
            let actual: Vec<_> = column
                .spans
                .iter()
                .map(|s| (s.min, s.max, s.state.0))
                .collect();
            let expected: Vec<_> = y
                .map(|y| (y, y + 1, if i == 0 { 2 } else { 1 }))
                .into_iter()
                .collect();
            assert_eq!(
                actual, expected,
                "stride={stride} reduced={reduced} cell={i}"
            );
        }
    }
}

#[test]
fn new_region_replaces_cached_misses_and_preserves_exact_votes() {
    let (_dir, world) = fixture();
    let mut sampler = world.clone().lod_sampler();
    assert_eq!(sampler.sample(KEY.0 * 16, KEY.1 * 16).unwrap().height, 42);
    write(&world, Some(saved(Some(69))));
    check(&mut *sampler, Some(69));
    check(&mut *world.lod_sampler(), Some(69));
}

#[test]
fn edits_and_empty_chunks_replace_decoded_and_worker_caches() {
    let (_dir, world) = fixture();
    write(&world, Some(saved(Some(67))));
    let mut first = world.clone().lod_sampler();
    let mut second = world.clone().lod_sampler();
    check(&mut *first, Some(67));
    check(&mut *second, Some(67));
    write(&world, Some(saved(Some(90))));
    check(&mut *world.clone().lod_sampler(), Some(90));
    check(&mut *first, Some(90));
    write(&world, Some(saved(None)));
    check(&mut *second, None);
    check(&mut *first, None);
    write(&world, None);
    assert_eq!(first.sample(KEY.0 * 16, KEY.1 * 16).unwrap().height, 42);
    assert_eq!(second.sample(KEY.0 * 16, KEY.1 * 16).unwrap().height, 42);
}

#[test]
fn pending_edit_beats_a_detail_already_queued_for_delivery() {
    let (_dir, world) = fixture();
    write(&world, Some(saved(Some(65))));
    let mut sampler = world.clone().lod_sampler();
    sampler.request_detail(&[KEY], [0, 0]);
    // The writer needs this lock. Keep the new snapshot pending until
    // the sampler reads it, without racing the disk or relying on sleeps.
    let disk = world.save.regions.lock().unwrap();
    world
        .save
        .write_records("region", vec![(KEY, Some(saved(Some(83))))], false)
        .unwrap();
    assert_eq!(world.save.pending_writes(), 1);
    let details = sampler.drain_details();
    assert_eq!(details.len(), 1);
    assert_eq!(details[0].0, KEY);
    assert_eq!(details[0].1[0].surface.unwrap().height, 84);
    check(&mut *sampler, Some(83));
    drop(disk);
    world.save.flush().unwrap();
    check(&mut *sampler, Some(83));
}

fn delayed_save_after_newer_change(latest: Option<i32>) {
    let (_dir, world) = fixture();
    let save = &world.save;
    write(&world, Some(saved(Some(61))));
    let mut sampler = world.clone().lod_sampler();
    let height = |s: &mut dyn LodSampler| s.sample(KEY.0 * 16, KEY.1 * 16).unwrap().height;
    assert_eq!(height(&mut *sampler), 62);

    // Queue A publishes its pending record and revision before taking the
    // writer lock. Hold just its outgoing batch to reproduce a delayed send.
    let (hold, held) = mpsc::channel();
    let send = {
        let mut writer = save.writer.lock().unwrap();
        std::mem::replace(&mut writer.as_mut().unwrap().send, hold)
    };
    save.write_records("region", vec![(KEY, Some(saved(Some(65))))], false)
        .unwrap();
    let delayed = held.try_recv().unwrap();
    save.writer.lock().unwrap().as_mut().unwrap().send = send;
    assert_eq!(save.pending_writes(), 1);
    assert_eq!(height(&mut *sampler), 66);

    // Queue B supersedes A. Deliver B first to the real single writer, so
    // its sync and pending removal finish before A is examined.
    let newest = latest.map(|y| saved(Some(y)));
    save.write_records("region", vec![(KEY, newest.clone())], false)
        .unwrap();
    let expected = latest.map_or(42, |y| y + 1);
    assert_eq!(height(&mut *sampler), expected);
    let writer = save.writer.lock().unwrap();
    writer.as_ref().unwrap().send.send(delayed).unwrap();
    drop(writer);
    save.flush().unwrap();
    assert_eq!(save.pending_writes(), 0);
    assert_eq!(height(&mut *sampler), expected);

    // A hot sampler can still show B even if A silently replaced it on disk.
    // Reopen the region directly, bypassing all SaveDir caches.
    let path = save.region_path("region", KEY.0 >> 5, KEY.1 >> 5);
    let persisted = RegionFile::open(path)
        .unwrap()
        .read(ChunkPos::new(KEY.0, KEY.1))
        .unwrap()
        .map(|record| record.nbt(Limits::default()).unwrap());
    assert!(persisted == newest, "reopened region lost edit {latest:?}");
}

#[test]
fn delayed_save_never_overwrites_a_newer_build() {
    delayed_save_after_newer_change(Some(83));
}

#[test]
fn delayed_save_never_resurrects_a_deleted_build() {
    delayed_save_after_newer_change(None);
}

#[test]
fn missed_regions_are_bounded_and_eviction_cannot_lose_a_save() {
    let (_dir, world) = fixture();
    let save = &world.save;
    write(&world, Some(saved(Some(83))));
    assert!(save.lod_saved(KEY.0, KEY.1));
    let start = std::time::Instant::now();
    for rx in -8192..8192 {
        assert!(!save.lod_saved(rx * 32, 0));
    }
    let elapsed = start.elapsed();
    let cache = save.lod_regions.lock().unwrap();
    let retained = cache.rows.len();
    assert_eq!(retained, cache.keys.len());
    eprintln!(
        "groups={retained}, capacity={}, value_bytes={}, elapsed={elapsed:?}",
        cache.rows.capacity(),
        std::mem::size_of::<LodRegion>()
    );
    drop(cache);
    assert!(save.lod_saved(KEY.0, KEY.1));
    write(&world, None);
    assert!(!save.lod_saved(KEY.0, KEY.1));
    write(&world, Some(saved(Some(88))));
    assert!(save.lod_saved(KEY.0, KEY.1));
    assert!(
        retained <= LOD_REGIONS,
        "retained {retained} distinct groups"
    );
}

#[test]
fn repeated_scans_and_writes_do_not_flush_the_whole_working_set() {
    let mut cache = LodRegions::default();
    let mut probes = 0;
    for pass in 0..32 {
        for rx in 0..=LOD_REGIONS {
            let key = (rx as i32 * 4, -(rx as i32) * 4);
            if rx == pass {
                cache.invalidate(key);
            }
            let present = cache.contains(key, rx % 1024, || {
                probes += 1;
                (rx % 2 == 0).then_some([u64::MAX; 16])
            });
            assert_eq!(present, rx % 2 == 0);
        }
        assert_eq!(cache.rows.len(), LOD_REGIONS);
        assert_eq!(cache.keys.len(), LOD_REGIONS);
        assert!(cache.keys.iter().all(|key| cache.rows.contains_key(key)));
    }
    assert!(probes < LOD_REGIONS * 2, "{probes} probes");
}

#[test]
fn sibling_headers_do_not_share_answers_or_refresh_expired_data() {
    let mut cache = LodRegions::default();
    for x in -4..4 {
        for z in -4..4 {
            let present = (x + z) & 1 != 0;
            assert_eq!(
                cache.contains((x, z), 1023, || present.then_some([u64::MAX; 16])),
                present
            );
            assert_eq!(cache.contains((x, z), 1023, || panic!("reopened")), present);
        }
    }
    assert_eq!(cache.rows.len(), 4);
    cache.invalidate((-1, -2));
    assert!(!cache.contains((-1, -2), 1023, || None));
    assert!(cache.contains((-2, -1), 0, || panic!("invalidated sibling")));
    cache.rows.get_mut(&(-1, -1)).unwrap().checked -= LOD_REGION_TTL;
    assert!(cache.contains((-1, -2), 0, || Some([u64::MAX; 16])));
    assert!(!cache.contains((-2, -1), 0, || None));
    assert!(cache.contains((0, 1), 0, || panic!("expired unrelated group")));
}

#[test]
fn revisit_spaced_region_headers() {
    // Only membership is read. The three occupied sectors contain empty compounds.
    let mut file = vec![0u8; 5 * 4096];
    for (sector, slot) in [(2, 0), (3, 1023), (4, 123)] {
        file[slot * 4 + 2] = sector as u8;
        file[slot * 4 + 3] = 1;
        file[sector * 4096..][..9].copy_from_slice(&[0, 0, 0, 5, 3, 10, 0, 0, 0]);
    }
    for (n, stride) in [(2048, 1), (2048, 4), (4096, 4)] {
        let (_dir, world) = fixture();
        let save = &world.save;
        fs::create_dir_all(save.root.join("region")).unwrap();
        let pos = |i: i32| ((i % 64 - 32) * stride, (i / 64 - n / 128) * stride);
        for i in (0..n).step_by(8) {
            let (rx, rz) = pos(i);
            fs::write(save.region_path("region", rx, rz), &file).unwrap();
        }
        for lap in 0..4 {
            let start = std::time::Instant::now();
            for i in 0..n {
                let (rx, rz) = pos(i);
                for slot in [0, 31, 992, 1023, 123, 480, 539, 767] {
                    let hit = save.lod_saved(rx * 32 + slot % 32, rz * 32 + slot / 32);
                    assert_eq!(hit, i % 8 == 0 && matches!(slot, 0 | 1023 | 123));
                }
            }
            eprintln!(
                "regions={n} stride={stride} lap={lap} time={:?}",
                start.elapsed()
            );
        }
    }
}
