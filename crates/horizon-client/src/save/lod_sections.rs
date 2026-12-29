//! Exact reuse within one wide saved grid. All entries see the same
//! registry, set of materials, biomes, layout and sky rules.
use super::{ChunkRecord, DATA_VERSION, Limits, LodSurfaces, NamedTag, number};
use std::{
    collections::VecDeque,
    ops::Range,
    sync::{Arc, Weak},
};

const KEY_BYTES: usize = 512 * 1024;
const MAX_KEYS: usize = 64;

struct Entry {
    hint: u64,
    sections: Box<[u8]>,
    // The cache owns the columns. A weak key can still hold their backing
    // allocation after eviction, until this lookup pass ends.
    columns: Weak<[crate::lod::Column; 256]>,
}

#[derive(Default)]
pub(super) struct GridSections {
    scratch: Vec<u8>,
    entries: VecDeque<Entry>,
    bytes: usize,
    recent: VecDeque<u64>,
}

impl GridSections {
    pub(super) fn read(
        &mut self,
        record: &ChunkRecord,
    ) -> std::io::Result<(NamedTag, Option<Range<usize>>)> {
        let result = record.nbt_into(Limits::default(), &mut self.scratch, Some("sections"));
        // A single large or corrupt record must not pin its buffer for the grid.
        if self.scratch.capacity() > KEY_BYTES {
            self.scratch = Vec::new();
            return result.map(|(root, _)| (root, None));
        }
        let (root, mut span) = result?;
        // Older records may be rewritten using information outside sections.
        if number(root.tag.get("DataVersion")) != Some(i64::from(DATA_VERSION)) {
            span = None;
        }
        Ok((root, span))
    }

