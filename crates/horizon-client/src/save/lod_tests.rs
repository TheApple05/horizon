//! Real region writes, decoder and saved-grid overlays, with three synthetic states.
use super::*;
use crate::{
    assets::{Assets, Properties},
    lod::Surface,
    streaming::{ChunkStart, LodSampler, Proto},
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

#[test]
fn saved_section_errors_do_not_turn_into_empty_columns() {
    let (_dir, world) = fixture();
    let decode = |root: &NamedTag| {
        decode_lod_surfaces(
            root,
            &world.registry,
            &world.biomes,
            ColumnLayout::VANILLA,
            true,
            None,
        )
    };
    let mut root = saved(Some(73));
    assert!(decode(&root).is_some());
    let Tag::List(sections) = root.tag.get_mut("sections").unwrap() else {
        unreachable!()
    };
    let original = sections[0].clone();
    sections.push(original.clone());
    assert!(decode(&root).is_none());
    let reject = |section: Tag| {
        let mut root = saved(None);
        put(&mut root.tag, "sections", Tag::List(vec![section]));
        assert!(decode(&root).is_none());
    };
    for (key, value) in [
        ("Y", Tag::Int(i32::MAX)),
        ("Y", Tag::Long((1i64 << 32) + 4)),
        ("Y", Tag::Float(f32::NAN.to_bits())),
        ("BlockLight", Tag::ByteArray(vec![0; 2047])),
        ("SkyLight", Tag::ByteArray(vec![0; 2049])),
        (
            "block_states",
            Tag::compound([(
                "palette",
                Tag::List(vec![Tag::compound([("id", string("unknown:stone"))])]),
            )]),
        ),
        (
            "biomes",
            Tag::compound([
                (
                    "palette",
                    Tag::List(vec![string("a"), string("b"), string("c")]),
                ),
                ("data", Tag::LongArray(vec![0, 3i64 << 62])),
            ]),
        ),
    ] {
        let mut section = original.clone();
        put(&mut section, key, value);
        reject(section);
    }
}

#[test]
fn saved_face_light_matches_the_resident_chunk_across_gaps_and_edges() {
    let (_dir, world) = fixture();
    let mut root = saved(None);
    put(&mut root.tag, "isLightOn", Tag::Byte(1));
    let solid = Tag::compound([(
        "palette",
        Tag::List(vec![Tag::compound([("id", string(STATES[1]))])]),
    )]);
    let mut layers = Vec::new();
    for y in [3i8, 0, 4, -1, 2] {
        let mut section = Tag::compound([("Y", Tag::Byte(y))]);
        if y == 4 {
            // Repeated bytes with unequal nibbles, inherited through a gap.
            put(&mut section, "SkyLight", Tag::ByteArray(vec![0xe5; 2048]));
        } else {
            put(&mut section, "block_states", solid.clone());
        }
        if y == 0 || y == 3 {
            let mut data = vec![0; 2048];
            for i in [0, 7, 127, 128, 2040, 2047] {
                data[i] = 0xc3;
            }
            put(&mut section, "BlockLight", Tag::ByteArray(data));
        }
        layers.push(section);
    }
    put(&mut root.tag, "sections", Tag::List(layers));
    for sky in [false, true] {
        let mut chunk = Chunk::empty(KEY.0, KEY.1);
        load_light(&root.tag, &mut chunk, sky);
        let columns = decode_lod_surfaces(
            &root,
            &world.registry,
            &world.biomes,
            ColumnLayout::VANILLA,
            sky,
            None,
        )
        .unwrap();
        for (cell, column) in columns.iter().enumerate() {
            let (x, z) = ((cell % 16) as i32, (cell / 16) as i32);
            assert_eq!(column.surface.unwrap().height, 64);
            for y in -16..64 {
                let span = column
                    .spans
                    .iter()
                    .find(|s| (i32::from(s.min)..i32::from(s.max)).contains(&y));
                if (16..32).contains(&y) {
                    assert!(span.is_none());
                    continue;
                }
                let (mut s, mut b) = (0, 0);
                for (p, q, r) in [
                    (x, y, z),
                    (x + 1, y, z),
                    (x - 1, y, z),
                    (x, y - 1, z),
                    (x, y + 1, z),
                    (x, y, z - 1),
                    (x, y, z + 1),
                ] {
                    if (0..16).contains(&p) && (0..16).contains(&r) {
                        let raw = chunk.light(p, q, r);
                        s = s.max(raw >> 4);
                        b = b.max(raw & 15);
                    }
                }
                assert_eq!(
                    span.unwrap().light,
                    u16::from(b) << 12 | u16::from(s) << 4,
                    "{x},{y},{z}"
                );
            }
        }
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
fn generated_batch_reopens_every_neighbor_and_preserves_a_saved_edit() {
    struct Delivery(Vec<crate::streaming::LodDetail>);
    impl LodSampler for Delivery {
        fn sample(&mut self, _: i32, _: i32) -> Option<Surface> {
            panic!("generation already completed")
        }
        fn drain_details(&mut self) -> Vec<crate::streaming::LodDetail> {
            std::mem::take(&mut self.0)
        }
    }

    let (_dir, world) = fixture();
    write(&world, Some(saved(Some(73))));
    let batch: Vec<crate::streaming::LodDetail> = (0..64)
        .map(|i| {
            let surface = Surface {
                height: 42 + i / 4,
                state: BlockStateId(1),
                biome: 0,
                water: None,
            };
            let columns = std::array::from_fn(|_| crate::lod::Column::from_surface(Some(surface)));
            ((KEY.0 + i % 8, KEY.1 + i / 8), Arc::new(columns))
        })
        .collect();
    {
        let mut reader = worker(&world);
        reader.inner = Box::new(Delivery(batch.clone()));
        let delivered = reader.drain_details();
        assert_eq!(delivered.len(), batch.len());
        assert_eq!(delivered[0].0, KEY);
        assert_eq!(delivered[0].1[0].surface.unwrap().height, 74);
        assert_eq!(&delivered[1..], &batch[1..]);
        assert!(reader.drain_details().is_empty());
    }

    let mut fresh = worker(&world);
    assert!(fresh.generated.get(KEY.0, KEY.1).is_none());
    let keys: Vec<_> = batch.iter().rev().map(|item| item.0).collect();
    fresh.request_detail(&keys, [0, 0]);
    let mut reopened = fresh.drain_details();
    reopened.reverse();
    assert_eq!(reopened.len(), batch.len());
    assert_eq!(reopened[0].0, KEY);
    assert_eq!(reopened[0].1[0].surface.unwrap().height, 74);
    assert_eq!(&reopened[1..], &batch[1..]);
}

#[test]
fn repeated_generated_detail_shares_storage_but_an_edit_changes_only_its_address() {
    let (_dir, world) = fixture();
    let mut reader = worker(&world);
    let keys = [(0, 0), KEY, (32, -1)];
    let air = std::array::from_fn(|_| crate::lod::Column::default());
    for (x, z) in keys {
        reader.generated.put(x, z, &air);
    }

    reader.request_detail(&keys, [0, 0]);
    write(&world, Some(saved(Some(73))));
    let delivered = reader.drain_details();
    assert_eq!(
        delivered.iter().map(|item| item.0).collect::<Vec<_>>(),
        keys
    );
    assert_eq!(delivered[1].1[0].surface.unwrap().height, 74);
    assert_eq!(*delivered[0].1, air);
    assert!(Arc::ptr_eq(&delivered[0].1, &delivered[2].1));
    assert_eq!(Arc::weak_count(&delivered[0].1), 0);

    reader.request_detail(&keys, [0, 0]);
    let again = reader.drain_details();
    assert_eq!(again, delivered);
    assert!(!Arc::ptr_eq(&again[0].1, &delivered[0].1));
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
    let (_dir, world) = fixture();
    let save = &world.save;
    let mut probes = 0;
    for pass in 0..32 {
        for rx in 0..=LOD_REGIONS {
            let key = (rx as i32 * 4, -(rx as i32) * 4);
            if rx == pass {
                save.lod_regions.lock().unwrap().invalidate(key);
            }
            let present = save.lod_header(key, rx % 1024, || {
                probes += 1;
                (rx % 2 == 0)
                    .then_some([u64::MAX; 16])
                    .ok_or_else(|| std::io::ErrorKind::NotFound.into())
            });
            assert_eq!(present.0, rx % 2 == 0);
        }
        let cache = save.lod_regions.lock().unwrap();
        assert_eq!(cache.rows.len(), LOD_REGIONS);
        assert_eq!(cache.keys.len(), LOD_REGIONS);
        assert!(cache.keys.iter().all(|key| cache.rows.contains_key(key)));
    }
    assert!(probes < LOD_REGIONS * 2, "{probes} probes");
}

#[test]
fn sibling_headers_do_not_share_answers_or_refresh_expired_data() {
    let (_dir, world) = fixture();
    let save = &world.save;
    for x in -4..4 {
        for z in -4..4 {
            let present = (x + z) & 1 != 0;
            assert_eq!(
                save.lod_header((x, z), 1023, || present
                    .then_some([u64::MAX; 16])
                    .ok_or_else(|| std::io::ErrorKind::NotFound.into()))
                    .0,
                present
            );
            assert_eq!(
                save.lod_header((x, z), 1023, || panic!("reopened")).0,
                present
            );
        }
    }
    assert_eq!(save.lod_regions.lock().unwrap().rows.len(), 4);
    save.lod_regions.lock().unwrap().invalidate((-1, -2));
    assert!(
        !save
            .lod_header((-1, -2), 1023, || Err(std::io::ErrorKind::NotFound.into()))
            .0
    );
    assert!(
        save.lod_header((-2, -1), 0, || panic!("invalidated sibling"))
            .0
    );
    save.lod_regions
        .lock()
        .unwrap()
        .rows
        .get_mut(&(-1, -1))
        .unwrap()
        .checked -= LOD_REGION_TTL;
    assert!(save.lod_header((-1, -2), 0, || Ok([u64::MAX; 16])).0);
    assert!(
        !save
            .lod_header((-2, -1), 0, || Err(std::io::ErrorKind::NotFound.into()))
            .0
    );
    assert!(
        save.lod_header((0, 1), 0, || panic!("expired unrelated group"))
            .0
    );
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

fn worker(world: &Arc<Persistent<Seed>>) -> SavedLodSampler<Seed> {
    SavedLodSampler {
        generator: world.clone(),
        inner: world.inner.clone().lod_sampler(),
        cache: Default::default(),
        details: Vec::new(),
        approximate: false,
        waiting: false,
        generated: Arc::new(crate::lod::cache::DiskCache::new(
            world.save.root.join("far"),
            1,
        )),
    }
}

fn save_separately(world: &Persistent<Seed>, height: i32) {
    let save = SaveDir::new(world.save.root.clone(), LevelShape::OVERWORLD);
    save.write_records("region", vec![(KEY, Some(saved(Some(height))))], true)
        .unwrap();
}

#[test]
fn local_miss_keeps_the_original_region_deadline() {
    let (_dir, world) = fixture();
    let mut reader = worker(&world);
    assert!(!world.save.lod_saved(KEY.0, KEY.1));
    let group = LodRegions::address((KEY.0 >> 5, KEY.1 >> 5)).0;
    let at = world.save.lod_regions.lock().unwrap().rows[&group].checked;
    let miss = reader.saved_columns(KEY, Instant::now()).unwrap();
    assert!(miss.columns.is_none());
    assert_eq!(miss.expires, at + LOD_REGION_TTL);
    assert!(!miss.current(miss.revision, miss.expires));

    // A second handle has a separate revision table. Advance the two
    // timestamps together so the regression needs no wall-clock sleep.
    save_separately(&world, 75);
    world
        .save
        .lod_regions
        .lock()
        .unwrap()
        .rows
        .get_mut(&group)
        .unwrap()
        .checked -= LOD_REGION_TTL;
    reader.cache.slots[0].data.expires = Instant::now();
    check(&mut reader, Some(75));
}

#[test]
fn local_hit_and_queued_detail_keep_the_shared_decode_deadline() {
    let (_dir, world) = fixture();
    write(&world, Some(saved(Some(68))));
    let mut first = worker(&world);
    let mut second = worker(&world);
    check(&mut first, Some(68));
    let expires = first.cache.slots[0].data.expires;
    second.request_detail(&[KEY], [0, 0]);
    assert_eq!(second.cache.slots[0].data.expires, expires);
    assert_eq!(second.details[0].1, expires);
    assert_eq!(
        world.save.lod_decoded.lock().unwrap().chunks[&KEY].expires,
        expires
    );

    save_separately(&world, 92);
    let now = Instant::now();
    world
        .save
        .lod_decoded
        .lock()
        .unwrap()
        .chunks
        .get_mut(&KEY)
        .unwrap()
        .expires = now;
    first.cache.slots[0].data.expires = now;
    second.cache.slots[0].data.expires = now;
    second.details[0].1 = now;
    let details = second.drain_details();
    assert_eq!(details.len(), 1);
    assert_eq!(details[0].1[0].surface.unwrap().height, 93);
    check(&mut first, Some(92));
    check(&mut second, Some(92));
}

#[test]
fn colliding_hints_preserve_recency_and_signed_chunk_identity() {
    let mut cache = LocalChunks::default();
    let mut reference = std::collections::VecDeque::new();
    for i in 0..4096_i32 {
        let x = if i % 3 == 0 { -1 } else { (i * 61 % 193) - 96 };
        // Force changing coordinates into the same two hint slots.
        let key = (if i % 5 == 0 { 1 } else { 0 } - 157 * x, x);
        if i % 97 == 0 {
            // Even a hint to an unrelated live slot must preserve the
            // exact lookup and eviction order.
            cache.hints.fill(cache.oldest);
        } else if i % 43 == 0 {
            cache.hints.fill(END);
        }
        let mut slot = cache.find(key);
        let position = reference.iter().position(|entry| *entry == key);
        assert_eq!(slot != END, position.is_some());
        if let Some(position) = position {
            reference.remove(position);
            cache.touch(slot);
        } else {
            slot = cache.insert(
                key,
                LodObservation {
                    whole: None,
                    columns: None,
                    expires: Instant::now(),
                    revision: i as u64,
                },
            );
        }
        reference.push_front(key);
        reference.truncate(128);
        assert_eq!(cache.newest, slot);
        assert_eq!(cache.slots.len(), reference.len());
        assert_eq!(
            cache.slots[cache.oldest as usize].key,
            *reference.back().unwrap()
        );
        for &expected in &reference {
            assert_ne!(slot, END);
            let entry = &cache.slots[slot as usize];
            assert_eq!(entry.key, expected);
            slot = entry.older;
        }
        assert_eq!(slot, END);
    }
}

#[test]
#[ignore = "real 10 and 30 second cache deadlines"]
fn persistent_worker_converges_with_a_new_reader_after_external_save() {
    let (_d1, one) = fixture();
    let (_d2, two) = fixture();
    write(&two, Some(saved(Some(68))));
    let mut first = one.clone().lod_sampler();
    let mut second = two.clone().lod_sampler();
    let sample = |s: &mut dyn LodSampler| s.sample(KEY.0 * 16, KEY.1 * 16).unwrap().height;
    assert_eq!(sample(&mut *first), 42);
    assert_eq!(sample(&mut *second), 69);
    save_separately(&one, 75);
    save_separately(&two, 92);
    let start = Instant::now();
    let mut samples = vec![];
    for sec in [9, 11, 29, 31] {
        std::thread::sleep(std::time::Duration::from_secs(sec).saturating_sub(start.elapsed()));
        let pair = (sample(&mut *first), sample(&mut *second));
        let control = (
            sample(&mut *one.clone().lod_sampler()),
            sample(&mut *two.clone().lod_sampler()),
        );
        eprintln!("time={:?} old={pair:?} new={control:?}", start.elapsed());
        samples.push((pair, control));
    }
    assert_eq!(samples[3].1, (76, 93));
    assert_eq!(samples[1].1.0, 76);
    assert_eq!(samples[1].0.0, 76);
    assert_eq!(samples[3].0, (76, 93));
}

#[test]
fn simultaneous_cold_readers_share_one_saved_chunk() {
    let (_dir, world) = fixture();
    write(&world, Some(saved(Some(81))));
    let start = std::sync::Barrier::new(8);
    let results = std::thread::scope(|group| {
        let mut workers = Vec::new();
        for _ in 0..8 {
            workers.push(group.spawn(|| {
                start.wait();
                world
                    .save
                    .lod_surfaces_shared(KEY.0, KEY.1, &world.registry, &world.biomes, None)
            }));
        }
        workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .collect::<Vec<_>>()
    });
    let first = results[0].columns.as_ref().unwrap();
    assert_eq!(first[0].surface.unwrap().height, 82);
    for item in &results {
        assert!(
            Arc::ptr_eq(first, item.columns.as_ref().unwrap()),
            "duplicate cold decode"
        );
        assert_eq!(item.expires, results[0].expires);
    }
}

#[test]
fn changed_revision_can_finish_before_an_older_decode() {
    let (_dir, world) = fixture();
    let save = &world.save;
    write(&world, Some(saved(Some(61))));
    let revision = save.lod_revision(KEY).load(Ordering::Acquire);
    let now = Instant::now();
    let (entered, ready) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    std::thread::scope(|group| {
        let old = group.spawn(move || {
            save.share_lod(KEY, revision, now, || {
                entered.send(()).unwrap();
                release
                    .recv_timeout(std::time::Duration::from_secs(15))
                    .unwrap();
                LodObservation {
                    whole: None,
                    revision,
                    expires: now + LOD_DECODED_TTL,
                    columns: Some(Arc::new(std::array::from_fn(|_| Default::default()))),
                }
            })
        });
        ready.recv().unwrap();
        write(&world, Some(saved(Some(93))));
        let current = save.lod_surfaces_shared(KEY.0, KEY.1, &world.registry, &world.biomes, None);
        assert_eq!(
            current.columns.as_ref().unwrap()[0].surface.unwrap().height,
            94
        );
        resume.send(()).unwrap();
        old.join().unwrap();
        let table = save.lod_decoded.lock().unwrap();
        assert!(table.loading.is_empty());
        assert_eq!(table.order.len(), 1);
        assert!(Arc::ptr_eq(
            current.columns.as_ref().unwrap(),
            table.chunks[&KEY].columns.as_ref().unwrap()
        ));
    });
}

#[test]
fn refused_empty_and_overflow_reads_leave_no_new_requests() {
    let (_dir, world) = fixture();
    let save = &world.save;
    let read = || save.lod_surfaces_shared(KEY.0, KEY.1, &world.registry, &world.biomes, None);
    assert!(read().columns.is_none());
    assert_eq!(save.lod_decoded.lock().unwrap().loading.capacity(), 0);
    let mut bad = saved(Some(69));
    put(&mut bad.tag, "Status", string("minecraft:noise"));
    write(&world, Some(bad));
    assert!(read().columns.is_none());
    {
        let mut table = save.lod_decoded.lock().unwrap();
        assert!(table.loading.is_empty() && table.chunks.is_empty());
        for i in 0..LOD_LOADING as i32 {
            table.loading.entry(((i, 0), 0)).or_default();
        }
    }
    write(&world, Some(saved(Some(89))));
    assert_eq!(read().columns.unwrap()[0].surface.unwrap().height, 90);
    let table = save.lod_decoded.lock().unwrap();
    assert_eq!(table.loading.len(), LOD_LOADING);
    assert_eq!(table.chunks.len(), 1);
}

#[test]
fn waiter_rejects_an_in_progress_result_that_expired_before_it_started() {
    for positive in [false, true] {
        let (_dir, world) = fixture();
        let save = &world.save;
        let now = Instant::now();
        let (entered, ready) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        std::thread::scope(|group| {
            let owner = group.spawn(move || {
                save.share_lod(KEY, 0, now, || {
                    entered.send(()).unwrap();
                    release
                        .recv_timeout(std::time::Duration::from_secs(15))
                        .unwrap();
                    LodObservation {
                        whole: None,
                        revision: 0,
                        expires: now
                            + if positive {
                                LOD_DECODED_TTL
                            } else {
                                LOD_REGION_TTL
                            },
                        columns: positive
                            .then(|| Arc::new(std::array::from_fn(|_| Default::default()))),
                    }
                })
            });
            ready.recv().unwrap();
            // A different SaveDir can edit a file without advancing our revision.
            // Force the later caller to take a reference before releasing the owner.
            let later = now
                + if positive {
                    LOD_DECODED_TTL
                } else {
                    LOD_REGION_TTL
                };
            let waiter = group.spawn(move || {
                save.share_lod(KEY, 0, later, || LodObservation {
                    whole: None,
                    revision: 0,
                    expires: later + LOD_DECODED_TTL,
                    columns: Some(Arc::new(std::array::from_fn(|_| Default::default()))),
                })
            });
            let start = Instant::now();
            while Arc::strong_count(&save.lod_decoded.lock().unwrap().loading[&(KEY, 0)]) < 3 {
                assert!(start.elapsed() < std::time::Duration::from_secs(10));
                std::thread::yield_now();
            }
            resume.send(()).unwrap();
            assert_eq!(owner.join().unwrap().expires, later);
            let result = waiter.join().unwrap();
            assert_eq!(result.expires, later + LOD_DECODED_TTL);
            assert!(result.columns.is_some());
        });
    }
}

#[test]
fn header_read_leaves_the_cache_available_for_other_files() {
    let (_dir, world) = fixture();
    let save = &world.save;
    let (known, _) = save.lod_header((0, 0), 7, || Ok([128; 16]));
    assert!(known);
    let mut unlocked = false;
    let hit = save.lod_header((-3, -1), 1023, || {
        unlocked = save.lod_regions.try_lock().is_ok();
        if unlocked {
            assert!(save.lod_header((0, 0), 7, || panic!("reopened")).0);
            assert!(
                !save
                    .lod_header((-2, -1), 7, || Err(std::io::ErrorKind::NotFound.into()))
                    .0
            );
        }
        Ok([1 << 63; 16])
    });
    assert!(unlocked, "unrelated reads would block during header I/O");
    assert!(hit.0);
    assert!(!save.lod_header((-3, -1), 1022, || panic!("reopened")).0);
}

#[test]
fn header_read_cannot_reinstate_a_miss_after_a_write() {
    let (_dir, world) = fixture();
    let save = &world.save;
    let (x, z) = KEY;
    let (entered, paused) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    std::thread::scope(|group| {
        let old = group.spawn(move || {
            save.lod_header(
                (x >> 5, z >> 5),
                ((x & 31) + (z & 31) * 32) as usize,
                || {
                    entered.send(()).unwrap();
                    resume
                        .recv_timeout(std::time::Duration::from_secs(30))
                        .unwrap();
                    Err(std::io::ErrorKind::NotFound.into())
                },
            )
        });
        paused.recv().unwrap();
        let (done, completed) = mpsc::channel();
        let w = &world;
        group.spawn(move || {
            write(w, Some(saved(Some(91))));
            let _ = done.send(save.lod_saved(x, z));
        });
        let before_release = completed.recv_timeout(std::time::Duration::from_secs(5));
        release.send(()).unwrap();
        assert!(!old.join().unwrap().0);
        assert_eq!(before_release, Ok(true), "write waited for an older header");
    });
    assert!(save.lod_saved(x, z));
    check(&mut worker(&world), Some(91));
}

#[test]
fn simultaneous_indices_join_one_cold_header_read() {
    let (_dir, world) = fixture();
    let save = &world.save;
    let start = std::sync::Barrier::new(8);
    let reads = AtomicU64::new(0);
    std::thread::scope(|scope| {
        for i in 0..8 {
            let (start, reads) = (&start, &reads);
            scope.spawn(move || {
                start.wait();
                let (saved, _) = save.lod_header((-1, 1), i, || {
                    reads.fetch_add(1, Ordering::Relaxed);
                    Ok([0x55; 16])
                });
                assert_eq!(saved, i % 2 == 0);
            });
        }
    });
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    assert!(save.lod_regions.lock().unwrap().loading.is_empty());
}

#[test]
fn saturated_and_expired_header_reads_do_not_stall_other_files() {
    let (_dir, world) = fixture();
    let save = &world.save;
    let mut cache = save.lod_regions.lock().unwrap();
    for i in 0..LOD_LOADING {
        cache.loading.insert(
            (i as i32, 0),
            Arc::new(LodHeaderRead {
                started: Instant::now(),
                answer: OnceLock::new(),
            }),
        );
    }
    drop(cache);
    assert!(
        save.lod_header((-1, 0), 0, || {
            let cache = save.lod_regions.try_lock().unwrap();
            assert_eq!(cache.loading.len(), LOD_LOADING);
            Ok([1; 16])
        })
        .0
    );
    assert!(
        !save
            .lod_header((-1, 0), 0, || Err(std::io::ErrorKind::NotFound.into()))
            .0
    );

    let mut cache = save.lod_regions.lock().unwrap();
    let stale = Arc::get_mut(cache.loading.get_mut(&(0, 0)).unwrap()).unwrap();
    stale.started -= LOD_REGION_TTL;
    stale.answer.set((None, stale.started)).unwrap();
    drop(cache);
    assert!(save.lod_header((0, 0), 0, || Ok([1; 16])).0);
    assert_eq!(
        save.lod_regions.lock().unwrap().loading.len(),
        LOD_LOADING - 1
    );
}

#[test]
fn transient_header_errors_are_not_cached_as_missing_files() {
    let (_dir, world) = fixture();
    let (x, z) = KEY;
    let mut reader = worker(&world);
    save_separately(&world, 73);
    let path = world.save.region_path("region", x >> 5, z >> 5);
    let backup = path.with_extension("held");
    fs::rename(&path, &backup).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(reader.saved_columns(KEY, Instant::now()).is_none());
    fs::remove_dir(&path).unwrap();
    fs::rename(&backup, &path).unwrap();
    check(&mut reader, Some(73));
    assert!(world.save.lod_saved(x, z));
}

#[test]
fn contended_region_reads_retry_after_publication() {
    let (_dir, world) = fixture();
    let (x, z) = KEY;
    save_separately(&world, 73);
    let save = &world.save;
    // Cache only the positive mask, so contention happens at payload open.
    assert!(save.lod_saved(x, z));
    let path = save.region_path("region", x >> 5, z >> 5);
    let publishing = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    fs4::FileExt::try_lock(&publishing).unwrap();
    let mut reader = worker(&world);
    let first = read_region_record(&save.root, &save.regions, "region", x, z);
    let busy = reader.saved_columns(KEY, Instant::now());
    assert!(busy.is_none());
    let retry = save.lod_surfaces_shared(x, z, &world.registry, &world.biomes, None);
    assert!(retry.columns.is_none());
    assert!(retry.expires <= Instant::now());
    fs4::FileExt::unlock(&publishing).unwrap();

    // A failed open must not turn into a cached absence. Both the gameplay
    // reader and a far worker should observe the saved edit on the next call.
    let next = read_region_record(&save.root, &save.regions, "region", x, z).unwrap();
    assert!(next.is_some(), "the available region still appears missing");
    assert!(first.is_err());
    check(&mut reader, Some(73));
}

#[test]
fn late_readers_share_one_replacement_and_reuse_it() {
    for positive in [false, true] {
        let (_dir, world) = fixture();
        let save = &world.save;
        let start = Instant::now();
        let deadline = start
            + if positive {
                LOD_DECODED_TTL
            } else {
                LOD_REGION_TTL
            };
        let (entered, ready) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let calls = AtomicU64::new(0);
        let calls = &calls;
        std::thread::scope(|scope| {
            let old = scope.spawn(move || {
                save.share_lod(KEY, 0, start, || {
                    entered.send(()).unwrap();
                    release
                        .recv_timeout(std::time::Duration::from_secs(20))
                        .unwrap();
                    LodObservation {
                        whole: None,
                        revision: 0,
                        expires: deadline,
                        columns: positive
                            .then(|| Arc::new(std::array::from_fn(|_| Default::default()))),
                    }
                })
            });
            ready.recv().unwrap();
            let waiters: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(move || {
                        save.share_lod(KEY, 0, deadline, || {
                            calls.fetch_add(1, Ordering::Relaxed);
                            LodObservation {
                                whole: None,
                                revision: 0,
                                expires: deadline + LOD_DECODED_TTL,
                                columns: Some(Arc::new(std::array::from_fn(|_| {
                                    Default::default()
                                }))),
                            }
                        })
                    })
                })
                .collect();
            let began = Instant::now();
            while Arc::strong_count(&save.lod_decoded.lock().unwrap().loading[&(KEY, 0)]) < 10 {
                assert!(began.elapsed() < std::time::Duration::from_secs(15));
                std::thread::yield_now();
            }
            resume.send(()).unwrap();
            let initial = old.join().unwrap();
            let results: Vec<_> = waiters.into_iter().map(|w| w.join().unwrap()).collect();
            assert!(
                results
                    .iter()
                    .all(|r| r.expires == deadline + LOD_DECODED_TTL)
            );
            assert_eq!(
                calls.load(Ordering::Relaxed),
                1,
                "repeated replacement decode"
            );
            let hit = save.share_lod(KEY, 0, deadline, || panic!("replacement not retained"));
            let current = hit.columns.as_ref().unwrap();
            assert!(
                initial
                    .columns
                    .as_ref()
                    .is_none_or(|v| !Arc::ptr_eq(v, current))
            );
            assert!(
                results
                    .iter()
                    .all(|r| Arc::ptr_eq(r.columns.as_ref().unwrap(), current))
            );
            let cache = save.lod_decoded.lock().unwrap();
            assert!(cache.loading.is_empty());
            assert_eq!(cache.order.len(), 1);
        });
    }
}

#[test]
fn retained_header_does_not_cache_a_temporary_payload_failure() {
    let mut stale = Vec::new();
    for (external, truncated) in [(false, false), (false, true), (true, false), (true, true)] {
        let (_dir, world) = fixture();
        let (x, z) = KEY;
        let mut reader = worker(&world);
        save_separately(&world, 73);
        let path = world.save.region_path("region", x >> 5, z >> 5);
        let target = if external {
            let mut bytes = fs::read(&path).unwrap();
            let i = ((x & 31) + 32 * (z & 31)) as usize * 4;
            let sector = u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap()) as usize >> 8;
            let at = sector * 4096;
            let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            let body = path.with_file_name(format!("c.{x}.{z}.mcc"));
            fs::write(&body, &bytes[at + 5..at + 4 + len]).unwrap();
            bytes[at..at + 4].copy_from_slice(&1u32.to_be_bytes());
            bytes[at + 4] |= 128;
            fs::write(&path, bytes).unwrap();
            body
        } else {
            path
        };
        assert!(world.save.lod_saved(x, z));
        let backup = target.with_extension("held");
        fs::rename(&target, &backup).unwrap();
        if truncated {
            fs::write(&target, [0]).unwrap();
        }
        let missed = reader.saved_columns(KEY, Instant::now());
        assert!(missed.is_none());
        if truncated {
            fs::remove_file(&target).unwrap();
        }
        fs::rename(&backup, &target).unwrap();
        let recovered = reader
            .saved_columns(KEY, Instant::now())
            .is_some_and(|data| data.columns.is_some());
        assert!(
            worker(&world)
                .saved_columns(KEY, Instant::now())
                .unwrap()
                .columns
                .is_some()
        );
        if recovered {
            check(&mut reader, Some(73));
        } else {
            stale.push((external, truncated));
        }
    }
    assert!(
        stale.is_empty(),
        "fallback cached after restoration: {stale:?}"
    );
}

fn hold_publication(world: &Persistent<Seed>, warm: bool) -> std::fs::File {
    save_separately(world, 73);
    let (x, z) = KEY;
    if warm {
        assert!(world.save.lod_saved(x, z));
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(world.save.region_path("region", x >> 5, z >> 5))
        .unwrap();
    fs4::FileExt::try_lock(&file).unwrap();
    file
}

/// Count calls that would generate a new gameplay column over an existing build.
struct Counting;
impl ChunkGenerator for Counting {
    type Worker = usize;
    fn worker(&self) -> usize {
        0
    }
    fn proto(&self, count: &mut usize, _: i32, _: i32) -> Proto {
        *count += 1;
        Box::new(false)
    }
    fn restore_proto(&self, proto: &mut Proto, _: crate::chunk::SavedProto) {
        *proto.downcast_mut::<bool>().unwrap() = true;
    }
    fn finish(&self, _: Proto) -> Chunk {
        unreachable!()
    }
}

fn gameplay(world: &Persistent<Seed>) -> Persistent<Counting> {
    Persistent {
        inner: Arc::new(Counting),
        save: world.save.clone(),
        registry: world.registry.clone(),
        biomes: world.biomes.clone(),
    }
}

#[test]
fn gameplay_busy_save_never_generates_a_replacement() {
    for warm in [false, true] {
        let (_dir, world) = fixture();
        let game = gameplay(&world);
        let mut calls = 0;
        let (x, z) = KEY;
        if warm {
            save_separately(&world, 31);
            assert!(matches!(
                game.start_chunk(&mut calls, x, z),
                ChunkStart::Saved(_)
            ));
        }
        let lock = hold_publication(&world, false);
        let path = game.save.region_path("region", x >> 5, z >> 5);
        for _ in 0..3 {
            let result = game.start_chunk(&mut calls, x, z);
            assert_eq!(calls, 0);
            assert!(matches!(result, ChunkStart::Busy));
        }
        fs4::FileExt::unlock(&lock).unwrap();
        let before = fs::read(&path).unwrap();
        let ChunkStart::Saved(chunk) = game.start_chunk(&mut calls, x, z) else {
            panic!("the released save should load");
        };
        assert_eq!((chunk.x, chunk.z), KEY);
        assert_eq!(chunk.get(0, 73, 0), 2);
        assert_eq!(chunk.get(0, 31, 0), 0);
        assert_eq!(calls, 0);
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn gameplay_negative_lookup_cannot_hide_a_new_region() {
    let (_dir, world) = fixture();
    let game = gameplay(&world);
    let mut calls = 0;
    let (x, z) = KEY;
    assert_eq!(x >> 5, (x - 1) >> 5);
    assert!(matches!(
        game.start_chunk(&mut calls, x - 1, z),
        ChunkStart::Proto(_)
    ));
    assert_eq!(calls, 1);
    save_separately(&world, 73);
    assert!(matches!(
        game.start_chunk(&mut calls, x, z),
        ChunkStart::Saved(_)
    ));
    assert_eq!(calls, 1);
}

#[test]
fn gameplay_invalid_terrain_stays_unavailable_until_repaired() {
    let (_dir, world) = fixture();
    let game = gameplay(&world);
    let mut calls = 0;
    let (x, z) = KEY;
    for (key, value) in [
        ("xPos", Tag::Int(x + 32)),
        ("zPos", Tag::Int(z - 32)),
        ("Status", string("test:unknown")),
        ("Status", Tag::Int(42)),
    ] {
        let mut bad = saved(Some(73));
        put(&mut bad.tag, key, value);
        write(&world, Some(bad));
        assert!(matches!(
            game.start_chunk(&mut calls, x, z),
            ChunkStart::Failed
        ));
        assert_eq!(calls, 0);
    }
    write(&world, Some(saved(Some(73))));
    assert!(matches!(
        game.start_chunk(&mut calls, x, z),
        ChunkStart::Saved(_)
    ));
    assert_eq!(calls, 0);
}

#[test]
fn gameplay_cannot_publish_a_chunk_while_entities_are_locked() {
    let (_dir, world) = fixture();
    let game = gameplay(&world);
    let mut calls = 0;
    let (x, z) = KEY;
    write(&world, Some(saved(Some(73))));
    let entities = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("Position", Tag::IntArray(vec![x, z])),
            (
                "Entities",
                Tag::List(vec![Tag::compound([("id", string("minecraft:pig"))])]),
            ),
        ]),
    };
    game.save
        .write_records("entities", vec![(KEY, Some(entities))], true)
        .unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(game.save.region_path("entities", x >> 5, z >> 5))
        .unwrap();
    fs4::FileExt::try_lock(&lock).unwrap();
    assert!(matches!(
        game.start_chunk(&mut calls, x, z),
        ChunkStart::Busy
    ));
    fs4::FileExt::unlock(&lock).unwrap();
    let ChunkStart::Saved(chunk) = game.start_chunk(&mut calls, x, z) else {
        panic!("read both records after release");
    };
    assert_eq!(chunk.entities.len(), 1);
    assert_eq!(calls, 0);
}

#[test]
fn gameplay_restores_partial_terrain_and_only_generates_once() {
    let (_dir, world) = fixture();
    let game = gameplay(&world);
    let mut calls = 0;
    let mut partial = saved(Some(31));
    put(&mut partial.tag, "Status", string("minecraft:features"));
    write(&world, Some(partial));
    let ChunkStart::Proto(proto) = game.start_chunk(&mut calls, KEY.0, KEY.1) else {
        panic!("restore the partially decorated column");
    };
    assert!(*proto.downcast_ref::<bool>().unwrap());
    assert_eq!(calls, 1);
}

#[test]
fn busy_grid_keeps_the_old_tile_until_the_saved_payload_can_be_read() {
    for warm in [false, true] {
        let (_dir, world) = fixture();
        let file = hold_publication(&world, warm);
        let mut reader = worker(&world);
        // The last cell hits the lock. Even the available prefix cannot be published.
        let grid = reader.grid((KEY.0 - 1) * 16, (KEY.1 - 1) * 16, 16, 2);
        assert!(
            grid.is_empty(),
            "published {} cells with an unknown save",
            grid.len()
        );
        fs4::FileExt::unlock(&file).unwrap();
        check(&mut reader, Some(73));
    }
}

#[test]
fn busy_single_column_signals_waiting_once_without_synthesizing_a_surface() {
    let (_dir, world) = fixture();
    let file = hold_publication(&world, true);
    let mut reader = worker(&world);
    let (x, z) = (KEY.0 * 16, KEY.1 * 16);
    assert!(reader.sample(x, z).is_none());
    assert!(reader.waited());
    assert!(!reader.waited());
    fs4::FileExt::unlock(&file).unwrap();
    assert_eq!(reader.sample(x, z).unwrap().height, 74);
    assert!(!reader.waited());
}

#[test]
fn busy_detail_cannot_be_replaced_by_a_previous_session() {
    for queued in [false, true] {
        let (_dir, world) = fixture();
        let file = hold_publication(&world, queued);
        let mut reader = worker(&world);
        let stale: LodSurfaces = Arc::new(std::array::from_fn(|_| crate::lod::Column::default()));
        reader.generated.put(KEY.0, KEY.1, &stale);
        if queued {
            reader.details.push((0, Instant::now(), (KEY, stale)));
        } else {
            reader.request_detail(&[KEY], [0, 0]);
        }
        assert!(
            reader.drain_details().is_empty(),
            "stale generated detail queued={queued}"
        );
        fs4::FileExt::unlock(&file).unwrap();
        reader.request_detail(&[KEY], [0, 0]);
        let delivered = reader.drain_details();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].1[0].surface.unwrap().height, 74);
    }
}

