//! One cache region has exactly 32 by 32 possible addresses. Its signed
//! region coordinates are already checked by the caller. No addresses
//! from another region may be looked up in this table.
use super::MAX_RECORD;
use crate::fast_hash::FxHashMap;
use std::num::NonZeroU32;

const SLOTS: usize = 32 * 32;
// Track distinct slots until region eviction. Keep invalidated slots as None
// so hash-table tombstones cannot force growth below the promotion threshold.
// At 225 distinct cells the old coordinate map needs more memory than
// all 1,024 slots. Switch before paying for another rehash and later copy.
const SPARSE_LIMIT: usize = 224;
const CHECKED: u32 = 1 << 31;
const _: () = assert!(MAX_RECORD < CHECKED);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) offset: u64,
    pub(super) checksum: u32,
    // Nonempty payloads leave zero available as the absent-slot value.
    length: NonZeroU32,
}

impl Entry {
    pub(super) fn new(offset: u64, len: u32, checksum: u32) -> Self {
        debug_assert!((1..=MAX_RECORD).contains(&len));
        Self {
            offset,
            checksum,
            length: NonZeroU32::new(len).expect("nonempty HLOD record"),
        }
    }

    pub(super) fn len(self) -> usize {
        (self.length.get() & !CHECKED) as usize
    }

    pub(super) fn checked(self) -> bool {
        self.length.get() & CHECKED != 0
    }

    pub(super) fn mark_checked(&mut self) {
        self.length |= CHECKED;
    }
}

fn slot((x, z): (i32, i32)) -> u16 {
    ((x & 31) | ((z & 31) << 5)) as u16
}

pub(super) enum Index {
    Sparse(FxHashMap<u16, Option<Entry>>),
    Direct(Box<[Option<Entry>]>),
}

impl Default for Index {
    fn default() -> Self {
        Self::Sparse(FxHashMap::default())
    }
}

impl Index {
    pub(super) fn get(&self, key: (i32, i32)) -> Option<Entry> {
        let id = slot(key);
        match self {
            Self::Sparse(m) => m.get(&id).copied().flatten(),
            Self::Direct(t) => t[id as usize],
        }
    }
    pub(super) fn get_mut(&mut self, key: (i32, i32)) -> Option<&mut Entry> {
        let id = slot(key);
        match self {
            Self::Sparse(m) => m.get_mut(&id).and_then(Option::as_mut),
            Self::Direct(t) => t[id as usize].as_mut(),
        }
    }
    pub(super) fn insert(&mut self, key: (i32, i32), value: Entry) {
        let id = slot(key);
        match self {
            Self::Direct(t) => t[id as usize] = Some(value),
            Self::Sparse(m) if m.len() < SPARSE_LIMIT => {
                // Tag only index storage. Counting all of DiskCache::get
                // would include I/O buffers and the returned columns.
                #[cfg(feature = "alloc-census")]
                let _tag = horizon_threads::heap_tag("lod.index.sparse");
                m.insert(id, Some(value));
            }
            Self::Sparse(m) => {
                if let Some(previous) = m.get_mut(&id) {
                    *previous = Some(value);
                    return;
                }
                let mut t = {
                    #[cfg(feature = "alloc-census")]
                    let _tag = horizon_threads::heap_tag("lod.index.direct");
                    vec![None; SLOTS].into_boxed_slice()
                };
                for (&i, &e) in m.iter() {
                    t[i as usize] = e;
                }
                t[id as usize] = Some(value);
                *self = Self::Direct(t);
            }
        }
    }
    pub(super) fn remove(&mut self, key: (i32, i32)) {
        let id = slot(key);
        match self {
            Self::Sparse(m) => {
                if let Some(entry) = m.get_mut(&id) {
                    *entry = None;
                }
            }
            Self::Direct(t) => t[id as usize] = None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn every_address_survives_promotions_updates_holes_and_repairs() {
        for (x0, z0) in [(-32, 32), (i32::MIN, i32::MAX - 31), (0, -32)] {
            let key = |i: i32| (x0 + i % 32, z0 + i / 32);
            let mut oracle = BTreeMap::new();
            let mut m = Index::default();
            for i in 0..1024 {
                let k = key((i * 809) % 1024);
                let entry = Entry::new(
                    u64::MAX - 32 - i as u64,
                    if i % 2 == 0 { MAX_RECORD } else { 1 },
                    i as u32,
                );
                m.insert(k, entry);
                oracle.insert(k, entry);
                if i % 7 == 0 {
                    m.get_mut(k).unwrap().mark_checked();
                    oracle.get_mut(&k).unwrap().mark_checked();
                    assert!(m.get(k).unwrap().checked());
                }
                assert_eq!(
                    m.get(k).unwrap().len(),
                    if i % 2 == 0 { MAX_RECORD as usize } else { 1 }
                );
                if matches!(i, 0 | 222..=225 | 1023) {
                    for j in 0..1024 {
                        assert_eq!(m.get(key(j)), oracle.get(&key(j)).copied());
                    }
                }
            }
            for i in (0..1024).step_by(3) {
                m.remove(key(i));
                oracle.remove(&key(i));
            }
            for i in (0..1024).step_by(5) {
                let replacement = Entry::new(27, 77, 0x01234567);
                m.insert(key(i), replacement);
                oracle.insert(key(i), replacement);
            }
            for i in 0..1024 {
                assert_eq!(m.get(key(i)), oracle.get(&key(i)).copied());
            }
        }
    }

    #[test]
    fn sparse_repairs_never_grow_beyond_the_slot_budget() {
        let mut index = Index::default();
        let budget = FxHashMap::<u16, Option<Entry>>::with_capacity_and_hasher(
            SPARSE_LIMIT,
            Default::default(),
        )
        .capacity();
        let key = |i: usize| ((i % 32) as i32, (i / 32) as i32);
        for i in 0..SLOTS {
            if i >= SPARSE_LIMIT {
                index.remove(key(i - SPARSE_LIMIT));
                assert_eq!(index.get(key(i - SPARSE_LIMIT)), None);
                assert!(index.get_mut(key(i - SPARSE_LIMIT)).is_none());
            }
            let record = Entry::new(i as u64, 1, 0);
            index.insert(key(i), record);
            assert_eq!(index.get(key(i)), Some(record));
            if let Index::Sparse(map) = &index {
                assert!(
                    map.capacity() <= budget,
                    "slot {i} len {} capacity {}",
                    map.len(),
                    map.capacity()
                );
            }
        }
    }
}