    pub(super) fn decode(
        &mut self,
        span: Range<usize>,
        fresh: impl FnOnce() -> Option<LodSurfaces>,
    ) -> Option<LodSurfaces> {
        let raw = &self.scratch[span];
        if raw.len() > KEY_BYTES / 2 {
            return fresh();
        }
        // A recurring hash admits a key. Only the complete byte comparison
        // below can establish that the decoded columns are identical.
        let hint = xxhash_rust::xxh3::xxh3_64(raw);
        let seen = self.recent.contains(&hint);
        if !seen {
            if self.recent.len() == MAX_KEYS {
                self.recent.pop_front();
            }
            self.recent.push_back(hint);
        }
        // A key can outlast its hint after a run of unrelated misses.
        // A late hit still advances the admission history like any miss.
        let entry = self.entries.iter().position(|e| e.hint == hint);
        let hit = entry.and_then(|i| {
            let old = &self.entries[i];
            if old.sections.as_ref() == raw {
                old.columns.upgrade()
            } else {
                None
            }
        });
        if !seen {
            if self.scratch.capacity() > 8192 {
                self.scratch = Vec::new();
            }
            return hit.or_else(fresh);
        }
        if hit.is_some() {
            return hit;
        }
        if let Some(i) = entry {
            self.bytes -= self.entries.remove(i).unwrap().sections.len();
        }
        let answer = fresh()?;
        while self.bytes + raw.len() > KEY_BYTES || self.entries.len() == MAX_KEYS {
            self.bytes -= self.entries.pop_front().unwrap().sections.len();
        }
        self.entries.push_back(Entry {
            hint,
            sections: raw.into(),
            columns: Arc::downgrade(&answer),
        });
        self.bytes += raw.len();
        Some(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::{compression::Compression, nbt::Tag};

    fn fresh() -> Option<LodSurfaces> {
        Some(Arc::new(std::array::from_fn(|_| Default::default())))
    }

    #[test]
    fn a_late_hit_keeps_the_admission_order() {
        let mut grid = GridSections::default();
        grid.scratch.resize(128, 0);
        let mut owners = Vec::new();
        for id in 0..MAX_KEYS as u8 {
            grid.scratch[0] = id;
            grid.decode(0..128, fresh).unwrap();
            owners.push(grid.decode(0..128, fresh).unwrap());
        }
        for id in MAX_KEYS as u8..(2 * MAX_KEYS) as u8 {
            grid.scratch[0] = id;
            grid.decode(0..128, fresh).unwrap();
        }
        // Reading 0 again pushes the oldest hint out. The next visit
        // to that key is a first sighting and must not evict owner 0.
        for id in [0, MAX_KEYS as u8, 0] {
            grid.scratch[0] = id;
            let answer = grid.decode(0..128, fresh).unwrap();
            if id == 0 {
                assert!(Arc::ptr_eq(&answer, &owners[0]), "lost the oldest owner");
            }
        }
    }

    #[test]
    fn a_late_hit_still_releases_a_large_input() {
        let mut grid = GridSections {
            scratch: vec![0; 8193],
            ..Default::default()
        };
        grid.decode(0..8193, fresh).unwrap();
        grid.scratch = vec![0; 8193];
        let owner = grid.decode(0..8193, fresh).unwrap();
        for id in 1..=MAX_KEYS as u8 {
            grid.scratch = vec![id; 128];
            grid.decode(0..128, fresh).unwrap();
        }
        grid.scratch = vec![0; 8193];
        let hit = grid.decode(0..8193, fresh).unwrap();
        assert!(Arc::ptr_eq(&owner, &hit));
        assert_eq!(grid.scratch.capacity(), 0, "retained large input");
    }

    #[test]
    fn an_admitted_section_survives_unrelated_first_visits() {
        let mut grid = GridSections::default();
        grid.scratch.resize(128, 0);
        let once = grid.decode(0..128, fresh).unwrap();
        let owner = grid.decode(0..128, fresh).unwrap();
        assert!(!Arc::ptr_eq(&once, &owner));
        for index in 1..=MAX_KEYS {
            grid.scratch[127] = index as u8;
            let _ = grid.decode(0..128, fresh).unwrap();
        }
        assert_eq!(grid.entries.len(), 1);
        grid.scratch[127] = 0;
        let hit = grid
            .decode(0..128, || panic!("decoded a live section twice"))
            .unwrap();
        assert!(Arc::ptr_eq(&owner, &hit));
        drop((owner, hit));
        let mut decoded = false;
        let next = grid
            .decode(0..128, || {
                decoded = true;
                fresh()
            })
            .unwrap();
        assert!(decoded);
        let hit = grid
            .decode(0..128, || panic!("missed the new owner"))
            .unwrap();
        assert!(Arc::ptr_eq(&next, &hit));
    }

    #[test]
    fn a_hash_match_never_substitutes_for_equal_bytes_and_a_live_owner() {
        let mut grid = GridSections::default();
        grid.scratch.resize(128, 0);
        let first = grid.decode(0..128, fresh).unwrap();
        assert!(grid.entries.is_empty());
        assert!(grid.decode(0..128, || None).is_none());
        assert!(grid.entries.is_empty());
        let cached = grid.decode(0..128, fresh).unwrap();
        assert!(!Arc::ptr_eq(&first, &cached));
        let hit = grid.decode(0..128, || panic!("missed reuse")).unwrap();
        assert!(Arc::ptr_eq(&cached, &hit));
        drop((cached, hit));
        let owner = grid.decode(0..128, fresh).unwrap();
        assert_eq!(Arc::strong_count(&owner), 1);
        grid.scratch[10] = 1;
        // Force a hash collision against live bytes and a failing decoder.
        let mark = xxhash_rust::xxh3::xxh3_64(&grid.scratch);
        grid.entries[0].hint = mark;
        grid.recent[0] = mark;
        assert!(grid.decode(0..128, || None).is_none());
        assert_eq!(grid.bytes, 0);
        let changed = grid.decode(0..128, fresh).unwrap();
        assert!(!Arc::ptr_eq(&owner, &changed));
        let hit = grid.decode(0..128, || panic!("never recovered")).unwrap();
        assert!(Arc::ptr_eq(&changed, &hit));
    }

    #[test]
    fn a_grid_bounds_both_keys_and_scratch_and_excludes_old_records() {
        let mut grid = GridSections::default();
        for len in [128, 8192, 8193, KEY_BYTES / 2, KEY_BYTES / 2 + 1] {
            for k in 0..MAX_KEYS as u8 + 2 {
                for attempt in 0..2 {
                    grid.scratch = vec![k; len];
                    grid.decode(0..len, fresh).unwrap();
                    if attempt == 0 && len <= KEY_BYTES / 2 {
                        assert_eq!(grid.scratch.capacity() == 0, len > 8192);
                    }
                    assert!(grid.recent.len() <= MAX_KEYS);
                    assert!(grid.entries.len() <= MAX_KEYS && grid.bytes <= KEY_BYTES);
                    assert_eq!(
                        grid.bytes,
                        grid.entries.iter().map(|e| e.sections.len()).sum::<usize>()
                    );
                }
            }
            assert_eq!(
                grid.entries.len(),
                (KEY_BYTES / len.min(KEY_BYTES / 2)).min(MAX_KEYS)
            );
            assert!(
                grid.entries
                    .iter()
                    .all(|e| e.sections.len() <= KEY_BYTES / 2)
            );
        }
        for (version, size) in [
            (DATA_VERSION, KEY_BYTES),
            (DATA_VERSION - 1, 1),
            (DATA_VERSION, 1),
        ] {
            let root = NamedTag {
                name: "".into(),
                tag: Tag::compound([
                    ("DataVersion", Tag::Int(version)),
                    ("sections", Tag::List(vec![])),
                    ("other", Tag::ByteArray(vec![0; size])),
                ]),
            };
            let record =
                ChunkRecord::from_nbt(&root, Compression::None, 0, Limits::default()).unwrap();
            let (got, range) = grid.read(&record).unwrap();
            assert_eq!(got, root);
            assert_eq!(range.is_some(), version == DATA_VERSION && size == 1);
            assert!(grid.scratch.capacity() <= KEY_BYTES);
        }
    }
}