#[test]
fn busy_neighbor_cannot_publish_a_speculative_disk_record() {
    struct Delivery(Vec<crate::streaming::LodDetail>);
    impl LodSampler for Delivery {
        fn sample(&mut self, _: i32, _: i32) -> Option<Surface> {
            unreachable!()
        }
        fn drain_details(&mut self) -> Vec<crate::streaming::LodDetail> {
            std::mem::take(&mut self.0)
        }
    }
    let (_dir, world) = fixture();
    let file = hold_publication(&world, true);
    let mut reader = worker(&world);
    let other = (KEY.0 + 32, KEY.1);
    let fresh: LodSurfaces = Arc::new(std::array::from_fn(|_| crate::lod::Column::default()));
    reader.inner = Box::new(Delivery(vec![(KEY, fresh.clone()), (other, fresh.clone())]));
    let results = reader.drain_details();
    assert!(reader.generated.get(KEY.0, KEY.1).is_none());
    assert_eq!(results, vec![(other, fresh.clone())]);
    assert_eq!(reader.generated.get(other.0, other.1), Some(fresh));
    fs4::FileExt::unlock(&file).unwrap();
    // Restore normal sampling after the injected batch. Keep this worker
    // and its caches across the failed and successful reads.
    reader.inner = world.inner.clone().lod_sampler();
    check(&mut reader, Some(73));
}

