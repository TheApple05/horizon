//! Asset-free M02/R02 experiment. Run with
//! cargo test -p horizon-client-render --test chunk_snapshots -- --nocapture
//!
//! One changing bottom section and 23 shared air sections per column.
//! Count backing capacities by live section address. The separate structural
//! estimate excludes allocator padding, worker queues, the flat oracle and
//! interned sections no longer reachable through the sampled columns.
use horizon_client_render::chunk::{Chunk, ColumnCensus, Light, MIN_Y, share_uniform};
use sha2::{Digest, Sha256};
use std::sync::{Arc, mpsc::sync_channel};

#[derive(Clone, Copy, Debug)]
enum Pattern {
    Uniform,
    SparseSky,
    SparseBlock,
    Dense,
}

#[derive(Clone)]
struct Flat {
    blocks: [u32; 4096],
    light: [u8; 4096],
    biomes: [u16; 64],
}

fn fixture(pattern: Pattern) -> (Chunk, Flat) {
    let mut flat = Flat {
        blocks: [0; 4096],
        light: [0xf0; 4096],
        biomes: [0; 64],
    };
    match pattern {
        Pattern::Uniform => {}
        Pattern::SparseSky | Pattern::SparseBlock => {
            for i in [0, 17, 2048, 4095] {
                flat.blocks[i] = 7;
                flat.light[i] = if matches!(pattern, Pattern::SparseSky) {
                    0xa0
                } else {
                    0xf5
                };
            }
            flat.biomes[63] = 3;
        }
        Pattern::Dense => {
            flat.blocks = std::array::from_fn(|i| i as u32 + 1);
            flat.light = std::array::from_fn(|i| (i * 37) as u8);
            flat.biomes = std::array::from_fn(|i| i as u16);
        }
    }
    let mut chunk = Chunk::empty(-2, 3);
    chunk.replace_blocks(0, &flat.blocks);
    for (i, &b) in flat.biomes.iter().enumerate() {
        let i = i as i32;
        chunk.set_biome_cell(i % 4, i / 16, i / 4 % 4, b);
    }
    let section = Arc::make_mut(&mut chunk.sections[0]);
    section.light = Light::Full(Box::new(flat.light));
    section.compact();
    share_uniform(&mut chunk.sections);
    (chunk, flat)
}

// Every edit revisits one of two positions so a replayed stale value fails.
fn input(tick: usize) -> (usize, u32, u8, u16) {
    let i = if tick.is_multiple_of(2) { 0 } else { 4095 };
    (i, 5000 + tick as u32, (tick * 19) as u8, tick as u16)
}

fn apply(chunk: &mut Chunk, tick: usize) {
    let (i, state, light, biome) = input(tick);
    let local = if i == 0 { 0 } else { 15 };
    chunk.set(local, MIN_Y + local, local, state);
    let q = local / 4;
    chunk.set_biome_cell(q, q, q, biome);
    let section = Arc::make_mut(&mut chunk.sections[0]);
    let mut values = section.light.to_array();
    values[i] = light;
    section.light = Light::packed(values);
}

impl Flat {
    fn edit(&mut self, tick: usize) {
        let (i, state, light, biome) = input(tick);
        self.blocks[i] = state;
        self.light[i] = light;
        self.biomes[if i == 0 { 0 } else { 63 }] = biome;
    }

    // Compare coordinate queries with the flat oracle. Hash in y,z,x order
    // with integer fields in little endian for the thread join.
    fn verify(&self, chunk: &Chunk) -> [u8; 32] {
        let mut digest = Sha256::new();
        let mut heights = [MIN_Y; 256];
        for i in 0..4096 {
            let (x, y, z) = (
                (i % 16) as i32,
                MIN_Y + (i / 256) as i32,
                (i / 16 % 16) as i32,
            );
            let block = chunk.get(x, y, z);
            let light = chunk.light(x, y, z);
            let biome = chunk.biome(x, y, z);
            assert_eq!(block, self.blocks[i], "block {i}");
            assert_eq!(light, self.light[i], "light {i}");
            let cell = i / 1024 * 16 + i / 64 % 4 * 4 + i / 4 % 4;
            assert_eq!(biome, self.biomes[cell], "biome {i}");
            if self.blocks[i] != 0 {
                heights[i % 256] = y + 1;
            }
            digest.update(block.to_le_bytes());
            digest.update([light]);
            digest.update(biome.to_le_bytes());
        }
        for (i, height) in heights.into_iter().enumerate() {
            let (x, z) = (i as i32 % 16, i as i32 / 16);
            assert_eq!(chunk.world_surface(x, z, |b| b == 0), height);
            assert_eq!(chunk.motion_blocking(x, z, |b| b != 0), height);
        }
        for section in &chunk.sections[1..] {
            assert!(section.is_uniform(0));
            assert!(section.biomes.is_uniform(0));
            assert!(matches!(section.light, Light::Uniform(0xf0)));
        }
        digest.finalize().into()
    }
}

