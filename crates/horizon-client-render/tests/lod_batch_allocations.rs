//! Count requests to the game's allocator on the calling thread only.
//! Check a 64-chunk generation batch and all 85 reductions of another
//! chunk. Each budget measures requested bytes for its own fixture.
use horizon_client_render::lod::{
    Column, Span, Surface,
    cache::{DiskCache, ReadBatch, WriteBatch},
};
use horizon_threads::ALLOCATOR;
use horizon_world::registry::BlockStateId;
use std::{
    alloc::{GlobalAlloc, Layout},
    cell::Cell,
    path::Path,
};

#[derive(Clone, Copy, Debug, Default)]
struct Bytes {
    requested: usize,
    live: isize,
    peak: isize,
}
thread_local! {
    static COUNT: Cell<Option<Bytes>> = const { Cell::new(None) };
}

fn record(old: usize, new: usize) {
    // The allocator can also run during thread teardown.
    let _ = COUNT.try_with(|counter| {
        if let Some(mut bytes) = counter.get() {
            bytes.requested = bytes.requested.saturating_add(new);
            bytes.live = bytes.live.saturating_add(new as isize - old as isize);
            bytes.peak = bytes.peak.max(bytes.live);
            counter.set(Some(bytes));
        }
    });
}

#[global_allocator]
static METER: Meter = Meter;
struct Meter;

// SAFETY: Forward each request once with the original pointer, size and
// alignment. Only count successful allocations. The counters never allocate.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { ALLOCATOR.alloc(layout) };
        if !ptr.is_null() {
            record(0, layout.size());
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { ALLOCATOR.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record(0, layout.size());
        }
        ptr
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let out = unsafe { ALLOCATOR.realloc(ptr, layout, size) };
        if !out.is_null() {
            record(layout.size(), size);
        }
        out
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { ALLOCATOR.dealloc(ptr, layout) };
        record(layout.size(), 0);
    }
}

fn write(dir: &Path, data: &[[Column; 256]], batch: bool) -> Bytes {
    COUNT.set(Some(Bytes::default()));
    {
        let cache = DiskCache::new(dir.to_owned(), 17);
        let mut writer = WriteBatch::default();
        for (i, columns) in data.iter().enumerate() {
            let (x, z) = (i as i32 % 8 - 8, i as i32 / 8);
            if batch {
                writer.put(&cache, x, z, columns);
            } else {
                cache.put(x, z, columns);
            }
        }
    }
    let bytes = COUNT.take().unwrap();
    let reopened = DiskCache::new(dir.to_owned(), 17);
    for (i, columns) in data.iter().enumerate() {
        let got = reopened.get(i as i32 % 8 - 8, i as i32 / 8).unwrap();
        assert_eq!(got.as_ref(), columns);
    }
    bytes
}