#[test]
fn wrong_saved_position_cannot_replace_the_requested_columns() {
    for field in ["xPos", "zPos"] {
        let (_dir, world) = fixture();
        let mut reader = worker(&world);
        let mut misplaced = saved(Some(73));
        put(&mut misplaced.tag, field, Tag::Int(0));
        write(&world, Some(misplaced));
        assert!(
            reader.grid(KEY.0 * 16, KEY.1 * 16, 16, 1).is_empty(),
            "{field}"
        );
        write(&world, Some(saved(Some(64))));
        check(&mut reader, Some(64));
    }
}

#[test]
fn retained_region_reopens_after_a_replacement() {
    let (_dir, world) = fixture();
    let game = gameplay(&world);
    let mut calls = 0;
    let (x, z) = KEY;
    save_separately(&world, 31);
    let ChunkStart::Saved(first) = game.start_chunk(&mut calls, x, z) else {
        panic!("missing original");
    };
    assert_eq!(first.get(0, 31, 0), 2);
    let path = world.save.region_path("region", x >> 5, z >> 5);
    let backup = path.with_extension("bak");
    fs::rename(&path, &backup).unwrap();
    save_separately(&world, 73);
    let before = [fs::read(&path).unwrap(), fs::read(&backup).unwrap()];
    assert!(matches!(
        game.start_chunk(&mut calls, x, z),
        ChunkStart::Failed | ChunkStart::Busy
    ));
    let ChunkStart::Saved(fresh) = game.start_chunk(&mut calls, x, z) else {
        panic!("the next job still used the displaced file");
    };
    assert_eq!(fresh.get(0, 73, 0), 2);
    assert_eq!(fresh.get(0, 31, 0), 0);
    assert_eq!(calls, 0);
    assert_eq!(
        before,
        [fs::read(&path).unwrap(), fs::read(&backup).unwrap()]
    );
}

