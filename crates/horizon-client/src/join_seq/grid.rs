//! A cell grid over the grid points of one entity list, for box queries that should not walk the whole list.
//!
//! It is exact by construction. Every way to a `&mut` entity goes through the list, and the list notes what it
//! lent: an unknown write marks the whole grid for a rebuild, a lent single entity (`index_mut`, `get_mut`,
//! `update`, a push) is noted by its join number and filed again from where it stands now, and a removed entity
//! is taken out of its cell at once. A query takes the candidates of the cells its box touches, grown by the
//! caller's reach, and the caller checks each against the entity as it stands, so the grid can only ever add
//! candidates, never hide one. Built at the first query; a list nobody queries pays one `Option` test per write.
//!
//! Each filed join keeps the index it was last found at. A list changes mostly at its ends, so the entity is
//! at that index or a few places before it: [`locate_near`] looks there first, and the list's own search
//! (`JoinList::locate`) answers whenever it does not find it. Spheres can use these slots directly
//! while the grid can prove that only a prefix has left since it was built.
#[path = "slabs.rs"]
mod slabs;
use super::{JoinSeq, Joined};
use horizon_core::fast_hash::{FxHashMap, FxHashSet};

/// Edge of a cell, in blocks.
const CELL: f64 = 4.0;
/// A list at least this long asks the grid where an entity was last found before it searches for it
/// (`JoinList::locate`): a shorter one is searched as fast as the grid answers.
pub(super) const HINTED_LEN: usize = 1024;
/// A query box that touches more cells than this is answered by the caller's walk.
const MAX_QUERY_CELLS: i64 = 32768;

fn cell_of(p: [f64; 3]) -> [i32; 3] {
    p.map(|v| (v / CELL).floor() as i32)
}

/// The index of the entity `join` in `items`, looked for at `hint` and then before it in doubling steps (a list in
/// join order whose earlier entities were removed has it there). None when it is not found that way, which says
/// nothing about the list: the caller then asks the list's own search.
pub(super) fn locate_near<T: Joined>(items: &[T], join: JoinSeq, hint: usize) -> Option<usize> {
    let at = hint.min(items.len().checked_sub(1)?);
    let here = items[at].join_seq();
    if here == join {
        return Some(at);
    }
    if here < join {
        return None;
    }
    // items[at] is past it: step back 1, 2, 4, ... until an entity at or before it, then search between.
    let mut step = 1;
    let mut hi = at;
    loop {
        let lo = hi.saturating_sub(step);
        let seq = items[lo].join_seq();
        if seq == join {
            return Some(lo);
        }
        if seq < join {
            return items[lo..hi]
                .binary_search_by_key(&join, Joined::join_seq)
                .ok()
                .map(|i| lo + i);
        }
        if lo == 0 {
            return None;
        }
        hi = lo;
        step *= 2;
    }
}

/// A dense, sorted list's join numbers bound the rightmost possible
/// slot. Even a small gap needs the ordinary checked probe. Larger gaps
/// leave the lookup to the original binary search.
pub(super) fn locate_dense<T: Joined>(items: &[T], join: JoinSeq) -> Option<usize> {
    if items.len() < HINTED_LEN {
        return None;
    }
    let first = items[0].join_seq().get();
    let last = items.last()?.join_seq().get();
    let span = last.checked_sub(first)?;
    let holes = span.checked_sub((items.len() - 1) as u64)?;
    if holes > 255 {
        return None;
    }
    // Concurrent joins and other lists can leave gaps anywhere in this
    // range. The difference is only an upper bound on the row number.
    let offset = usize::try_from(join.get().checked_sub(first)?).ok()?;
    if offset as u64 > span {
        return None;
    }
    locate_near(items, join, offset)
}

#[derive(Clone, Copy)]
pub(super) enum Region {
    Box([f64; 3], [f64; 3]),
    Sphere([f64; 3]),
}

impl Region {
    /// The distance to the closest point of the closed cell is a lower
    /// bound on the distance to every member. Saturating coordinates at
    /// either end of i32 can also file points beyond the nominal edge.
    fn excludes(self, cell: [i32; 3], reach: f64) -> bool {
        let Self::Sphere(center) = self else {
            return false;
        };
        let mut distance = 0.0;
        for (k, c) in cell.into_iter().enumerate() {
            if c == i32::MIN || c == i32::MAX {
                return false;
            }
            let edge = f64::from(c) * CELL;
            let d = center[k].clamp(edge, edge + CELL) - center[k];
            distance += d * d;
        }
        distance > reach * reach
    }
}

