//! Exact reuse within one wide saved grid. All entries see the same
//! registry, set of materials, biomes, layout and sky rules.
use super::{ChunkRecord, DATA_VERSION, Limits, LodSurfaces, NamedTag, number};
use crate::lod::{Column, Spans};
use std::{
    collections::VecDeque,
    ops::Range,
    sync::{Arc, OnceLock, Weak},
};

const KEY_BYTES: usize = 512 * 1024;
const MAX_KEYS: usize = 64;

// A full key is the only backing store for every shared range. Retain it
// only while some entry refers to it, even if its original owner expires.
#[derive(Default)]
struct Basis {
    bytes: Box<[u8]>,
    users: usize,
}

#[derive(Default, Clone, Copy)]
struct Shared {
    front: u32,
    back: u32,
}

impl Shared {
    fn len(self) -> usize {
        (self.front + self.back) as usize
    }
}

impl Basis {
    fn ranges(&self, raw: &[u8]) -> Shared {
        // Smaller keys can already fill every slot without exhausting the budget.
        if raw.len() <= KEY_BYTES / MAX_KEYS {
            return Shared::default();
        }
        if self.users == 0 {
            return Shared {
                front: (raw.len() - 8) as u32,
                back: 8,
            };
        }
        let a = &self.bytes;
        let limit = a.len().min(raw.len());
        let mut front = 0;
        let mut back = 0;
        while front + 64 <= limit && a[front..front + 64] == raw[front..front + 64] {
            front += 64;
        }
        while front < limit && a[front] == raw[front] {
            front += 1;
        }
        while front + back + 64 <= limit
            && a[a.len() - back - 64..a.len() - back]
                == raw[raw.len() - back - 64..raw.len() - back]
        {
            back += 64;
        }
        while front + back < limit && a[a.len() - back - 1] == raw[raw.len() - back - 1] {
            back += 1;
        }
        // Keep the two probe windows contiguous, even for one-byte edits.
        if front < 64 {
            front = 0;
            back = back.min(raw.len() - 64);
        }
        if back < 8 {
            back = 0;
            front = front.min(raw.len() - 8);
        }
        if front + back < 128 {
            return Shared::default();
        }
        Shared {
            front: front as u32,
            back: back as u32,
        }
    }

    fn release(&mut self, old: &Entry) -> usize {
        let mut charge = old.sections.len();
        if old.shared.len() != 0 {
            self.users -= 1;
            if self.users == 0 {
                charge += self.bytes.len();
                self.bytes = Box::default();
            }
        }
        charge
    }
}

impl Entry {
    fn len(&self) -> usize {
        self.shared.len() + self.sections.len()
    }

    fn matches(&self, basis: &Basis, raw: &[u8]) -> bool {
        if self.shared.len() == 0 {
            return self.sections.as_ref() == raw;
        }
        let begin = self.shared.front as usize;
        let end = self.shared.back as usize;
        self.len() == raw.len()
            && raw.starts_with(&basis.bytes[..begin])
            && raw.ends_with(&basis.bytes[basis.bytes.len() - end..])
            && raw[begin..raw.len() - end] == *self.sections
    }

    fn plausible(&self, basis: &Basis, raw: &[u8]) -> bool {
        let head = raw.len().min(64);
        let first = if self.shared.front == 0 {
            &self.sections
        } else {
            &basis.bytes
        };
        let last = if self.shared.back == 0 {
            &self.sections
        } else {
            &basis.bytes
        };
        raw[..head] == first[..head] && raw[raw.len() - 8..] == last[last.len() - 8..]
    }
}

struct Entry {
    whole: Whole,
    shared: Shared,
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
    basis: Basis,
    bytes: usize,
    recent: VecDeque<u64>,
}