#[test]
fn retained_region_reopens_only_on_a_new_save_request() {
    let (_dir, world) = fixture();
    let (x, z) = KEY;
    let cache = &world.save.regions;
    let root = &world.save.root;
    let record = |height| Record::Tag(Arc::new(saved(Some(height))));
    let write = |height| write_region_records(root, cache, "region", &[(KEY, &record(height))]);
    write(31).unwrap();
    let path = world.save.region_path("region", x >> 5, z >> 5);
    let backup = path.with_extension("bak");
    fs::rename(&path, &backup).unwrap();
    save_separately(&world, 73);
    let old = fs::read(&backup).unwrap();
    let replaced = fs::read(&path).unwrap();
    assert!(write(51).is_err());
    assert_eq!(fs::read(&path).unwrap(), replaced);
    assert_eq!(fs::read(&backup).unwrap(), old);
    write(48).unwrap();
    assert_eq!(fs::read(&backup).unwrap(), old);
    let after = read_region_record(root, &RegionCache::default(), "region", x, z)
        .unwrap()
        .unwrap();
    assert_eq!(
        after.tag.get("sections"),
        saved(Some(48)).tag.get("sections")
    );
}

#[test]
fn retained_region_miss_does_not_hide_unresolved_publication() {
    for warm in [false, true] {
        let (_dir, world) = fixture();
        let (x, z) = KEY;
        let game = gameplay(&world);
        let mut calls = 0;
        if warm {
            assert!(matches!(
                game.start_chunk(&mut calls, x - 1, z),
                ChunkStart::Proto(_)
            ));
        }
        let path = world.save.region_path("region", x >> 5, z >> 5);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let pending = path.with_extension("mca.horizon-pending");
        fs::write(&pending, b"pending").unwrap();
        let result = game.start_chunk(&mut calls, x, z);
        assert!(
            matches!(result, ChunkStart::Busy),
            "generation with an orphan marker, cached={warm}"
        );
        let mut reader = worker(&world);
        assert!(reader.saved_columns(KEY, Instant::now()).is_none());
        assert_eq!(calls, usize::from(warm));
        assert!(!path.exists());
        assert_eq!(fs::read(&pending).unwrap(), b"pending");
        fs::remove_file(pending).unwrap();
        save_separately(&world, 73);
        assert!(matches!(
            game.start_chunk(&mut calls, x, z),
            ChunkStart::Saved(_)
        ));
        check(&mut reader, Some(73));
    }
}