fn measure(pattern: Pattern, stage: &str, columns: &[&Chunk]) -> usize {
    let mut c = ColumnCensus::default();
    let mut seen = Default::default();
    for column in columns {
        column.census(&mut c, &mut seen);
    }
    let backing = c.block_bytes + c.biome_bytes + c.light_bytes;
    println!(
        "{pattern:?} {stage} columns={} unique={} blocks={} biomes={} light={} backing={} heightmaps={} records_and_lists={}",
        c.columns,
        c.unique_sections,
        c.block_bytes,
        c.biome_bytes,
        c.light_bytes,
        backing,
        c.heightmap_bytes,
        c.column_bytes + c.section_record_bytes
    );
    assert_eq!(c.heightmap_bytes, columns.len() * 2 * 256 * 2);
    backing
}

#[test]
fn parked_clone_and_independent_edits_account_for_each_backing_once() {
    use Pattern::*;
    for (pattern, light_bytes) in [
        (Uniform, 0),
        (SparseSky, 2048),
        (SparseBlock, 2048),
        (Dense, 4096),
    ] {
        let (mut live, mut expected) = fixture(pattern);
        let original = expected.clone();
        let source = original.verify(&live);
        assert_eq!(live.sections[0].light.heap_bytes(), light_bytes);
        let first = measure(pattern, "source", &[&live]);
        assert_eq!(first, live.sections[0].heap_bytes());
        let parked = live.clone();
        assert_eq!(measure(pattern, "shared", &[&live, &parked]), first);
        for (a, b) in live.sections.iter().zip(&parked.sections) {
            assert!(Arc::ptr_eq(a, b));
        }

        // Control reproduces the old unconditional Arc::make_mut path.
        let mut eager = parked.clone();
        let value = original.blocks[0];
        assert_eq!(Arc::make_mut(&mut eager.sections[0]).set(0, value), value);
        let extra = eager.sections[0].heap_bytes();
        assert_eq!(
            measure(pattern, "forced_copy", &[&live, &eager]),
            first + extra
        );
        drop(eager);
        let mut repeat = parked.clone();
        assert_eq!(repeat.set(0, MIN_Y, 0, value), value);
        repeat.set_biome_cell(3, 3, 3, original.biomes[63]);
        assert_eq!(measure(pattern, "same_value", &[&live, &repeat]), first);
        assert!(Arc::ptr_eq(&live.sections[0], &repeat.sections[0]));
        assert_eq!(original.verify(&repeat), source);
        let mut biome_edit = original.clone();
        biome_edit.biomes[63] = 4;
        repeat.set_biome_cell(3, 3, 3, 4);
        assert!(!Arc::ptr_eq(&live.sections[0], &repeat.sections[0]));
        assert_ne!(biome_edit.verify(&repeat), source);
        assert_eq!(original.verify(&live), source);
        drop(repeat);

        let old = Arc::downgrade(&parked.sections[0]);
        apply(&mut live, 1);
        expected.edit(1);
        let edited = expected.verify(&live);
        assert_ne!(edited, source);
        assert_eq!(original.verify(&parked), source);
        let changed = live.sections[0].heap_bytes();
        assert_eq!(
            measure(pattern, "edited", &[&live, &parked]),
            first + changed
        );

        let mut foreground = live.clone();
        let mut branch = expected.clone();
        apply(&mut foreground, 2);
        branch.edit(2);
        assert_ne!(branch.verify(&foreground), edited);
        assert_eq!(expected.verify(&live), edited);
        assert_eq!(original.verify(&parked), source);
        assert_eq!(
            measure(pattern, "branched", &[&live, &parked, &foreground]),
            first + changed + foreground.sections[0].heap_bytes()
        );
        let detached = Arc::downgrade(&foreground.sections[0]);
        drop(foreground);
        assert!(detached.upgrade().is_none());
        drop(parked);
        // Uniform air is still shared by the other 23 slots and the interner.
        assert_eq!(old.upgrade().is_some(), matches!(pattern, Uniform));
        assert_eq!(measure(pattern, "released", &[&live]), changed);
        assert_eq!(expected.verify(&live), edited);
    }
}

#[test]
fn queued_versions_match_synchronous_queries_in_order() {
    // Logical ticks only. This exercises the snapshot boundary, not a
    // running Integrated server, a 20 TPS deadline or physical presentation.
    let (mut live, mut oracle) = fixture(Pattern::SparseSky);
    let mut reader = oracle.clone();
    let (tx, rx) = sync_channel::<(usize, [u8; 32], Chunk)>(3);
    let worker = std::thread::spawn(move || {
        for tick in 1..=20 {
            let (event, synchronous, snapshot) = rx.recv().unwrap();
            assert_eq!(event, tick);
            reader.edit(tick);
            assert_eq!(reader.verify(&snapshot), synchronous);
        }
        assert!(rx.recv().is_err());
    });
    let mut versions = Vec::new();
    for tick in 1..=20 {
        apply(&mut live, tick);
        oracle.edit(tick);
        versions.push(Arc::downgrade(&live.sections[0]));
        tx.send((tick, oracle.verify(&live), live.clone())).unwrap();
    }
    drop(tx);
    worker.join().unwrap();
    assert!(versions[..19].iter().all(|v| v.upgrade().is_none()));
    assert!(versions[19].upgrade().is_some());
    drop(live);
    assert!(versions[19].upgrade().is_none());
}
