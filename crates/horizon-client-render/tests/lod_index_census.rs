//! Exercise the real region allocator in a separate process so other LOD
//! tests cannot change its counters. Install it even on the control run:
//! an accidentally unconditional tag must show up there too.
use horizon_client_render::lod::{Column, cache::DiskCache};
use std::sync::Arc;

#[global_allocator]
static ALLOCATOR: horizon_threads::CensusAllocator = horizon_threads::CensusAllocator;

fn index_bytes() -> (Option<isize>, Option<isize>) {
    let heap = horizon_threads::heap_census::census();
    let bytes = |name| heap.iter().find(|(tag, _)| *tag == name).map(|&(_, n)| n);
    (bytes("lod.index.sparse"), bytes("lod.index.direct"))
}

#[test]
fn index_bytes_follow_promotions_shared_owners_eviction_and_reopen() {
    // A fresh directory, including after a previous run stopped midway.
    let dir = std::env::temp_dir().join(format!(
        "horizon-lod-census-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let cache = Arc::new(DiskCache::new(dir.clone(), 7));
    let columns: [Column; 256] = std::array::from_fn(|_| Column::default());
    assert!(cache.get(0, 0).is_none());
    assert_eq!(index_bytes(), (None, None));
    for i in 0..224 {
        cache.put(i % 32, i / 32, &columns);
    }
    assert_eq!(*cache.get(31, 6).unwrap(), columns);
    let sparse = index_bytes();
    if cfg!(feature = "alloc-census") {
        assert!(matches!(sparse, (Some(n), None) if n > 0), "{sparse:?}");
    } else {
        assert_eq!(sparse, (None, None));
    }
    cache.put(0, 7, &columns);
    // Each direct slot has an offset, a checksum and a nonzero length.
    let direct = if cfg!(feature = "alloc-census") {
        (Some(0), Some(32 * 32 * (8 + 4 + 4)))
    } else {
        (None, None)
    };
    let released = if cfg!(feature = "alloc-census") {
        (Some(0), Some(0))
    } else {
        (None, None)
    };
    assert_eq!(index_bytes(), direct);
    println!("(sparse, direct) requested bytes at 224 and 225 slots: {sparse:?} {direct:?}");
    let reader = cache.clone();
    assert_eq!(*reader.get(0, 7).unwrap(), columns);
    assert_eq!(index_bytes(), direct);
    drop(cache);
    assert_eq!(index_bytes(), direct);
    std::thread::spawn(move || drop(reader)).join().unwrap();
    assert_eq!(index_bytes(), released);

    let reopened = DiskCache::new(dir.clone(), 7);
    assert_eq!(*reopened.get(31, 6).unwrap(), columns);
    assert_eq!(index_bytes(), direct);
    // Evict the first region with other, single-entry regions. A missing
    // file alone need not occupy a cache slot.
    for i in 1..=128 {
        reopened.put(i * 32, 0, &columns);
    }
    let evicted = index_bytes();
    if cfg!(feature = "alloc-census") {
        assert!(
            matches!(evicted, (Some(n), Some(0)) if n > 0),
            "{evicted:?}"
        );
    } else {
        assert_eq!(evicted, (None, None));
    }
    assert_eq!(*reopened.get(0, 7).unwrap(), columns);
    assert_eq!(index_bytes().1, direct.1);
    drop(reopened);
    assert_eq!(index_bytes(), released);
    std::fs::remove_dir_all(dir).unwrap();
}