#[test]
fn retained_region_late_error_cannot_evict_a_newer_handle() {
    let (_dir, world) = fixture();
    let (x, z) = KEY;
    let key = (x >> 5, z >> 5);
    let cache = &world.save.regions;
    let path = world.save.region_path("region", key.0, key.1);
    save_separately(&world, 31);
    let get = || cached_region(cache, key, &path, false).unwrap().unwrap();
    let first = get();
    let fail = |kind| {
        use_region(cache, key, &first, |_| {
            Err::<(), _>(std::io::Error::from(kind))
        })
    };
    assert!(fail(std::io::ErrorKind::WouldBlock).is_err());
    assert!(Arc::ptr_eq(&first, &get()));
    assert!(fail(std::io::ErrorKind::InvalidData).is_err());
    let second = get();
    assert!(!Arc::ptr_eq(&first, &second));
    assert!(fail(std::io::ErrorKind::InvalidData).is_err());
    assert!(Arc::ptr_eq(&second, &get()));
}

fn uniform_save(section_y: i8, descriptor: Tag) -> NamedTag {
    let mut root = saved(None);
    put(&mut root.tag, "isLightOn", Tag::Byte(1));
    put(
        &mut root.tag,
        "sections",
        Tag::List(vec![Tag::compound([
            ("Y", Tag::Byte(section_y)),
            (
                "block_states",
                Tag::compound([("palette", Tag::List(vec![descriptor]))]),
            ),
        ])]),
    );
    root
}

#[test]
fn saved_roof_sees_the_same_outside_light_as_a_resident_chunk() {
    let (_dir, world) = fixture();
    for layout in [
        ColumnLayout::VANILLA,
        ColumnLayout::new(ColumnLayout::LOWEST_Y, 16).unwrap(),
        ColumnLayout::new(ColumnLayout::HIGHEST_Y - 15, 16).unwrap(),
        ColumnLayout::new(
            ColumnLayout::LOWEST_Y,
            ColumnLayout::HIGHEST_Y - ColumnLayout::LOWEST_Y + 1,
        )
        .unwrap(),
    ] {
        let roof = layout.max_y() - 1;
        let section_y = (roof >> 4) as i8;
        for sky in [false, true] {
            for gradient in [false, true] {
                let mut root = uniform_save(section_y, string(STATES[1]));
                let Tag::List(sections) = root.tag.get_mut("sections").unwrap() else {
                    unreachable!()
                };
                let mut light = vec![0x55; 2048];
                if gradient {
                    light[2047] = 0xd7;
                }
                put(&mut sections[0], "BlockLight", Tag::ByteArray(light));
                put(
                    &mut sections[0],
                    "SkyLight",
                    Tag::ByteArray(vec![0x22; 2048]),
                );
                let live =
                    decode_lit(&root, world.registry.registry, &world.biomes, layout, sky).unwrap();
                let columns =
                    decode_lod_surfaces(&root, &world.registry, &world.biomes, layout, sky, None)
                        .unwrap();
                for (cell, col) in columns.iter().enumerate() {
                    let (x, z) = ((cell % 16) as i32, (cell / 16) as i32);
                    for y in [roof - 1, roof] {
                        let light = [
                            (x, y, z),
                            (x, y - 1, z),
                            (x, y + 1, z),
                            (x - 1, y, z),
                            (x + 1, y, z),
                            (x, y, z - 1),
                            (x, y, z + 1),
                        ]
                        .into_iter()
                        .filter(|&(x, _, z)| (0..16).contains(&x) && (0..16).contains(&z))
                        .map(|(x, y, z)| live.light(x, y, z))
                        .fold(0u16, |v, b| {
                            (v & 0xf0).max(u16::from(b & 0xf0))
                                | (v & 0xf000).max(u16::from(b & 15) << 12)
                        });
                        let got = col
                            .spans
                            .iter()
                            .find(|s| (i32::from(s.min)..i32::from(s.max)).contains(&y))
                            .unwrap();
                        assert_eq!(got.light, light, "{cell} {y} {sky} {gradient}");
                    }
                }
            }
        }
    }
}

const FACT_NAMES: [&str; 12] = [
    "minecraft:air",
    "minecraft:water",
    "test:lamp",
    "minecraft:powder_snow",
    "minecraft:kelp",
    "test:thin",
    "minecraft:lava",
    "minecraft:chorus_plant",
    "test:oak_leaves",
    "test:stone_stairs",
    "test:solid",
    "test:collision",
];

fn lod_fact_fixture(dir: &Path) -> (Assets, crate::blocks::BlockFacts) {
    let registry = {
        static REGISTRY: OnceLock<BlockRegistry> = OnceLock::new();
        REGISTRY.get_or_init(|| {
            BlockRegistry::from_nbt(&Tag::compound([
                ("DataVersion", Tag::Int(DATA_VERSION)),
                ("states", Tag::List(FACT_NAMES.map(string).into())),
                (
                    "defaults",
                    Tag::compound(
                        FACT_NAMES
                            .into_iter()
                            .enumerate()
                            .map(|(id, name)| (name, Tag::Int(id as i32))),
                    ),
                ),
            ]))
            .unwrap()
        })
    };
    let mut properties = [(false, false, false, false); FACT_NAMES.len()];
    properties[0].0 = true;
    for i in [1, 4, 6] {
        properties[i].1 = true;
    }
    // A heightmap blocker can still be too thin to keep in a far column.
    for i in [2, 5, 10, 11] {
        properties[i].2 = true;
    }
    let assets = Assets {
        registry,
        properties: Properties::for_tests(&properties),
        material_states: [BlockStateId(10); 6],
        blocks_fluid_flow: Default::default(),
    };
    let states = (0..FACT_NAMES.len())
        .map(|id| {
            serde_json::json!({
                "id":id, "solid_render":matches!(id,2|10), "full_collision":id==11,
                "emission":match id {2=>13,6=>15,_=>0}
            })
        })
        .collect::<Vec<_>>();
    fs::write(
        dir.join("gameplay-facts.json"),
        serde_json::json!({"states":states}).to_string(),
    )
    .unwrap();
    let behaviours = serde_json::json!({
        "states":vec![[0,0];FACT_NAMES.len()],
        "blocks":FACT_NAMES.iter().map(|name|serde_json::json!({"name":name,"class":["Block"]})).collect::<Vec<_>>()
    });
    let facts =
        crate::blocks::BlockFacts::load_with_behaviour_json(dir, registry, &behaviours).unwrap();
    (assets, facts)
}