#[derive(Debug)]
struct PointHint {
    join: JoinSeq,
    // The list index plus the number removed from the front since the
    // last build. A middle removal can make the hint stale at any time.
    slot: usize,
    // The last position supplied by grid_point. sync refreshes this even
    // when a move stayed in the same cell.
    point: [f64; 3],
}

/// A busy blast returns many verified rows in cell order. Bucket them
/// by list index and walk only nonempty words in ascending order. The
/// comparison sort remains faster on short or very sparse queries.
#[derive(Debug, Default)]
struct RowOrder {
    bits: Vec<u64>,
    occupied: Vec<u64>,
}
impl RowOrder {
    fn sort(&mut self, found: &mut [usize], len: usize) {
        if found.len() < 256 || len > 1 << 20 || len / 2048 > found.len() {
            return found.sort_unstable();
        }
        let n = len.div_ceil(64);
        let k = n.div_ceil(64);
        if self.bits.len() < n {
            self.bits.resize(n, 0);
            self.occupied.resize(k, 0);
        }
        for &i in found.iter() {
            let w = i >> 6;
            let flag = 1 << (i & 63);
            if self.bits[w] & flag != 0 {
                // Preserve duplicates even if a malformed join list
                // violates the one-row-per-join guarantee.
                self.bits[..n].fill(0);
                self.occupied[..k].fill(0);
                return found.sort_unstable();
            }
            self.bits[w] |= flag;
            self.occupied[w >> 6] |= 1 << (w & 63);
        }
        let mut at = 0;
        for (high, word) in self.occupied[..k].iter_mut().enumerate() {
            let mut active = std::mem::take(word);
            while active != 0 {
                let w = high * 64 + active.trailing_zeros() as usize;
                active &= active - 1;
                let mut positions = std::mem::take(&mut self.bits[w]);
                while positions != 0 {
                    found[at] = w * 64 + positions.trailing_zeros() as usize;
                    positions &= positions - 1;
                    at += 1;
                }
            }
        }
        debug_assert_eq!(at, found.len());
    }
}

#[derive(Debug, Default)]
pub(super) struct JoinGrid {
    order: RowOrder,
    // A front-only removal run can share projections of all surviving
    // positions. Drop them on edits and try at most once per rebuild.
    slabs: Option<Box<slabs::Slabs>>,
    tried_slabs: bool,
    last_change: usize,
    cells: FxHashMap<[i32; 3], Vec<PointHint>>,
    front: usize,
    // Front removals and tail appends keep every surviving slot at the
    // same offset. The rebuild length plus those appends detects other
    // inserts. A nonfront removal disables this proof even if a later
    // insertion replaces the row.
    original_len: Option<usize>,
    /// Which cell and which entry in that cell contain this join.
    at: FxHashMap<JoinSeq, ([i32; 3], usize)>,
    /// Entities lent out or pushed since the grid was last brought up to date, with their index then.
    dirty: Vec<(JoinSeq, usize)>,
    /// Entities removed since then: their notes in `dirty` name nothing any more.
    gone: FxHashSet<JoinSeq>,
    /// Something the grid cannot name was written: the next query starts over.
    pub(super) all_dirty: bool,
    /// No finite cell bounds a NaN. Fall back to a walk until the next rebuild.
    unbounded: bool,
}

impl JoinGrid {
    /// A grid that has to be built at its first query.
    pub(super) fn unbuilt() -> Self {
        Self {
            all_dirty: true,
            ..Self::default()
        }
    }
    /// `join` was lent out or pushed at `index`: file it again at the next query. `len` is the list's length: a
    /// log longer than the list is worth less than a rebuild.
    pub(super) fn note(&mut self, join: JoinSeq, index: usize, len: usize) {
        if self.all_dirty {
            return;
        }
        // An entity put back after it left (a removal records it in `gone`) is live again: the query must not skip it.
        self.gone.remove(&join);
        // A tick lends the same entity several times in a row: one note is enough.
        if self.dirty.last().is_some_and(|last| last.0 == join) {
            return;
        }
        if self.dirty.len() >= (2 * len).max(64) {
            self.dirty.clear();
            self.gone.clear();
            self.all_dirty = true;
        } else {
            self.dirty.push((join, index));
        }
    }
    /// A completed push never changes any previous slot. Retain the
    /// direct lookup only when the earlier length still proves that.
    pub(super) fn appended(&mut self, previous_len: usize) {
        // The order proof survives a push. The projections do not contain
        // the new point even if it landed in an already occupied bin.
        self.slabs = None;
        self.last_change = self.front;
        self.original_len = self
            .original_len
            .filter(|n| n.checked_sub(self.front) == Some(previous_len))
            .and_then(|n| n.checked_add(1));
    }