#[test]
fn a_generation_batch_keeps_each_frame_and_releases_its_compressor() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-lod-batch-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let data: Vec<_> = (0..64)
        .map(|i| {
            std::array::from_fn(|n| {
                Column::from_surface(Some(Surface {
                    height: 42 + i + (n % 7) as i32,
                    state: BlockStateId(1),
                    water: None,
                    biome: n as u16 % 3,
                }))
            })
        })
        .collect();
    for (label, period) in [("distinct", 64), ("interleaved", 16)] {
        let data: Vec<_> = (0..64).map(|i| data[i % period].clone()).collect();
        let dir = dir.join(label);
        let single = write(&dir.join("one"), &data, false);
        let batch = write(&dir.join("all"), &data, true);
        let file = |name: &str| std::fs::read(dir.join(name).join("r.-1.0.hlod")).unwrap();
        assert_eq!(file("one"), file("all"));
        eprintln!("{label} one at a time {single:?}, batch {batch:?}");
        assert!(single.requested > 0 && batch.requested > 0);
        assert!(batch.requested <= single.requested / 4);
        assert!(batch.peak > 0 && batch.peak < 1024 * 1024);
        assert_eq!(batch.live, 0);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn repeated_columns_and_shared_layers_stay_inline_at_every_level() {
    // Varying block and sky light between leaves rules out copying the
    // first column. All leaves share the bounds and material of each run.
    let columns = std::array::from_fn(|i| {
        let mut column = Column::default();
        for j in 0..4 {
            column.push(Span {
                min: -96 + j * 16,
                max: -80 + j * 16,
                state: BlockStateId(1 + j as u32 % 2),
                biome: 17,
                light: ((i % 16) as u16) << 12 | ((i / 16) as u16) << 4,
            });
        }
        column
    });
    COUNT.set(Some(Bytes::default()));
    let mut checked = 0;
    for width in [2, 4, 8, 16] {
        for z in (0..16).step_by(width) {
            for x in (0..16).step_by(width) {
                let got = Column::reduced(std::hint::black_box(&columns), x, z, width);
                assert_eq!(got.surface, None);
                assert_eq!(got.spans.len(), 4);
                let light = (((x + width - 1) as u16) << 12) | (((z + width - 1) as u16) << 4);
                for (actual, original) in got.spans.iter().zip(&columns[0].spans) {
                    assert_eq!(*actual, Span { light, ..*original });
                }
                checked += 1;
            }
        }
    }
    let bytes = COUNT.replace(None).unwrap();
    assert_eq!(checked, 85);
    assert_eq!(bytes.requested, 0, "{bytes:?}");
    assert_eq!(bytes.live, 0);
}

#[test]
fn sloped_floor_and_ceiling_do_not_allocate_an_event_per_leaf() {
    let columns = std::array::from_fn(|i| {
        let mut column = Column::default();
        for (min, max, id) in [
            (-96 + (i % 16) as i16, -80, 3),
            (-79, -78 + (i / 16) as i16, 8),
        ] {
            column.push(Span {
                min,
                max,
                state: BlockStateId(id),
                biome: 9,
                light: 0,
            });
        }
        column
    });
    COUNT.set(Some(Bytes::default()));
    for width in [2, 4, 8, 16] {
        for z in (0..16).step_by(width) {
            for x in (0..16).step_by(width) {
                let got = Column::reduced(std::hint::black_box(&columns), x, z, width);
                assert_eq!(got.spans.len(), 2);
                assert_eq!(got.spans[0], columns[z * 16 + x].spans[0]);
                assert_eq!(got.spans[1], columns[(z + width - 1) * 16 + x].spans[1]);
            }
        }
    }
    let bytes = COUNT.replace(None).unwrap();
    assert_eq!(bytes.requested, 0, "{bytes:?}");
    assert_eq!(bytes.live, 0);
}

#[test]
fn dense_read_batches_keep_only_the_encoded_span_count() {
    const N: i32 = 8;
    fn read(cache: &DiskCache, depth: i16, share: bool) -> (Bytes, isize) {
        let mut values = Vec::with_capacity(N as usize);
        COUNT.set(Some(Bytes::default()));
        let mut batch = ReadBatch::default();
        for x in 0..N {
            let columns = if share {
                batch.get(cache, x, i32::from(depth))
            } else {
                cache.get(x, i32::from(depth))
            };
            values.push(columns.unwrap());
        }
        drop(batch);
        let retained = COUNT.get().unwrap().live;
        for columns in &values {
            assert!(columns.iter().all(|c| c.spans.len() == depth as usize));
        }
        values.clear();
        let measured = COUNT.take().unwrap();
        assert_eq!(measured.live, 0);
        (measured, retained)
    }
    let dir = std::env::temp_dir().join(format!(
        "horizon-dense-read-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let cache = DiskCache::new(dir.clone(), 31);
    for depth in [33i16, 34] {
        let columns = std::array::from_fn(|_| {
            let mut c = Column::default();
            for y in 0..depth {
                c.push(Span {
                    min: y * 2,
                    max: y * 2 + 1,
                    state: BlockStateId(3),
                    biome: 7,
                    light: 240,
                });
            }
            c
        });
        for x in 0..N {
            cache.put(x, i32::from(depth), &columns);
        }
    }
    let (single, base) = read(&cache, 33, false);
    let (_, more) = read(&cache, 34, false);
    let (shared, one) = read(&cache, 33, true);
    drop(cache);
    std::fs::remove_dir_all(dir).unwrap();
    eprintln!("single {single:?} shared {shared:?} retained {base} {more} {one}");
    assert!(base > 0 && one > 0);
    // One more span per column costs exactly its payload across the eight chunks.
    assert_eq!(more - base, N as isize * 256 * size_of::<Span>() as isize);
    assert_eq!(base, N as isize * one);
    assert!(shared.peak < single.peak && shared.requested < single.requested);
}
