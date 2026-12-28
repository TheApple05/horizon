//! Count requests to the game's allocator on the writing thread only.
//! Each run writes and reopens the same 64 distinct chunks. The budget is
//! specific to this fixture and counts requested bytes, not process RSS.
use horizon_client_render::lod::{
    Column, Surface,
    cache::{DiskCache, WriteBatch},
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
    let single = write(&dir.join("one"), &data, false);
    let batch = write(&dir.join("all"), &data, true);
    let file = |name: &str| std::fs::read(dir.join(name).join("r.-1.0.hlod")).unwrap();
    assert_eq!(file("one"), file("all"));
    std::fs::remove_dir_all(dir).unwrap();
    eprintln!("one at a time {single:?}, batch {batch:?}");
    assert!(single.requested > 0 && batch.requested > 0);
    assert!(batch.requested <= single.requested / 4);
    assert!(batch.peak > 0 && batch.peak < 1024 * 1024);
    assert_eq!(batch.live, 0);
}