    /// `join` left the list: it leaves its cell now, and a note of it is not looked up again.
    pub(super) fn removed(&mut self, join: JoinSeq, index: usize) {
        if self.all_dirty {
            return;
        }
        if index == 0 {
            self.front = self.front.wrapping_add(1);
        } else {
            self.original_len = None;
            self.slabs = None;
        }
        self.unfile(join);
        if !self.dirty.is_empty() {
            self.gone.insert(join);
        }
    }
    fn rebuild<T: Joined>(&mut self, items: &[T]) {
        self.cells.clear();
        self.front = 0;
        self.slabs = None;
        self.tried_slabs = false;
        self.last_change = 0;
        self.original_len = Some(items.len());
        self.at.clear();
        self.dirty.clear();
        self.gone.clear();
        self.all_dirty = false;
        self.unbounded = false;
        for (index, e) in items.iter().enumerate() {
            if let Some(p) = e.grid_point() {
                self.unbounded |= p.into_iter().any(f64::is_nan);
                let (join, cell) = (e.join_seq(), cell_of(p));
                self.file(join, cell, index, p);
            }
        }
    }
    fn file(&mut self, join: JoinSeq, cell: [i32; 3], index: usize, point: [f64; 3]) {
        let entries = self.cells.entry(cell).or_default();
        if self.at.insert(join, (cell, entries.len())).is_some() {
            self.original_len = None;
        }
        entries.push(PointHint {
            join,
            slot: index.wrapping_add(self.front),
            point,
        });
    }
    fn unfile(&mut self, join: JoinSeq) {
        if let Some((old, i)) = self.at.remove(&join)
            && let Some(cell) = self.cells.get_mut(&old)
        {
            let entry = cell.swap_remove(i);
            debug_assert_eq!(entry.join, join);
            if let Some(moved) = cell.get(i) {
                self.at.insert(moved.join, (old, i));
            }
            if cell.is_empty() {
                self.cells.remove(&old);
            }
        }
    }
    /// Bring the grid up to date with `items`, `locate` finding a join number in them.
    fn sync<T: Joined>(&mut self, items: &[T], locate: impl Fn(JoinSeq) -> Option<usize>) {
        if self.all_dirty {
            self.rebuild(items);
            return;
        }
        let dirty = std::mem::take(&mut self.dirty);
        for &(join, hint) in &dirty {
            if self.gone.contains(&join) {
                continue;
            }
            // Even a write within a cell can change which side of a
            // sphere a point occupies. Drop the optional projection.
            self.slabs = None;
            self.last_change = self.front;
            let index = locate_near(items, join, hint).or_else(|| locate(join));
            let point = index.and_then(|i| Some((i, items[i].grid_point()?)));
            let Some((index, point)) = point else {
                self.unfile(join);
                continue;
            };
            self.unbounded |= point.into_iter().any(f64::is_nan);
            let cell = cell_of(point);
            if let Some(&(old, i)) = self.at.get(&join)
                && old == cell
                && let Some(entries) = self.cells.get_mut(&old)
            {
                entries[i].slot = index.wrapping_add(self.front);
                entries[i].point = point;
                continue;
            }
            self.unfile(join);
            self.file(join, cell, index, point);
        }
        self.dirty = dirty;
        self.dirty.clear();
        self.gone.clear();
    }
    /// Where the entity `join` stands in `items`, when the grid has it filed and finds it at or before the index
    /// it was last found at. None says nothing about the list: the caller searches it. The grid's unfiled notes do
    /// not matter here: an index is only ever answered for the entity that carries `join`.
    pub(super) fn hinted<T: Joined>(&mut self, items: &[T], join: JoinSeq) -> Option<usize> {
        if self.all_dirty {
            return None;
        }
        let &(cell, i) = self.at.get(&join)?;
        let entry = self.cells.get_mut(&cell)?.get_mut(i)?;
        let index = locate_near(items, join, entry.slot.wrapping_sub(self.front))?;
        entry.slot = index.wrapping_add(self.front);
        Some(index)
    }
    /// The indices, ascending, of the entities whose grid point is within `reach` of the query region
    /// (so a superset of those whose own box meets it, when `reach` is the largest distance from a
    /// point to the edge of its box). May omit rows known to be out of reach via
    /// `skip`. None when the box touches too many cells.
    pub(super) fn indices<T: Joined>(
        &mut self,
        items: &[T],
        locate: impl Fn(JoinSeq) -> Option<usize>,
        region: Region,
        reach: f64,
        skip: impl Fn([f64; 3]) -> bool,
    ) -> Option<Vec<usize>> {
        self.sync(items, &locate);
        if self.unbounded {
            return None;
        }
        let (lo, hi) = match region {
            Region::Box(lo, hi) => (lo, hi),
            Region::Sphere(center) => (center, center),
        };
        let (from, to) = (
            cell_of(lo.map(|v| v - reach)),
            cell_of(hi.map(|v| v + reach)),
        );
        // A huge finite box can overflow the product: that is a box too big for the grid as well.
        let cells = (0..3).try_fold(1_i64, |cells, k| {
            cells.checked_mul(i64::from(to[k]) - i64::from(from[k]) + 1)
        })?;
        if !(1..=MAX_QUERY_CELLS).contains(&cells) {
            return None;
        }
        // Keep the last checked list slot next to each cell's join.
        // A front removal shifts the origin for every cell at once,
        // including mixed lists with gaps between join numbers.
        let shifted = matches!(region, Region::Sphere(_))
            && self
                .original_len
                .is_some_and(|n| n.checked_sub(self.front) == Some(items.len()));
        if shifted
            && let Region::Sphere(center) = region
            && (8.0..=8.00001).contains(&reach)
            && center.into_iter().all(|n| n.abs() < 31_000_000.)
        {
            // Building the three projections costs a full scan. Wait
            // for a sustained front-only run before doing that work.
            if !self.tried_slabs
                && items.len() >= 4096
                && self.front.saturating_sub(self.last_change) >= items.len().div_ceil(20)
            {
                self.tried_slabs = true;
                self.slabs = slabs::Slabs::build(items, self.front);
            }
            if let Some(slabs) = &self.slabs {
                return Some(slabs.query(self.front, center, skip));
            }
        }
        let mut found = Vec::new();
        let mut dead = Vec::new();
        for x in from[0]..=to[0] {
            for y in from[1]..=to[1] {
                for z in from[2]..=to[2] {
                    if region.excludes([x, y, z], reach) {
                        continue;
                    }
                    let Some(entries) = self.cells.get_mut(&[x, y, z]) else {
                        continue;
                    };
                    for entry in entries {
                        // Read adjacent coordinates before following a hint
                        // into the much larger entity array. A match still
                        // has to resolve to the resident join.
                        if skip(entry.point) {
                            continue;
                        }
                        let hint = entry.slot.wrapping_sub(self.front);
                        let join = entry.join;
                        if shifted && hint < items.len() {
                            debug_assert_eq!(items[hint].join_seq(), join);
                            found.push(hint);
                            continue;
                        }
                        let index = if items.get(hint).is_some_and(|e| e.join_seq() == join) {
                            hint
                        } else if let Some(index) =
                            locate_near(items, join, hint).or_else(|| locate(join))
                        {
                            entry.slot = index.wrapping_add(self.front);
                            index
                        } else {
                            dead.push(join);
                            continue;
                        };
                        found.push(index);
                    }
                }
            }
        }
        for join in dead {
            self.unfile(join);
        }
        // Each join stands in one cell only: no duplicates to drop, only the list order to restore.
        if matches!(region, Region::Sphere(_)) {
            self.order.sort(&mut found, items.len());
        } else {
            found.sort_unstable();
        }
        Some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Point {
        join: JoinSeq,
        at: [f64; 3],
    }
    impl Joined for Point {
        fn join_seq(&self) -> JoinSeq {
            self.join
        }
        fn set_join_seq(&mut self, seq: JoinSeq) {
            self.join = seq;
        }
        fn grid_point(&self) -> Option<[f64; 3]> {
            Some(self.at)
        }
    }

    fn points(xs: &[f64]) -> Vec<Point> {
        (1..)
            .zip(xs)
            .map(|(n, &x)| Point {
                join: JoinSeq(n),
                at: [x, 0.0, 0.0],
            })
            .collect()
    }

    #[test]
    fn projected_candidates_follow_the_live_prefix_and_invalidate_on_edits() {
        for (width, scale) in [(32, 1.0), (109, 1.0), (79, 0.125)] {
            let mut v = points(&vec![0.; 12_321]);
            for (i, t) in v.iter_mut().enumerate() {
                t.join = JoinSeq(t.join.0 * 11 + 5);
                t.at = [
                    (i % width) as f64 * scale - 12.0,
                    (i / width / width) as f64 - 4.0,
                    (i / width % width) as f64 - 15.0,
                ];
            }
            let mut g = JoinGrid::unbuilt();
            let check = |g: &mut JoinGrid, rows: &[Point], c: [f64; 3], radius: f64| {
                let locate = |id| rows.iter().position(|p| p.join == id);
                let skip = |[x, y, z]: [f64; 3]| {
                    (x - c[0]).powi(2) + (y - c[1]).powi(2) + (z - c[2]).powi(2) > radius * radius
                };
                let actual = g
                    .indices(rows, locate, Region::Sphere(c), radius + 1.0e-5, skip)
                    .unwrap();
                let expected = rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, r)| (!skip(r.at)).then_some(i))
                    .collect::<Vec<_>>();
                assert_eq!(actual, expected);
            };
            let mut start = 0;
            for stop in [
                0, 63, 64, 65, 127, 128, 129, 586, 587, 588, 4095, 4096, 4103, 4159, 4160, 4161,
                6145,
            ] {
                for e in &v[start..stop] {
                    g.removed(e.join, 0);
                }
                start = stop;
                let rows = &v[start..];
                let c = rows[0].at;
                check(&mut g, rows, c, 8.);
                check(&mut g, rows, [c[0] - 8.0, c[1], c[2]], 8.);
                check(&mut g, rows, [c[0] + 8.0, c[1], c[2]], 8.);
                check(&mut g, rows, [1e18, 0., 0.], 8.);
                check(&mut g, rows, c, 10.);
                assert_eq!(g.slabs.is_some(), stop >= 587);
            }
            // A tail push keeps direct slot offsets valid, but its point
            // must be included even when a projection already exists.
            let c = v[start].at;
            g.appended(v.len() - start);
            let join = JoinSeq(v.last().unwrap().join.0 + 1);
            v.push(Point { join, at: c });
            g.note(join, v.len() - start - 1, v.len() - start);
            check(&mut g, &v[start..], c, 8.);
            assert!(g.slabs.is_none());
            let v = &mut v[start..];
            let c = [0.; 3];
            v[79].at = [8.001, 0., 0.];
            g.note(v[79].join, 79, v.len());
            check(&mut g, v, c, 8.);
            assert!(g.slabs.is_none());
            v[79].at = [8., 0., 0.];
            g.note(v[79].join, 79, v.len());
            check(&mut g, v, c, 8.);
            g.all_dirty = true;
            check(&mut g, v, c, 8.);
            assert_eq!(g.front, 0);
            for t in &v[..350] {
                g.removed(t.join, 0);
            }
            check(&mut g, &v[350..], c, 8.);
            assert!(g.slabs.is_some());
            // A live middle departure breaks the constant index shift.
            g.removed(v[351].join, 1);
            assert!(g.slabs.is_none());
        }
    }

    #[test]
    fn projected_rows_preserve_tangencies_and_partial_rows_near_world_limits() {
        let mut v = points(&vec![0.; 64 * 32 * 32]);
        for (i, t) in v.iter_mut().enumerate() {
            // Include duplicate X values, adjacent Y and Z cells and exact
            // faces with both signs of the world coordinates.
            let x = i % 64;
            t.at = [
                -30_000_000. + (x & !1) as f64,
                (i / 2048) as f64 + (i % 4) as f64 * 0.5,
                29_999_990. - (i / 64 % 32) as f64 + (i % 2) as f64,
            ];
        }
        let start = 711;
        let slabs = slabs::Slabs::build(&v, start).unwrap();
        for first in [0, 63, 64, 65, 4095, 4096, 4097, 32_793, v.len() - 1] {
            let tail = &v[first..];
            let p = tail[0].at;
            for c in [
                p,
                [p[0] + 8., p[1], p[2]],
                [(p[0] - 8.).next_down(), p[1], p[2]],
                [p[0], p[1] + 8., p[2]],
                [p[0], p[1], p[2] - 8.],
                [p[0] + 4., p[1] - 1., p[2] + 3.],
            ] {
                let skip = |[x, y, z]: [f64; 3]| {
                    (x - c[0]).powi(2) + (y - c[1]).powi(2) + (z - c[2]).powi(2) > 64.
                };
                let expected: Vec<_> = tail
                    .iter()
                    .enumerate()
                    .filter_map(|(i, t)| (!skip(t.at)).then_some(i))
                    .collect();
                assert_eq!(slabs.query(start + first, c, skip), expected);
            }
        }
    }

    #[test]
    fn dense_hint_checks_the_actual_join_across_holes_and_at_the_ends() {
        let mut rows = points(&vec![0.0; HINTED_LEN + 20]);
        rows.remove(0);
        rows.remove(HINTED_LEN / 2);
        rows.drain(HINTED_LEN - 10..HINTED_LEN);
        for key in 0..=(HINTED_LEN + 22) {
            let join = JoinSeq(key as u64);
            assert_eq!(
                locate_dense(&rows, join),
                rows.iter().position(|r| r.join == join)
            );
        }
        rows.last_mut().unwrap().join = JoinSeq::MAX;
        assert_eq!(locate_dense(&rows, JoinSeq::MAX), None);
    }

    fn query(grid: &mut JoinGrid, items: &[Point]) -> Option<Vec<usize>> {
        let locate = |join| items.iter().position(|p| p.join == join);
        grid.indices(
            items,
            locate,
            Region::Box([9.0, -1.0, -1.0], [12.0, 1.0, 1.0]),
            0.5,
            |_| false,
        )
    }

    #[test]
    fn spherical_candidates_refresh_inside_the_cell_and_leave_box_corners_intact() {
        let mut grid = JoinGrid::unbuilt();
        let mut rows = points(&[5.01, 4.0, 3.0, -12.0]);
        rows[1].at = [4.0; 3];
        rows[2].at = [3.0, 4.0, 0.0];
        let origin = [0.0; 3];
        let query = |g: &mut JoinGrid, v: &[Point], region| {
            g.indices(
                v,
                |j| v.iter().position(|r| r.join == j),
                region,
                5.0,
                |pt| pt[0].abs() > 5.0,
            )
            .unwrap()
        };
        // A degenerate box still covers the far corner. A sphere
        // includes the tangent point but can reject the corner cell.
        assert_eq!(query(&mut grid, &rows, Region::Box(origin, origin)), [1, 2]);
        assert_eq!(query(&mut grid, &rows, Region::Sphere(origin)), [2]);
        rows[0].at[0] = 4.99;
        grid.note(rows[0].join, 0, rows.len());
        assert_eq!(query(&mut grid, &rows, Region::Sphere(origin)), [0, 2]);
        rows[0].at[0] = 5.001;
        grid.note(rows[0].join, 0, rows.len());
        rows[3].at = [-4.75, 0., 0.];
        grid.note(rows[3].join, 3, rows.len());
        assert_eq!(query(&mut grid, &rows, Region::Sphere(origin)), [2, 3]);
        // A saturated cell represents a half-infinite interval.
        assert!(!Region::Sphere(origin).excludes([i32::MAX, 1, 0], 5.));
        assert!(!Region::Sphere(origin).excludes([0, i32::MIN, 0], 5.));
    }

    #[test]
    fn a_predicted_slot_must_still_hold_the_right_join() {
        let mut grid = JoinGrid::unbuilt();
        let mut items = points(&[9.0, 10.0, 40.0, 11.0, 12.0]);
        // Removing the first entry shifts the whole grid in one step.
        assert_eq!(query(&mut grid, &items), Some(vec![0, 1, 3, 4]));
        grid.removed(items.remove(0).join, 0);
        let candidates = grid.indices(
            &items,
            |_| panic!("consecutive joins"),
            Region::Box([10.0, 0.0, 0.0], [12.0, 0.0, 0.0]),
            0.0,
            |p| p[0] > 11.0,
        );
        assert_eq!(candidates, Some(vec![0, 2]));
        // The same endpoint span can occur after an out-of-order reload.
        // A wrong slot would return the distant entity at index 2.
        items.swap(1, 2);
        grid.all_dirty = true;
        assert_eq!(query(&mut grid, &items), Some(vec![0, 1, 3]));
        grid.removed(items.remove(1).join, 1);
        assert_eq!(query(&mut grid, &items), Some(vec![0, 2]));
    }

    #[test]
    fn gapped_joins_follow_middle_removals_and_cell_swaps() {
        let mut grid = JoinGrid::unbuilt();
        let mut items = points(&[10.0; 90]);
        for p in &mut items {
            p.join = JoinSeq(p.join.get() * 13);
        }
        query(&mut grid, &items);
        // Each departure can put a different join in the vacated cell slot.
        // Move that occupant across a cell boundary before the next query.
        for turn in 0..76 {
            let i = if turn % 3 == 0 { items.len() / 2 } else { 0 };
            grid.removed(items.remove(i).join, i);
            let k = (turn * 17 + 1) % items.len();
            items[k].at[0] = if turn % 2 == 0 { 45.0 } else { 10.0 };
            grid.note(items[k].join, k, items.len());
            let expected = items
                .iter()
                .enumerate()
                .filter_map(|(i, p)| (p.at[0] == 10.0).then_some(i))
                .collect::<Vec<_>>();
            assert_eq!(query(&mut grid, &items), Some(expected));
            for (i, p) in items.iter().enumerate() {
                assert_eq!(grid.hinted(&items, p.join), Some(i));
            }
        }
    }

    #[test]
    fn crowded_spheres_preserve_list_order_through_departures_and_rejoins() {
        let mut grid = JoinGrid::unbuilt();
        let mut rows = points(&vec![0.; 8201]);
        for (i, row) in rows.iter_mut().enumerate() {
            row.join = JoinSeq(row.join.get() * 7);
            row.at[0] = (i * 13 % 31) as f64 - 15.0;
        }
        let check = |g: &mut JoinGrid, v: &[Point]| {
            for x in [-5., 4., 0.] {
                let near = |p: [f64; 3]| (p[0] - x).abs() <= 8.;
                let actual = g
                    .indices(
                        v,
                        |j| v.iter().position(|r| r.join == j),
                        Region::Sphere([x, 0., 0.]),
                        8.,
                        |p| !near(p),
                    )
                    .unwrap();
                let expected: Vec<_> = v
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| near(p.at).then_some(i))
                    .collect();
                assert_eq!(actual, expected);
            }
        };
        check(&mut grid, &rows);
        for i in 0..72 {
            grid.removed(rows.remove(0).join, 0);
            let k = i * 83;
            rows[k].at[0] = if i % 2 == 0 { 4. } else { -20. };
            grid.note(rows[k].join, k, rows.len());
        }
        check(&mut grid, &rows);
        // Grow the prefix of surviving rows, then move its front again.
        for i in 0..32 {
            let join = JoinSeq(1_000_000 + i);
            grid.note(join, rows.len(), rows.len());
            rows.push(Point {
                join,
                at: [1., 0., 0.],
            });
            grid.appended(rows.len() - 1);
            grid.removed(rows.remove(0).join, 0);
        }
        check(&mut grid, &rows);
        // Restore the old length minus the prefix. An earlier index can
        // still be wrong even though the length and front count match.
        let mut back = rows.remove(321);
        grid.removed(back.join, 321);
        back.at[0] = 1.;
        rows.push(back);
        grid.note(rows.last().unwrap().join, rows.len() - 1, rows.len());
        grid.appended(rows.len() - 1);
        check(&mut grid, &rows);
        grid.all_dirty = true;
        check(&mut grid, &rows);
        rows.insert(
            7,
            Point {
                join: JoinSeq(1),
                at: [3., 0., 0.],
            },
        );
        grid.note(rows[7].join, 7, rows.len());
        check(&mut grid, &rows);
    }

    #[test]
    fn an_unbounded_point_requires_a_full_walk() {
        let mut grid = JoinGrid::unbuilt();
        let mut items = points(&[0.0, 10.0]);
        assert_eq!(query(&mut grid, &items), Some(vec![1]));
        items[0].at[0] = f64::NAN;
        grid.note(items[0].join, 0, items.len());
        assert_eq!(query(&mut grid, &items), None);
        assert_eq!(query(&mut JoinGrid::unbuilt(), &items), None);
    }

    #[test]
    fn a_box_query_follows_the_list_through_moves_and_removals() {
        let mut items = points(&[0.0, 10.0, 11.0, 100.0]);
        let mut grid = JoinGrid::unbuilt();
        // The two points near the box, in list order.
        assert_eq!(query(&mut grid, &items), Some(vec![1, 2]));
        // A lent entity that moved away is filed again from where it stands.
        items[1].at = [50.0, 0.0, 0.0];
        grid.note(items[1].join, 1, items.len());
        assert_eq!(query(&mut grid, &items), Some(vec![2]));
        // A removal needs no note: the removed join is dropped when a query meets it.
        items.remove(2);
        assert_eq!(query(&mut grid, &items), Some(vec![]));
        // A box that touches too many cells is the caller's walk, also when the cell count overflows.
        let locate = |join| items.iter().position(|p| p.join == join);
        assert_eq!(
            grid.indices(
                &items,
                locate,
                Region::Box([-1.0e6; 3], [1.0e6; 3]),
                0.5,
                |_| false
            ),
            None
        );
        let locate = |join| items.iter().position(|p| p.join == join);
        assert_eq!(
            grid.indices(
                &items,
                locate,
                Region::Box(
                    [-2.0, -17_180_393_464.0, -34_358_689_800.0],
                    [2.0, 17_180_393_480.0, 34_358_689_800.0]
                ),
                0.5,
                |_| false
            ),
            None
        );
    }

    /// A lent entity noted again and again in a row costs one note, and a log longer than the list turns into a
    /// rebuild: either way the query still finds what stands in the box.
    #[test]
    fn repeated_notes_and_a_long_log_still_answer_the_box() {
        let mut items = points(&[10.0, 11.0]);
        let mut grid = JoinGrid::unbuilt();
        assert_eq!(query(&mut grid, &items), Some(vec![0, 1]));
        for _ in 0..10 {
            grid.note(items[0].join, 0, items.len());
        }
        assert_eq!(grid.dirty.len(), 1);
        for k in 0..200 {
            items[k % 2].at = [if k % 4 < 2 { 10.5 } else { 70.0 }, 0.0, 0.0];
            grid.note(items[k % 2].join, k % 2, items.len());
        }
        assert!(grid.all_dirty, "a log past the list's length starts over");
        // One item ends inside the query box, so a rebuild that dropped everything would be seen.
        items[0].at = [10.5, 0.0, 0.0];
        items[1].at = [70.0, 0.0, 0.0];
        assert_eq!(query(&mut grid, &items), Some(vec![0]));
    }

    /// The hinted search finds what the list's own search finds, wherever the hint points: at the entity, past it
    /// by the entities removed before it, before it, beyond the end, and for a join that is not there.
    #[test]
    fn the_hinted_search_answers_as_the_plain_one() {
        let items: Vec<Point> = (0..300)
            .map(|n| Point {
                join: JoinSeq(10 + 3 * n),
                at: [0.0; 3],
            })
            .collect();
        for join in 0..940 {
            let join = JoinSeq(join);
            let want = items.iter().position(|p| p.join == join);
            for hint in [0, 1, 2, 7, 50, 149, 150, 151, 298, 299, 300, 5000] {
                let got = locate_near(&items, join, hint);
                // A hint before the entity says nothing; every other answer is the plain one.
                if got.is_some() || want.is_none_or(|i| i <= hint.min(299)) {
                    assert_eq!(got, want, "join {join:?} hint {hint}");
                }
            }
        }
        assert_eq!(locate_near::<Point>(&[], JoinSeq(1), 0), None);
    }

    /// A filed entity is found where it stands through the grid's hint, also after entities before it left, and
    /// an entity the grid does not know, or a grid waiting for a rebuild, answers nothing.
    #[test]
    fn the_grid_answers_where_a_filed_entity_stands() {
        let mut items = points(&[10.0, 10.5, 11.0, 11.5, 300.0]);
        let mut grid = JoinGrid::unbuilt();
        assert_eq!(grid.hinted(&items, items[2].join), None, "not built yet");
        query(&mut grid, &items);
        for (i, p) in items.iter().enumerate() {
            assert_eq!(grid.hinted(&items, p.join), Some(i));
        }
        let gone = items.remove(0).join;
        grid.removed(gone, 0);
        assert_eq!(grid.hinted(&items, gone), None);
        for (i, p) in items.iter().enumerate() {
            assert_eq!(grid.hinted(&items, p.join), Some(i));
        }
        assert_eq!(grid.hinted(&items, JoinSeq(9999)), None);
        grid.all_dirty = true;
        assert_eq!(grid.hinted(&items, items[1].join), None);
    }

    /// A removed entity leaves its cell at once, so no query looks for it again, and the entities behind it are
    /// found one place earlier; a note of the removed entity is skipped.
    #[test]
    fn a_removal_is_filed_at_once() {
        let mut items = points(&[10.0, 10.5, 11.0, 11.5]);
        let mut grid = JoinGrid::unbuilt();
        assert_eq!(query(&mut grid, &items), Some(vec![0, 1, 2, 3]));
        grid.note(items[1].join, 1, items.len());
        let gone = items.remove(1).join;
        grid.removed(gone, 1);
        assert!(!grid.at.contains_key(&gone));
        // The list's own search is not asked for a join that left: it would panic here.
        let locate = |join| -> Option<usize> { panic!("asked the list for {join:?}") };
        assert_eq!(
            grid.indices(
                &items,
                locate,
                Region::Box([9.0, -1.0, -1.0], [12.0, 1.0, 1.0]),
                0.5,
                |_| false
            ),
            Some(vec![0, 1, 2])
        );
        assert!(grid.gone.is_empty() && grid.dirty.is_empty());
    }
}