#[test]
fn saved_materials_match_resident_spans_and_surfaces() {
    let (dir, world) = fixture();
    let (assets, facts) = lod_fact_fixture(&dir.0);
    let save = SaveDir::with_lod_facts(dir.0.clone(), LevelShape::OVERWORLD, &facts);
    let mut disagreement = Vec::new();
    for (id, name) in FACT_NAMES.into_iter().enumerate() {
        let root = uniform_save(-1, string(name));
        let live = decode_lit(
            &root,
            assets.registry,
            &world.biomes,
            ColumnLayout::VANILLA,
            true,
        )
        .unwrap();
        let resident = crate::lod::summarize_with_facts(&live, &facts);
        // Independently pin the classification. Empty, fluid-only and lit
        // columns must all survive the actual region write/read boundary.
        let expected_state = match id {
            0 | 5 => None,
            4 => Some(1),
            _ => Some(id as u32),
        };
        let expected_emission = match id {
            2 => 13,
            6 => 15,
            _ => 0,
        };
        for col in resident.iter() {
            assert_eq!(
                col.spans.first().map(|s| s.state.0),
                expected_state,
                "{name}"
            );
            assert!(
                col.spans.iter().all(|s| s.light >> 12 == expected_emission),
                "{name}"
            );
            assert_eq!(
                col.surface.and_then(|s| s.water).is_some(),
                matches!(id, 1 | 4 | 6),
                "{name}"
            );
        }
        save.write_records("region", vec![(KEY, Some(root))], true)
            .unwrap();
        let saved = save
            .lod_surfaces_shared(KEY.0, KEY.1, &assets, &world.biomes, None)
            .columns
            .unwrap();
        if let Some(i) = (0..256).find(|&i| saved[i] != resident[i]) {
            disagreement.push((name, i, saved[i].clone(), resident[i].clone()));
        }
    }
    assert!(disagreement.is_empty(), "{disagreement:?}");
}

fn fluid_and_properties() -> Assets {
    static REGISTRY: OnceLock<BlockRegistry> = OnceLock::new();
    let registry = REGISTRY.get_or_init(|| {
        let lamp = |lit: &str| {
            Tag::compound([
                ("id", string("test:lamp")),
                (
                    "properties",
                    Tag::compound([("facing", string("north")), ("lit", string(lit))]),
                ),
            ])
        };
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            (
                "states",
                Tag::List(vec![
                    string("minecraft:air"),
                    string("minecraft:water"),
                    lamp("false"),
                    lamp("true"),
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:air", Tag::Int(0)),
                    ("minecraft:water", Tag::Int(1)),
                    ("test:lamp", Tag::Int(2)),
                ]),
            ),
        ]))
        .unwrap()
    });
    Assets {
        registry,
        properties: Properties::for_tests(&[
            (true, false, false, false),
            (false, true, false, false),
            (false, false, true, true),
            (false, false, true, true),
        ]),
        material_states: [BlockStateId(2); 6],
        blocks_fluid_flow: Default::default(),
    }
}

#[test]
fn saved_fluid_without_a_floor_keeps_its_surface() {
    let (_dir, world) = fixture();
    let assets = fluid_and_properties();
    let root = uniform_save(-1, string("minecraft:water"));
    let layout = ColumnLayout::VANILLA;
    let live = decode_lit(&root, assets.registry, &world.biomes, layout, true).unwrap();
    let columns = decode_lod_surfaces(&root, &assets, &world.biomes, layout, true, None).unwrap();
    for (i, col) in columns.iter().enumerate() {
        let x = (i % 16) as i32;
        let z = (i / 16) as i32;
        assert_eq!(
            col.surface,
            Some(Surface {
                height: live.min_y(),
                state: BlockStateId(live.get(x, live.min_y(), z)),
                water: Some((0, BlockStateId(live.get(x, -1, z)))),
                biome: live.biome(x, -1, z),
            })
        );
        assert_eq!(col.spans.len(), 1);
        assert_eq!((col.spans[0].min, col.spans[0].max), (-16, 0));
    }
}

#[test]
fn saved_partial_properties_preserve_a_nondefault_value() {
    let (_dir, world) = fixture();
    let assets = fluid_and_properties();
    let layout = ColumnLayout::VANILLA;
    let root = uniform_save(
        0,
        Tag::compound([
            ("id", string("test:lamp")),
            ("properties", Tag::compound([("lit", string("true"))])),
        ]),
    );
    let live = decode_lit(&root, assets.registry, &world.biomes, layout, true).unwrap();
    assert_eq!(live.get(1, 1, 1), 3);
    let columns = decode_lod_surfaces(&root, &assets, &world.biomes, layout, true, None).unwrap();
    for col in columns.iter() {
        assert_eq!(col.surface.unwrap().state.0, live.get(1, 1, 1));
        assert_eq!(col.spans[0].state.0, live.get(1, 1, 1));
    }
}
#[test]
fn gameplay_rejects_aliased_and_broken_sections_then_recovers() {
    let (_dir, world) = fixture();
    let game = gameplay(&world);
    let mut bad = Vec::new();
    let mut push = |label, edit: &dyn Fn(&mut Tag)| {
        let mut root = saved(Some(73));
        let Tag::List(parts) = root.tag.get_mut("sections").unwrap() else {
            unreachable!()
        };
        edit(&mut parts[0]);
        bad.push((label, root));
    };
    push("wrapped Y", &|s| put(s, "Y", Tag::Long((1i64 << 32) + 4)));
    push("fractional Y", &|s| {
        put(s, "Y", Tag::Float(4.5f32.to_bits()))
    });
    push("wrong Y type", &|s| put(s, "Y", string("4")));
    push("wrong light length", &|s| {
        put(s, "BlockLight", Tag::ByteArray(vec![0; 2047]))
    });
    push("bad block tag", &|s| put(s, "block_states", Tag::Int(0)));
    push("missing palette", &|s| {
        put(
            s,
            "block_states",
            Tag::compound([("data", Tag::LongArray(vec![0; 256]))]),
        )
    });
    push("truncated", &|s| {
        put(
            s.get_mut("block_states").unwrap(),
            "data",
            Tag::LongArray(vec![0; 255]),
        )
    });
    push("late index", &|s| {
        let mut words = vec![0; 256];
        words[255] = 3i64 << 60;
        put(
            s.get_mut("block_states").unwrap(),
            "data",
            Tag::LongArray(words),
        )
    });
    push("bad state", &|s| {
        put(
            s,
            "block_states",
            Tag::compound([("palette", Tag::List(vec![Tag::Int(8)]))]),
        )
    });
    push("unknown state", &|s| {
        put(
            s,
            "block_states",
            Tag::compound([(
                "palette",
                Tag::List(vec![Tag::compound([("id", string("missing:block"))])]),
            )]),
        )
    });
    push("biome index", &|s| {
        put(
            s,
            "biomes",
            Tag::compound([
                (
                    "palette",
                    Tag::List(vec![string("a"), string("b"), string("c")]),
                ),
                ("data", Tag::LongArray(vec![0, 3i64 << 62])),
            ]),
        )
    });
    push("invalid biome", &|s| {
        put(
            s,
            "biomes",
            Tag::compound([("palette", Tag::List(vec![Tag::Int(2)]))]),
        )
    });
    let mut root = saved(Some(73));
    let Tag::List(parts) = root.tag.get_mut("sections").unwrap() else {
        unreachable!()
    };
    parts.push(parts[0].clone());
    bad.push(("duplicate", root));
    let mut wrong = saved(None);
    put(&mut wrong.tag, "sections", Tag::Int(0));
    bad.push(("wrong list", wrong));
    let (x, z) = KEY;
    let mut calls = 0;
    let mut accepted = Vec::new();
    for (label, root) in bad {
        for stage in ["minecraft:full", "minecraft:features"] {
            let mut broken = root.clone();
            put(&mut broken.tag, "Status", string(stage));
            write(&world, Some(broken));
            if !matches!(game.start_chunk(&mut calls, x, z), ChunkStart::Failed) {
                accepted.push((label, stage));
            }
        }
    }
    write(&world, Some(saved(Some(73))));
    assert!(matches!(
        game.start_chunk(&mut calls, x, z),
        ChunkStart::Saved(_)
    ));
    assert!(accepted.is_empty(), "published {accepted:?}");
    assert_eq!(calls, 0);
}

#[test]
fn gameplay_section_and_proto_coordinates_do_not_overflow() {
    let (_dir, world) = fixture();
    let mut root = saved(Some(73));
    let Tag::List(parts) = root.tag.get_mut("sections").unwrap() else {
        unreachable!()
    };
    put(&mut parts[0], "Y", Tag::Int(i32::MAX));
    assert!(
        decode_with(
            &root,
            world.registry.registry,
            &world.biomes,
            None,
            ColumnLayout::VANILLA
        )
        .is_none()
    );
    let mut root = saved(Some(73));
    put(&mut root.tag, "Status", string("minecraft:features"));
    put(
        &mut root.tag,
        "PostProcessing",
        Tag::List(vec![Tag::List(vec![Tag::Short(1)])]),
    );
    for y in [
        Tag::Int(i32::MIN),
        Tag::Long(1i64 << 32),
        Tag::Double(f64::NAN.to_bits()),
    ] {
        put(&mut root.tag, "yPos", y);
        assert!(
            decode_proto(
                &root,
                world.registry.registry,
                &world.biomes,
                None,
                ColumnLayout::VANILLA
            )
            .is_none()
        );
    }
}

