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
    metadata: Vec<u8>,
    position: usize,
    entries: VecDeque<Entry>,
    bytes: usize,
    recent: VecDeque<u64>,
}

impl GridSections {
    pub(super) fn read_at(
        &mut self,
        record: &ChunkRecord,
        x: i32,
        z: i32,
    ) -> std::io::Result<Observed> {
        let limits = Limits::default();
        self.scratch.clear();
        let loaded =
            record
                .compression
                .decode_into(&record.compressed, limits.max_bytes, &mut self.scratch);
        if loaded.is_ok()
            && let Some(columns) = self.probe(x, z)
        {
            return Ok(Observed::Cached(columns));
        }
        // Preserve the streaming rule. A complete root can precede a damaged tail.
        let result =
            horizon_world::nbt::read_named_with_field(&self.scratch, limits, Some("sections"))
                .map(|(tag, _, field)| (tag, field))
                .map_err(|e| {
                    loaded.err().unwrap_or_else(|| {
                        std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string())
                    })
                });
        // A single large or corrupt record must not pin its buffer for the grid.
        if self.scratch.capacity() > KEY_BYTES {
            self.scratch = Vec::new();
            return result.map(|(root, _)| Observed::Parsed(root, None));
        }
        let (root, mut span) = result?;
        // Older records may be rewritten using information outside sections.
        if number(root.tag.get("DataVersion")) != Some(i64::from(DATA_VERSION)) {
            span = None;
        }
        Ok(Observed::Parsed(root, span))
    }

    pub(super) fn decode(
        &mut self,
        span: Range<usize>,
        fresh: impl FnOnce() -> Option<LodSurfaces>,
    ) -> Option<LodSurfaces> {
        self.position = span.start;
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

pub(super) enum Observed {
    Cached(LodSurfaces),
    Parsed(NamedTag, Option<Range<usize>>),
}

impl GridSections {
    fn probe(&mut self, x: i32, z: i32) -> Option<LodSurfaces> {
        const LABEL: &[u8] = b"\x09\x00\x08sections";
        const EMPTY: &[u8] = b"\x09\x00\x08sections\x00\x00\x00\x00\x00";
        const EXTRA: usize = 4096;
        if self.entries.is_empty() || self.scratch.capacity() > KEY_BYTES {
            return None;
        }
        let bytes = &self.scratch;
        let at = self.position;
        // A candidate can start inside a string or byte array. Only the parser
        // below can tell us if this was the last root field of this name.
        let start = if bytes.get(at..).is_some_and(|q| q.starts_with(LABEL)) {
            at
        } else {
            if self
                .entries
                .iter()
                .all(|e| e.sections.len() + EXTRA < bytes.len())
            {
                return None;
            }
            bytes
                .iter()
                .take(EXTRA)
                .enumerate()
                .find_map(|(i, b)| (*b == 9 && bytes[i..].starts_with(LABEL)).then_some(i))?
        };
        let size = bytes.len() - start;
        let possible = |n: usize| n <= size && n >= EMPTY.len() && bytes.len() - n <= EXTRA;
        let cached = |n: usize| {
            let raw = &bytes[start..start + n];
            let hint = xxhash_rust::xxh3::xxh3_64(raw);
            if !self.recent.contains(&hint) {
                return None;
            }
            self.entries
                .iter()
                .find(|e| e.hint == hint && e.sections.as_ref() == raw)
        };
        // Bound work on long shared prefixes. Guess one length using two
        // short comparisons, then require a full byte match and a live owner.
        let guess = self.entries.iter().find_map(|e| {
            let n = e.sections.len();
            if !possible(n) {
                return None;
            }
            let head = n.min(64);
            (e.sections[..head] == bytes[start..start + head]
                && e.sections[n - 8..] == bytes[start + n - 8..start + n])
                .then_some(n)
        })?;
        let found = cached(guess)?;
        let result = found.columns.upgrade()?;
        let n = found.sections.len();
        // This exact field was valid at the same depth with the same limits.
        // Each node uses at least one byte. Reserve even the name and length
        // bytes as nodes and fall back on any budget or structural ambiguity.
        let mut limits = Limits::default();
        if bytes.len() > limits.max_bytes {
            return None;
        }
        limits.max_nodes = limits.max_nodes.checked_sub(n)?;
        self.metadata.clear();
        self.metadata.extend_from_slice(&bytes[..start]);
        self.metadata.extend_from_slice(EMPTY);
        self.metadata.extend_from_slice(&bytes[start + n..]);
        let (root, _, marker) =
            horizon_world::nbt::read_named_with_field(&self.metadata, limits, Some("sections"))
                .ok()?;
        if marker? != (start..start + EMPTY.len()) || !super::valid_lod_header(&root, x, z) {
            return None;
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::{compression::Compression, nbt::Tag};

    fn fresh() -> Option<LodSurfaces> {
        Some(Arc::new(std::array::from_fn(|_| Default::default())))
    }

    fn repeated(x: i32, z: i32) -> ChunkRecord {
        let section = Tag::compound([("BlockLight", Tag::ByteArray(vec![63; 2048]))]);
        let root = NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(DATA_VERSION)),
                ("xPos", Tag::Int(x)),
                ("zPos", Tag::Int(z)),
                ("LastUpdate", Tag::Long(i64::from(x))),
                ("sections", Tag::List(vec![section])),
                (
                    "zExtra",
                    Tag::ByteArray(vec![42; x.unsigned_abs() as usize % 61]),
                ),
            ]),
        };
        ChunkRecord::from_nbt(&root, Compression::None, 0, Limits::default()).unwrap()
    }

    fn loaded() -> (GridSections, LodSurfaces) {
        let mut grid = GridSections::default();
        let mut last = None;
        for x in [-7, 1] {
            let Observed::Parsed(_, Some(span)) = grid.read_at(&repeated(x, 3), x, 3).unwrap()
            else {
                panic!("cold key")
            };
            last = grid.decode(span, fresh);
        }
        (grid, last.unwrap())
    }

    #[test]
    fn a_field_hit_requires_fresh_metadata_and_a_live_owner() {
        let (mut grid, owner) = loaded();
        let rec = repeated(-65, 8);
        let Observed::Cached(hit) = grid.read_at(&rec, -65, 8).unwrap() else {
            panic!("missed a repeated list")
        };
        assert!(Arc::ptr_eq(&owner, &hit));
        drop(hit);
        for (x, z) in [(-65, 9), (-64, 8)] {
            assert!(matches!(
                grid.read_at(&rec, x, z).unwrap(),
                Observed::Parsed(_, Some(_))
            ));
        }
        let mut changed = rec.clone();
        let tag = changed
            .compressed
            .windows(10)
            .position(|s| s == b"BlockLight")
            .unwrap();
        changed.compressed[tag + 128] ^= 1;
        let Observed::Parsed(_, Some(range)) = grid.read_at(&changed, -65, 8).unwrap() else {
            panic!("changed light")
        };
        assert!(!Arc::ptr_eq(&grid.decode(range, fresh).unwrap(), &owner));
        let mut damaged = rec.clone();
        damaged.compressed.pop();
        assert!(grid.read_at(&damaged, -65, 8).is_err());
        assert!(matches!(
            grid.read_at(&rec, -65, 8).unwrap(),
            Observed::Cached(_)
        ));
        drop(owner);
        assert!(matches!(
            grid.read_at(&rec, -65, 8).unwrap(),
            Observed::Parsed(_, Some(_))
        ));
    }

    #[test]
    fn the_last_root_field_must_authorize_a_shortcut() {
        let (mut grid, _owner) = loaded();
        let rec = repeated(5, 7);
        let mut raw = Vec::new();
        let (_, span) = rec
            .nbt_into(Limits::default(), &mut raw, Some("sections"))
            .unwrap();
        let span = span.unwrap();
        let list = &raw[span.clone()];
        let mut nested = b"\x0a\0\x04nest".to_vec();
        nested.extend_from_slice(list);
        nested.push(0);
        let mut array = b"\x07\0\x03raw".to_vec();
        array.extend_from_slice(&(list.len() as i32).to_be_bytes());
        array.extend_from_slice(list);
        let mut duplicate = list.to_vec();
        duplicate.extend_from_slice(b"\x09\0\x08sections\0\0\0\0\0");
        let mut other_version = list.to_vec();
        other_version.extend_from_slice(b"\x03\0\x0bDataVersion");
        other_version.extend_from_slice(&(DATA_VERSION - 1).to_be_bytes());
        let mut proto = list.to_vec();
        proto.extend_from_slice(b"\x08\0\x06Status\0\x07carvers");
        for body in [nested, array, duplicate, other_version, proto] {
            let mut altered = rec.clone();
            altered.compressed.splice(span.clone(), body);
            let full = altered.nbt(Limits::default()).unwrap();
            let Observed::Parsed(actual, _) = grid.read_at(&altered, 5, 7).unwrap() else {
                panic!("invalid shortcut")
            };
            assert_eq!(actual, full);
        }
        assert!(matches!(
            grid.read_at(&rec, 5, 7).unwrap(),
            Observed::Cached(_)
        ));
    }

    #[test]
    fn large_metadata_does_not_disable_the_following_record() {
        let (mut grid, _owner) = loaded();
        let rec = repeated(5, 7);
        let mut large = rec.clone();
        let mut extra = b"\x07\0\x03raw\0\0\x10\0".to_vec();
        extra.resize(extra.len() + 4096, 1);
        large.compressed.splice(3..3, extra);
        let Observed::Parsed(_, Some(span)) = grid.read_at(&large, 5, 7).unwrap() else {
            panic!("large metadata")
        };
        grid.decode(span, || panic!("lost the live owner")).unwrap();
        assert!(matches!(
            grid.read_at(&rec, 5, 7).unwrap(),
            Observed::Cached(_)
        ));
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
            let Observed::Parsed(got, range) = grid.read_at(&record, 0, 0).unwrap() else {
                panic!("no usable key")
            };
            assert_eq!(got, root);
            assert_eq!(range.is_some(), version == DATA_VERSION && size == 1);
            assert!(grid.scratch.capacity() <= KEY_BYTES);
        }
    }
}