impl GridSections {
    // A weak pointer keeps an expired allocation from being reused.
    // Only the exact immutable array returned for this record can match.
    pub(super) fn whole(&self, saved: &LodSurfaces) -> Option<Whole> {
        let ptr = Arc::as_ptr(saved);
        self.entries
            .iter()
            .rev()
            .find(|slot| std::ptr::eq(slot.columns.as_ptr(), ptr))
            .map(|slot| slot.whole.clone())
    }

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
            if old.matches(&self.basis, raw) {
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
            self.bytes -= self.basis.release(&self.entries.remove(i).unwrap());
        }
        let answer = fresh()?;
        let mut shared = self.basis.ranges(raw);
        // Compression can admit extra weak references. Clear expired ones
        // first so they cannot hold a column allocation across more admissions.
        if raw.len() > KEY_BYTES / MAX_KEYS {
            self.entries.retain(|old| {
                if old.columns.strong_count() != 0 {
                    return true;
                }
                self.bytes -= self.basis.release(old);
                false
            });
        }
        loop {
            // Losing the last reference can change the next key's basis.
            if self.basis.users == 0 {
                shared = self.basis.ranges(raw);
            }
            let charge = if self.basis.users == 0 {
                raw.len()
            } else {
                raw.len() - shared.len()
            };
            if self.entries.len() < MAX_KEYS && self.bytes + charge <= KEY_BYTES {
                self.bytes += charge;
                break;
            }
            self.bytes -= self.basis.release(&self.entries.pop_front().unwrap());
        }
        if shared.len() != 0 {
            if self.basis.users == 0 {
                self.basis.bytes = raw.into();
            }
            self.basis.users += 1;
        }
        self.entries.push_back(Entry {
            whole: Arc::default(),
            hint,
            shared,
            sections: raw[shared.front as usize..raw.len() - shared.back as usize].into(),
            columns: Arc::downgrade(&answer),
        });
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
            if self.entries.iter().all(|e| e.len() + EXTRA < bytes.len()) {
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
                .find(|e| e.hint == hint && e.matches(&self.basis, raw))
        };
        // Bound work on long shared prefixes. Guess one length using two
        // short comparisons, then require a full byte match and a live owner.
        let guess = self.entries.iter().find_map(|e| {
            let n = e.len();
            (possible(n) && e.plausible(&self.basis, &bytes[start..start + n])).then_some(n)
        })?;
        let found = cached(guess)?;
        let result = found.columns.upgrade()?;
        let n = found.len();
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

// Issued once for a byte-checked owner. Every user still checks
// its own record's revision and expiry. Whole chunks have no leaf surface.
const MAX_SAVED_RUNS: usize = 64;
pub(super) type Whole = Arc<OnceLock<Spans>>;

#[derive(Default)]
pub(super) struct Reductions {
    transient: Vec<(Whole, usize)>,
    next: usize,
}

impl Reductions {
    pub(super) fn get(
        &mut self,
        whole: Option<&Whole>,
        saved: &LodSurfaces,
        earlier: &[Column],
    ) -> Column {
        let Some(id) = whole else {
            return Column::reduced(saved, 0, 0, 16);
        };
        if let Some(s) = id.get() {
            return Column {
                spans: s.clone(),
                surface: None,
            };
        }
        if let Some((_, at)) = self.transient.iter().find(|(x, _)| Arc::ptr_eq(x, id)) {
            return earlier[*at].clone();
        }
        let output = Column::reduced(saved, 0, 0, 16);
        // Keep only short outputs across grids. Longer runs use an
        // index into this grid and never retain their source arrays.
        if output.spans.len() <= MAX_SAVED_RUNS {
            // A concurrent reader can finish the same immutable value first.
            let _ = id.set(output.spans.clone());
        } else {
            let item = (id.clone(), earlier.len());
            if self.transient.len() < MAX_KEYS {
                self.transient.push(item);
            } else {
                self.transient[self.next] = item;
                self.next = (self.next + 1) % MAX_KEYS;
            }
        }
        output
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tall_reductions_survive_turnover_without_retaining_source_arrays() {
        use horizon_world::registry::BlockStateId;
        let source = |tag: u16| -> LodSurfaces {
            let mut values = std::array::from_fn(|_| Column::default());
            for y in 0..257_i16 {
                values[(y as usize) % 256].spans.push(crate::lod::Span {
                    min: y,
                    max: y + 1,
                    state: BlockStateId(1 + (y as u32 % 2)),
                    biome: tag,
                    light: 0x40a0,
                });
            }
            Arc::new(values)
        };
        let mut grid = Reductions::default();
        let mut done = Vec::new();
        for tag in 0..131 {
            let a = source(tag);
            let saved = Arc::downgrade(&a);
            let owner = Whole::default();
            let result = grid.get(Some(&owner), &a, &done);
            assert_eq!(result.spans.len(), 257);
            assert!(result.spans.iter().all(|s| s.biome == tag));
            done.push(result);
            assert_eq!(grid.get(Some(&owner), &a, &done), done[tag as usize]);
            assert!(owner.get().is_none());
            drop(a);
            assert!(saved.upgrade().is_none());
        }
    }

    #[test]
    fn readers_of_one_whole_chunk_agree_on_a_single_light_vote() {
        let mut values = std::array::from_fn(|_| Column::default());
        for (i, light) in [0x1070, 0x4020].into_iter().enumerate() {
            values[i].spans.push(crate::lod::Span {
                min: 4,
                max: 5,
                state: horizon_world::registry::BlockStateId(2),
                biome: 7,
                light,
            });
        }
        let columns = Arc::new(values);
        let owner = Whole::default();
        let gate = std::sync::Barrier::new(8);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let mut grid = Reductions::default();
                    gate.wait();
                    let column = grid.get(Some(&owner), &columns, &[]);
                    assert_eq!(column.spans.len(), 1);
                    assert_eq!(column.spans[0].light, 0x4070);
                    assert_eq!(grid.get(Some(&owner), &columns, &[]), column);
                });
            }
        });
        assert_eq!(
            owner.get().and_then(|runs| runs.first()).map(|s| s.light),
            Some(0x4070)
        );
    }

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

    fn sample_key(grid: &mut GridSections, raw: &[u8]) -> LodSurfaces {
        grid.scratch.clear();
        grid.scratch.extend_from_slice(raw);
        grid.decode(0..raw.len(), fresh).unwrap()
    }

    #[test]
    fn fitting_the_last_key_does_not_drop_the_oldest_live_owner() {
        let mut grid = GridSections::default();
        let mut bytes = vec![12u8; KEY_BYTES / MAX_KEYS + 18];
        let mut owners = Vec::new();
        for lap in 0..8 {
            for index in 0..MAX_KEYS {
                bytes[4033] = index as u8;
                let owner = sample_key(&mut grid, &bytes);
                if lap == 1 {
                    owners.push(owner);
                } else if lap >= 2 {
                    assert!(Arc::ptr_eq(&owner, &owners[index]));
                }
            }
        }
        assert_eq!(grid.basis.users, MAX_KEYS);
        assert_eq!(grid.bytes, bytes.len() + MAX_KEYS - 1);
        // Keep the first owner live while its neighbors expire.
        owners.truncate(1);
        bytes[4033] = 177;
        sample_key(&mut grid, &bytes);
        let last = sample_key(&mut grid, &bytes);
        assert_eq!(grid.entries.len(), 2);
        assert_eq!(grid.bytes, bytes.len() + 1);
        assert!(Arc::ptr_eq(&last, &sample_key(&mut grid, &bytes)));
        bytes[4033] = 0;
        assert!(Arc::ptr_eq(&owners[0], &sample_key(&mut grid, &bytes)));
    }

    #[test]
    fn shared_bytes_survive_owner_loss_and_never_authorize_a_collision() {
        let mut grid = GridSections::default();
        let mut bytes = vec![3; 18_486];
        sample_key(&mut grid, &bytes);
        let base = sample_key(&mut grid, &bytes);
        bytes[101] = 8;
        sample_key(&mut grid, &bytes);
        let live = sample_key(&mut grid, &bytes);
        let middle = bytes.clone();
        assert_eq!(grid.basis.users, 2);
        drop(base);
        bytes[11] = 0;
        sample_key(&mut grid, &bytes);
        let edge = sample_key(&mut grid, &bytes);
        assert_eq!(grid.basis.users, 2);
        assert!(Arc::ptr_eq(&live, &sample_key(&mut grid, &middle)));
        assert!(Arc::ptr_eq(&edge, &sample_key(&mut grid, &bytes)));

        // Force the next lookup past both hash filters on a changed suffix.
        bytes[18_481] ^= 1;
        let mark = xxhash_rust::xxh3::xxh3_64(&bytes);
        grid.entries[1].hint = mark;
        grid.recent.push_back(mark);
        grid.scratch = bytes;
        assert!(grid.decode(0..grid.scratch.len(), || None).is_none());
        assert_eq!(grid.basis.users, 1);
        drop(live);
        grid.scratch = middle;
        assert!(grid.decode(0..grid.scratch.len(), || None).is_none());
        assert!(grid.entries.is_empty() && grid.basis.bytes.is_empty());
        assert_eq!((grid.basis.users, grid.bytes), (0, 0));
    }

    #[test]
    fn changing_either_probe_window_never_hides_a_light_edit() {
        let mut grid = GridSections::default();
        let mut owners = Vec::new();
        let mut fixtures = Vec::new();
        for (i, offset) in [0, 1, 31, 63, 64, 4097, 16_375, 16_383]
            .into_iter()
            .enumerate()
        {
            let mut light = vec![71; 16_384 + i];
            light[offset] = i as u8;
            let mut root = repeated(i as i32, -19).nbt(Limits::default()).unwrap();
            let Tag::Compound(values) = &mut root.tag else {
                panic!()
            };
            let section = Tag::compound([("BlockLight", Tag::ByteArray(light))]);
            values.insert("sections".into(), Tag::List(vec![section]));
            let rec =
                ChunkRecord::from_nbt(&root, Compression::None, 0, Limits::default()).unwrap();
            for lap in 0..2 {
                let Observed::Parsed(_, Some(r)) = grid.read_at(&rec, i as i32, -19).unwrap()
                else {
                    panic!("unexpected reuse")
                };
                let owner = grid.decode(r, fresh).unwrap();
                if lap == 1 {
                    owners.push(owner)
                }
            }
            fixtures.push(rec);
        }
        for (i, rec) in fixtures.iter().enumerate() {
            let Observed::Cached(hit) = grid.read_at(rec, i as i32, -19).unwrap() else {
                panic!("miss {i}")
            };
            assert!(Arc::ptr_eq(&owners[i], &hit));
        }
    }

    #[test]
    fn shared_ranges_cover_exactly_one_key_for_each_length_and_edit_position() {
        let mut grid = GridSections::default();
        let base = vec![21; 17_001];
        sample_key(&mut grid, &base);
        let _live = sample_key(&mut grid, &base);
        for len in [8193, 16_999, 17_001, 32_772] {
            for index in [0, 1, 63, 64, len / 2, len - 9, len - 8, len - 1] {
                let mut bytes = vec![21; len];
                bytes[index] = 36;
                sample_key(&mut grid, &bytes);
                let _keep = sample_key(&mut grid, &bytes);
                let entry = grid.entries.back().unwrap();
                assert_eq!(entry.len(), len);
                assert!(entry.plausible(&grid.basis, &bytes));
                assert!(entry.matches(&grid.basis, &bytes));
                assert!(!entry.matches(&grid.basis, &bytes[..len - 1]));
                for changed in [0, index, len - 1] {
                    bytes[changed] ^= 1;
                    assert!(!entry.matches(&grid.basis, &bytes));
                    bytes[changed] ^= 1;
                }
            }
        }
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
    fn an_unrelated_dead_key_must_not_displace_a_live_key_on_pressure() {
        let mut grid = GridSections::default();
        let mut bytes = vec![0; KEY_BYTES / 2];
        sample_key(&mut grid, &bytes);
        let owner = sample_key(&mut grid, &bytes);
        for id in 1..=5 {
            bytes.fill(id);
            sample_key(&mut grid, &bytes);
            sample_key(&mut grid, &bytes);
            assert_eq!(grid.entries.len(), 2);
            assert_eq!(grid.bytes, KEY_BYTES);
        }
        bytes.fill(0);
        assert!(Arc::ptr_eq(&owner, &sample_key(&mut grid, &bytes)));
    }

    #[test]
    fn a_grid_bounds_both_keys_and_scratch_and_excludes_old_records() {
        let mut grid = GridSections::default();
        // A full queue requires live owners. Test expired entries separately.
        let mut owners = Vec::new();
        for len in [128, 8192, 8193, KEY_BYTES / 2, KEY_BYTES / 2 + 1] {
            for k in 0..MAX_KEYS as u8 + 2 {
                for attempt in 0..2 {
                    grid.scratch = vec![k; len];
                    owners.push(grid.decode(0..len, fresh).unwrap());
                    if attempt == 0 && len <= KEY_BYTES / 2 {
                        assert_eq!(grid.scratch.capacity() == 0, len > 8192);
                    }
                    assert!(grid.recent.len() <= MAX_KEYS);
                    assert!(grid.entries.len() <= MAX_KEYS && grid.bytes <= KEY_BYTES);
                    assert_eq!(
                        grid.bytes,
                        grid.basis.bytes.len()
                            + grid.entries.iter().map(|e| e.sections.len()).sum::<usize>()
                    );
                }
            }
            assert_eq!(
                grid.entries.len(),
                (KEY_BYTES / len.min(KEY_BYTES / 2)).min(MAX_KEYS)
            );
            assert!(grid.entries.iter().all(|e| e.len() <= KEY_BYTES / 2));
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