#[test]
fn gameplay_accepts_unused_entries_and_exterior_light_sections() {
    let (_dir, world) = fixture();
    let game = gameplay(&world);
    let mut root = saved(Some(73));
    let Tag::List(sections) = root.tag.get_mut("sections").unwrap() else {
        unreachable!()
    };
    let block = sections[0].get_mut("block_states").unwrap();
    let Tag::List(entries) = block.get_mut("palette").unwrap() else {
        unreachable!()
    };
    entries.push(Tag::compound([("id", string("removed:unused"))]));
    for y in [-5, 20] {
        sections.push(Tag::compound([
            ("Y", Tag::Byte(y)),
            ("SkyLight", Tag::ByteArray(vec![255; 2048])),
        ]));
    }
    write(&world, Some(root));
    let mut calls = 0;
    let ChunkStart::Saved(column) = game.start_chunk(&mut calls, KEY.0, KEY.1) else {
        panic!("valid sparse chunk")
    };
    assert_eq!(
        column.block(0, 73, 0),
        world.registry.registry.default_state("test:dirt").unwrap()
    );
    assert_eq!(calls, 0);
}

#[test]
fn light_import_cannot_wrap_a_large_coordinate_onto_a_valid_section() {
    let mut chunk = Chunk::empty(0, 0);
    let section = Tag::compound([
        ("Y", Tag::Long((1i64 << 32) + 4)),
        ("BlockLight", Tag::ByteArray(vec![0xff; 2048])),
    ]);
    let tag = Tag::compound([
        ("isLightOn", Tag::Byte(1)),
        ("sections", Tag::List(vec![section])),
    ]);
    load_light(&tag, &mut chunk, false);
    assert!(chunk.light_loaded);
    assert_eq!(chunk.sections[8].light(0), 0);
}

struct GridSource {
    calls: Arc<AtomicU64>,
    length: Option<usize>,
}
impl LodSampler for GridSource {
    fn sample(&mut self, _: i32, _: i32) -> Option<Surface> {
        panic!("a mixed tile needs the generator's whole grid")
    }
    fn grid(&mut self, _: i32, _: i32, _: i32, side: usize) -> Vec<crate::lod::Column> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        (0..self.length.unwrap_or(side * side))
            .map(|i| {
                crate::lod::Column::from_surface(Some(Surface {
                    height: 100 + i as i32,
                    state: BlockStateId(1),
                    biome: 0,
                    water: None,
                }))
            })
            .collect()
    }
}

#[test]
fn complete_saved_grid_survives_an_unavailable_generator() {
    let (_dir, world) = fixture();
    let calls = Arc::new(AtomicU64::new(0));
    let mut reader = worker(&world);
    reader.inner = Box::new(GridSource {
        calls: calls.clone(),
        length: Some(0),
    });
    for y in [Some(69), None, Some(72)] {
        write(&world, Some(saved(y)));
        check(&mut reader, y.map(|h| h as i16));
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[test]
fn mixed_saved_grid_rejects_incomplete_or_extra_procedural_rows() {
    let (_dir, world) = fixture();
    write(&world, Some(saved(Some(69))));
    let mut reader = worker(&world);
    let calls = Arc::new(AtomicU64::new(0));
    for length in [Some(0), Some(3), Some(5), None] {
        reader.inner = Box::new(GridSource {
            calls: calls.clone(),
            length,
        });
        let grid = reader.grid(KEY.0 * 16, KEY.1 * 16, 16, 2);
        if length.is_some() {
            assert!(
                grid.is_empty(),
                "invalid length {length:?} became {} columns",
                grid.len()
            );
        } else {
            let heights: Vec<_> = grid.iter().map(|c| c.spans.last().unwrap().max).collect();
            assert_eq!(heights, [70, 101, 102, 103]);
        }
    }
    assert_eq!(calls.load(Ordering::Relaxed), 4);
}

#[test]
fn mixed_saved_grid_cannot_deliver_a_prefix_edited_during_the_preview() {
    struct Editing(Option<Arc<Persistent<Seed>>>);
    impl LodSampler for Editing {
        fn sample(&mut self, _: i32, _: i32) -> Option<Surface> {
            unreachable!()
        }
        fn grid(&mut self, _: i32, _: i32, _: i32, side: usize) -> Vec<crate::lod::Column> {
            if let Some(world) = self.0.take() {
                write(&world, Some(saved(Some(91))));
            }
            vec![crate::lod::Column::default(); side * side]
        }
    }
    let (_dir, world) = fixture();
    write(&world, Some(saved(Some(58))));
    let mut reader = worker(&world);
    reader.inner = Box::new(Editing(Some(world.clone())));
    let grid = reader.grid(KEY.0 * 16, KEY.1 * 16, 16, 2);
    if !grid.is_empty() {
        assert_eq!(grid[0].spans[0].max, 92);
    }
    let fresh = reader.grid(KEY.0 * 16, KEY.1 * 16, 16, 2);
    assert_eq!(fresh.len(), 4);
    assert_eq!(fresh[0].spans[0].max, 92);
}

#[test]
fn saved_grid_runs_end_at_chunk_boundaries_in_negative_space() {
    let (_dir, world) = fixture();
    write(&world, Some(saved(Some(68))));
    let calls = Arc::new(AtomicU64::new(0));
    let mut reader = worker(&world);
    reader.inner = Box::new(GridSource {
        calls: calls.clone(),
        length: None,
    });
    for stride in [1, 2, 4, 8, 16] {
        let side = 16 / stride as usize + 2;
        let grid = reader.grid(KEY.0 * 16 - stride, KEY.1 * 16 - stride, stride, side);
        assert_eq!(grid.len(), side * side);
        for (i, column) in grid.iter().enumerate() {
            let (dx, dz) = (i % side, i / side);
            if dx == 0 || dz == 0 || dx == side - 1 || dz == side - 1 {
                assert_eq!(column.surface.unwrap().height, 100 + i as i32);
            } else {
                let (x, z) = ((dx - 1) * stride as usize, (dz - 1) * stride as usize);
                let occupied = (x < 4 && z < 4)
                    || stride >= 4
                    || ((x + stride as usize) % 4 == 0 && (z + stride as usize) % 4 == 0);
                assert_eq!(
                    column.spans.is_empty(),
                    !occupied,
                    "at {dx} {dz} stride {stride}"
                );
                if occupied {
                    assert_eq!(column.spans[0].max, 69);
                }
            }
        }
    }
    reader.set_approximate(true);
    assert_eq!(
        reader.grid(KEY.0 * 16, KEY.1 * 16, 16, 1)[0]
            .surface
            .unwrap()
            .height,
        100
    );
    assert_eq!(calls.load(Ordering::Relaxed), 6);
}

fn saved_tile(side: i32) -> Vec<((i32, i32), Option<NamedTag>)> {
    (0..side * side)
        .map(|i| {
            let key = (KEY.0 + i % side, KEY.1 + i / side);
            let mut record = saved(Some(55 + i % 34));
            put(&mut record.tag, "xPos", Tag::Int(key.0));
            put(&mut record.tag, "zPos", Tag::Int(key.1));
            (key, Some(record))
        })
        .collect()
}

#[test]
fn mixed_grid_releases_section_keys_before_generating_missing_columns() {
    struct Probe(Arc<Persistent<Seed>>, GridSource);
    impl LodSampler for Probe {
        fn sample(&mut self, _: i32, _: i32) -> Option<Surface> {
            unreachable!()
        }
        fn grid(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<crate::lod::Column> {
            {
                let cache = self.0.save.lod_decoded.lock().unwrap();
                // This fixture repeats every 34 records. Its second and third
                // copies must share columns, with no weak grid key left.
                let at = |n| {
                    cache.chunks[&(KEY.0 + n, KEY.1 + n)]
                        .columns
                        .as_ref()
                        .unwrap()
                };
                assert!(Arc::ptr_eq(at(2), at(4)));
                assert_eq!(Arc::weak_count(at(2)), 0);
            }
            self.1.grid(x, z, stride, side)
        }
    }
    let (_dir, world) = fixture();
    let mut records = saved_tile(16);
    records.pop();
    world.save.write_records("region", records, true).unwrap();
    let mut reader = worker(&world);
    let source = GridSource {
        calls: Arc::new(AtomicU64::new(0)),
        length: None,
    };
    reader.inner = Box::new(Probe(world.clone(), source));
    let grid = reader.grid(KEY.0 * 16, KEY.1 * 16, 16, 16);
    assert_eq!(grid.len(), 256);
    assert_eq!(grid[255].surface.unwrap().height, 355);
}

#[test]
fn equal_disk_sections_share_columns_but_never_skip_a_grid_edit_or_record_check() {
    let (_dir, world) = fixture();
    let key = |i: i32| (KEY.0 + i % 16, KEY.1 + i / 16);
    let at = |i, y| {
        let mut root = saved(Some(y));
        put(&mut root.tag, "xPos", Tag::Int(key(i).0));
        put(&mut root.tag, "zPos", Tag::Int(key(i).1));
        root
    };
    let save = &world.save;
    let records = (0..256).map(|i| (key(i), Some(at(i, 55)))).collect();
    save.write_records("region", records, true).unwrap();
    let mut reader = worker(&world);
    reader.inner = Box::new(GridSource {
        calls: Arc::new(AtomicU64::new(0)),
        length: Some(0),
    });
    let mut grid = || reader.grid(KEY.0 * 16, KEY.1 * 16, 16, 16);
    let initial = grid();
    assert_eq!(initial.len(), 256);
    assert!(initial.iter().all(|c| c.spans[0].max == 56));
    let columns = |i| {
        save.lod_decoded.lock().unwrap().chunks[&key(i)]
            .columns
            .clone()
            .unwrap()
    };
    let shared = columns(1);
    assert!(!Arc::ptr_eq(&shared, &columns(0)));
    assert!(Arc::ptr_eq(&shared, &columns(255)));

    let replace = |record, wait| {
        save.write_records("region", vec![(key(255), Some(record))], wait)
            .unwrap()
    };
    replace(at(254, 55), true);
    assert!(grid().is_empty(), "wrong chunk address");
    let mut proto = at(255, 55);
    put(&mut proto.tag, "Status", string("minecraft:carvers"));
    replace(proto, true);
    assert!(grid().is_empty(), "unfinished terrain");
    let mut malformed = at(255, 55);
    let Tag::List(list) = malformed.tag.get_mut("sections").unwrap() else {
        unreachable!()
    };
    put(&mut list[0], "SkyLight", Tag::ByteArray(vec![0; 2047]));
    replace(malformed, true);
    assert!(grid().is_empty(), "bad light length");

    // Keep the replacement pending until the reader has seen it.
    let disk = save.regions.lock().unwrap();
    replace(at(255, 90), false);
    assert_eq!(save.pending_writes(), 1);
    let changed = grid();
    assert_eq!(changed.len(), 256);
    assert_eq!(&initial[..255], &changed[..255]);
    assert_eq!(changed[255].spans[0].max, 91);
    assert!(!Arc::ptr_eq(&shared, &columns(255)));
    drop(disk);
    save.flush().unwrap();
    replace(at(255, 55), true);
    assert_eq!(grid(), initial);
    assert!(
        !Arc::ptr_eq(&shared, &columns(255)),
        "key leaked to a later grid"
    );
}

#[test]
fn large_saved_grid_tracks_edits_across_region_and_worker_cache_boundaries() {
    let (_dir, world) = fixture();
    world
        .save
        .write_records("region", saved_tile(16), true)
        .unwrap();
    let calls = Arc::new(AtomicU64::new(0));
    let mut reader = worker(&world);
    reader.inner = Box::new(GridSource {
        calls: calls.clone(),
        length: Some(0),
    });
    // Mix a prior observation with the rest of the tile on disk.
    assert_eq!(reader.sample(KEY.0 * 16, KEY.1 * 16).unwrap().height, 56);
    for first in [56, 92] {
        if first == 92 {
            write(&world, Some(saved(Some(91))));
        }
        let grid = reader.grid(KEY.0 * 16, KEY.1 * 16, 16, 16);
        assert_eq!(grid.len(), 256);
        for (i, cell) in grid.iter().enumerate() {
            let height = if i == 0 { first } else { 56 + (i % 34) as i16 };
            assert_eq!(cell.spans[0].max, height, "at {i}");
        }
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[test]
fn large_saved_grid_retries_an_unreadable_last_region() {
    let (_dir, world) = fixture();
    let file = hold_publication(&world, true);
    let mut reader = worker(&world);
    let (x, z) = ((KEY.0 - 15) * 16, (KEY.1 - 15) * 16);
    assert!(reader.grid(x, z, 16, 16).is_empty());
    fs4::FileExt::unlock(&file).unwrap();
    let recovered = reader.grid(x, z, 16, 16);
    assert_eq!(recovered.len(), 256);
    assert_eq!(recovered[255].spans[0].max, 74);
}

fn compare_registry_grid(
    dir: &Path,
    assets: Assets,
    facts: &crate::blocks::BlockFacts,
    biomes: Arc<Biomes>,
) {
    let registry = assets.registry;
    assert!(!registry.is_empty());
    let save = SaveDir::with_lod_facts(dir.join("sweep"), LevelShape::OVERWORLD, facts);
    let world = Arc::new(Persistent {
        inner: Arc::new(Seed),
        save: Arc::new(save),
        registry: Arc::new(assets),
        biomes,
    });
    let mut reader = worker(&world);
    let mut checked = 0;
    // Reuse the coordinate between writes. An old sampler answer must fail.
    for y in [-1, 319] {
        for base in (0..registry.len()).step_by(256) {
            let count = (registry.len() - base).min(256);
            let mut source = Chunk::empty(KEY.0, KEY.1);
            source.lit = true;
            for i in 0..count {
                source.set((i % 16) as i32, y, (i / 16) as i32, (base + i) as u32);
            }
            write(&world, Some(encode(&source, registry, &world.biomes)));
            let root = world.save.raw_chunk(KEY.0, KEY.1).unwrap();
            let live =
                decode_lit(&root, registry, &world.biomes, ColumnLayout::VANILLA, true).unwrap();
            for i in 0..count {
                assert_eq!(
                    live.get((i % 16) as i32, y, (i / 16) as i32),
                    (base + i) as u32
                );
            }
            let resident = crate::lod::summarize_with_facts(&live, facts);
            for width in [1, 2, 4, 8, 16] {
                let side = 16 / width;
                let grid = reader.grid(KEY.0 * 16, KEY.1 * 16, width as i32, side);
                assert!(!reader.waited());
                assert_eq!(grid.len(), side * side);
                for (i, actual) in grid.iter().enumerate() {
                    let (x, z) = ((i % side) * width, (i / side) * width);
                    let expected = crate::lod::Column::reduced(&resident, x, z, width);
                    assert_eq!(
                        actual, &expected,
                        "base {base}, y {y}, x {x}, z {z}, width {width}"
                    );
                }
            }
            checked += count;
        }
    }
    assert_eq!(checked, registry.len() * 2);
    eprintln!(
        "Compared {} states at two heights across five saved grid levels",
        registry.len()
    );
}

#[test]
fn compact_registry_grid_matches_the_resident_chunk() {
    let (dir, world) = fixture();
    let (assets, facts) = lod_fact_fixture(&dir.0);
    compare_registry_grid(&dir.0, assets, &facts, world.biomes.clone());
}

#[test]
#[ignore = "requires prepared 26.3 resources in HORIZON_TEST_RESOURCES"]
fn prepared_registry_grid_matches_the_resident_chunk() {
    let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"));
    let assets = Assets::load(&root).expect("assets");
    let facts = crate::blocks::BlockFacts::load(&root, assets.registry).expect("facts");
    let biomes = Arc::new(Biomes::load(&root).expect("biomes"));
    let (dir, _) = fixture();
    compare_registry_grid(&dir.0, assets, &facts, biomes);
}

#[test]
fn mixed_grid_skips_exactly_the_saved_cells_for_an_independent_generator() {
    #[derive(Default)]
    struct Counting(std::sync::Mutex<Vec<(i32, i32)>>);
    impl ChunkGenerator for Counting {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
            unreachable!()
        }
        fn finish(&self, _: Proto) -> Chunk {
            unreachable!()
        }
        fn lod_surface(&self, _: &mut (), x: i32, z: i32) -> Option<Surface> {
            self.0.lock().unwrap().push((x, z));
            Seed.lod_surface(&mut (), x, z)
        }
    }
    let (_dir, world) = fixture();
    let source = Arc::new(Counting::default());
    let mut reader = worker(&world);
    reader.inner = source.clone().lod_sampler();
    for height in [Some(69), None] {
        write(&world, Some(saved(height)));
        for stride in [1, 2, 4, 8, 16] {
            let side = (16 / stride + 2) as usize;
            for (left, top) in [(1, 1), (0, 0), (2, 0), (0, 2), (2, 2)] {
                let x = KEY.0 * 16 - left * stride;
                let z = KEY.1 * 16 - top * stride;
                let oracle = worker(&world).grid(x, z, stride, side);
                assert_eq!(oracle.len(), side * side);
                let actual = reader.grid(x, z, stride, side);
                assert_eq!(actual, oracle);
                let expected: Vec<_> = (0..side * side)
                    .map(|i| {
                        (
                            x + (i % side) as i32 * stride,
                            z + (i / side) as i32 * stride,
                        )
                    })
                    .filter(|(wx, wz)| (wx >> 4, wz >> 4) != KEY)
                    .collect();
                let mut calls = source.0.lock().unwrap();
                assert_eq!(
                    calls.len(),
                    expected.len(),
                    "stride {stride}, saved {height:?}"
                );
                assert_eq!(*calls, expected);
                calls.clear();
            }
        }
    }
}

#[test]
fn shared_chunk_results_never_cover_a_subgrid_or_survive_a_light_edit() {
    let (_dir, world) = fixture();
    let key = |i: i32| (KEY.0 + i % 16, KEY.1 + i / 16);
    let record = |i, light| {
        let mut root = saved(Some(55));
        put(&mut root.tag, "xPos", Tag::Int(key(i).0));
        put(&mut root.tag, "zPos", Tag::Int(key(i).1));
        let Tag::List(parts) = root.tag.get_mut("sections").unwrap() else {
            panic!()
        };
        put(
            &mut parts[0],
            "BlockLight",
            Tag::ByteArray(vec![light; 2048]),
        );
        (key(i), Some(root))
    };
    let save = &world.save;
    save.write_records("region", (0..256).map(|i| record(i, 0)).collect(), true)
        .unwrap();
    let mut reader = worker(&world);
    let full = |reader: &mut SavedLodSampler<Seed>| reader.grid(KEY.0 * 16, KEY.1 * 16, 16, 16);
    let before = full(&mut reader);
    assert_eq!(before.len(), 256);
    assert_eq!(full(&mut reader), before);
    let (x, z) = key(1);
    let source = {
        let cache = save.lod_decoded.lock().unwrap();
        let first = &cache.chunks[&key(0)];
        let a = &cache.chunks[&key(1)];
        let b = &cache.chunks[&key(255)];
        assert!(first.whole.is_none());
        assert!(Arc::ptr_eq(
            a.whole.as_ref().unwrap(),
            b.whole.as_ref().unwrap()
        ));
        assert_eq!(a.whole.as_ref().unwrap().get(), Some(&before[1].spans));
        a.columns.clone().unwrap()
    };
    for stride in [1, 2, 4, 8] {
        let n = 16 / stride;
        let cells = reader.grid(x * 16, z * 16, stride as i32, n);
        assert_eq!(cells.len(), n * n);
        assert!(cells.iter().any(|c| *c != before[1]));
        for (i, c) in cells.iter().enumerate() {
            assert_eq!(
                c,
                &crate::lod::Column::reduced(&source, i % n * stride, i / n * stride, stride)
            );
        }
    }
    save.write_records("region", vec![record(1, 255)], true)
        .unwrap();
    let next = full(&mut reader);
    assert_eq!(next.len(), 256);
    assert_eq!(before[1].spans[0].max, next[1].spans[0].max);
    assert_ne!(before[1].spans[0].light, next[1].spans[0].light);
    assert_eq!(next[0], before[0]);
    assert_eq!(next[2..], before[2..]);
    let cache = save.lod_decoded.lock().unwrap();
    let changed = &cache.chunks[&key(1)];
    assert!(changed.whole.is_none());
    assert!(!Arc::ptr_eq(&source, changed.columns.as_ref().unwrap()));
}
