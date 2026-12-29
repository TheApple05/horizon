//! A stable cursor for long lists whose elements leave in a forward pass.
//!
//! A blast must see the survivors on both sides of the current fuse, in
//! precisely the order in which they joined. Moving each surviving row to a
//! prefix once avoids moving half the list past *every* scattered removal.
//! Both pieces use the normal grid. Changing pieces says nothing to the
//! residency journal and keeps the actual entity and its attachments intact.

use super::{JoinList, JoinSeq, Joined, ListStamp, RestoreOrder, residency, visibility};
use std::ops::{Index, IndexMut};

#[derive(Clone, Debug)]
pub struct Sweep<T> {
    prefix: Option<Box<JoinList<T>>>,
    rest: JoinList<T>,
    shifted: usize,
}

impl<T> Default for Sweep<T> {
    fn default() -> Self {
        Self {
            prefix: None,
            rest: JoinList::default(),
            shifted: 0,
        }
    }
}

pub struct Parts<'a, T>(&'a [T], &'a [T]);
impl<T> Copy for Parts<'_, T> {}
impl<T> Clone for Parts<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Default for Parts<'_, T> {
    fn default() -> Self {
        Self(&[], &[])
    }
}
impl<'a, T> From<&'a [T]> for Parts<'a, T> {
    fn from(s: &'a [T]) -> Self {
        Self(&[], s)
    }
}

type Iter<'a, T> = std::iter::Chain<std::slice::Iter<'a, T>, std::slice::Iter<'a, T>>;

impl<'a, T> Parts<'a, T> {
    pub fn len(self) -> usize {
        self.0.len() + self.1.len()
    }
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }
    pub fn get(self, i: usize) -> Option<&'a T> {
        if i < self.0.len() {
            self.0.get(i)
        } else {
            self.1.get(i - self.0.len())
        }
    }
    /// Read each contiguous piece in list order without compacting it.
    pub fn slices(self) -> [&'a [T]; 2] {
        [self.0, self.1]
    }
    pub fn iter(self) -> Iter<'a, T> {
        self.0.iter().chain(self.1)
    }
}
impl<'a, T> IntoIterator for Parts<'a, T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
impl<T> Index<usize> for Parts<'_, T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        self.get(i).expect("list index out of range")
    }
}

impl<T> Sweep<T> {
    /// A new arrival goes to the suffix. Keep the pass boundary and every index.
    pub fn reserve_rows(&mut self, total: usize) {
        let _ = self.rest.0.try_reserve(total.saturating_sub(self.len()));
    }

    pub fn parts(&self) -> Parts<'_, T> {
        Parts(self.prefix.as_ref().map_or(&[], |p| &p[..]), &self.rest)
    }
    pub fn len(&self) -> usize {
        self.parts().len()
    }
    pub fn is_empty(&self) -> bool {
        self.parts().is_empty()
    }
    pub fn iter(&self) -> Iter<'_, T> {
        self.parts().iter()
    }
    pub fn get(&self, i: usize) -> Option<&T> {
        self.parts().get(i)
    }
    pub fn first(&self) -> Option<&T> {
        self.get(0)
    }
    pub fn last(&self) -> Option<&T> {
        self.iter().next_back()
    }
    pub fn stamp(&self) -> ListStamp {
        self.rest.stamp()
    }

    /// Whole-list operations can ask for contiguous storage. Finish a pass
    /// explicitly too, so the prefix and its grid do not persist between ticks.
    pub fn compact(&mut self) -> &mut JoinList<T> {
        self.shifted = 0;
        if let Some(mut prefix) = self.prefix.take() {
            prefix.append(&mut self.rest);
            // Keep the outer list identity, binding and visibility leases.
            std::mem::swap(&mut self.rest.0, &mut prefix.0);
            self.rest.6 = prefix.6;
        }
        &mut self.rest
    }
    pub fn clear(&mut self) {
        self.compact().clear()
    }
    pub fn trim(&mut self) {
        self.compact().trim()
    }
    pub fn bind_visibility(&mut self, sink: &visibility::Visibility) {
        self.compact().bind_visibility(sink)
    }
    pub fn visibility_lease(&self) -> Option<visibility::Lease> {
        self.rest.visibility_lease()
    }
    pub fn bind_residency(
        &mut self,
        journal: &residency::Journal,
        owner: residency::Owner,
        identity: fn(&T) -> (u32, JoinSeq),
    ) {
        self.compact().bind_residency(journal, owner, identity);
    }
    pub fn id_assigned(&self, i: usize) {
        let (list, index) = self.at(i);
        list.id_assigned(index)
    }
    fn at(&self, i: usize) -> (&JoinList<T>, usize) {
        if let Some(p) = &self.prefix {
            if i < p.len() {
                return (p, i);
            }
            return (&self.rest, i - p.len());
        }
        (&self.rest, i)
    }
    fn at_mut(&mut self, i: usize) -> (&mut JoinList<T>, usize) {
        if let Some(p) = &mut self.prefix {
            if i < p.len() {
                self.rest.2.writes += 1;
                return (p, i);
            }
            return (&mut self.rest, i - p.len());
        }
        (&mut self.rest, i)
    }
    pub fn pop(&mut self) -> Option<T> {
        self.compact().pop()
    }
    pub fn remove(&mut self, i: usize) -> T {
        let (list, index) = self.at_mut(i);
        list.remove(index)
    }
    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.compact().retain(keep)
    }
    pub fn append(&mut self, other: &mut Self) {
        self.compact().append(other.compact())
    }
    pub fn lift(&mut self) -> JoinList<T> {
        self.compact().lift()
    }
    pub fn restore(&mut self, list: JoinList<T>, order: RestoreOrder) {
        self.compact().restore(list, order)
    }
}
impl<T: Joined> Sweep<T> {
    /// Discard one entity during an ordered pass. Spawns still append behind
    /// the remaining rows. An out-of-order discard is legal, including one
    /// from a callback visiting the prefix.
    pub fn remove_in_order(&mut self, index: usize) -> T {
        assert!(index < self.len());
        if index == 0 && self.prefix.is_none() {
            return self.rest.remove(0);
        }
        let at = self.prefix.as_ref().map_or(0, |p| p.len());
        if index <= at || self.len() < 4096 || self.len() - index <= 32 {
            return self.remove(index);
        }
        // Avoid allocating a second run to retire just one or two TNT
        // among many. Count the rows that plain removal has to move
        // before paying for a whole pass.
        if self.prefix.is_none() {
            self.shifted = self
                .shifted
                .saturating_add(index.min(self.len() - index - 1));
            if self.shifted <= self.len() {
                return self.rest.remove(index);
            }
        }
        let prefix = self.prefix.get_or_insert_with(|| {
            let mut p = Box::new(JoinList::<T>::with_capacity(self.rest.len()));
            p.1 = self.rest.1.clone();
            p.6 = self.rest.6;
            p
        });
        prefix.6 &= self.rest.6
            && match (prefix.last(), self.rest.first()) {
                (Some(a), Some(b)) => a.join_seq() <= b.join_seq(),
                _ => true,
            };
        for _ in at..index {
            let row = self.rest.0.remove(0);
            let join = row.join_seq();
            self.rest.written_removal(join, 0);
            prefix.push_row(row);
        }
        self.rest.remove(0)
    }
    pub fn push(&mut self, t: T) {
        self.rest.push(t)
    }
    pub fn extend(&mut self, values: impl IntoIterator<Item = T>) {
        self.rest.extend(values)
    }
    pub fn update<R>(&mut self, i: usize, edit: impl FnOnce(&mut T) -> R) -> R {
        let (list, index) = self.at_mut(i);
        list.update(index, edit)
    }
    /// Edit the leading rows selected by an immutable walk. Stop at
    /// the first row that needs a query outside this list. The caller
    /// can process that row normally and resume with the suffix.
    ///
    /// Like update(), edits may not replace an entity. File one
    /// invalidation for the whole batch if any position changed. A
    /// panic leaves order untrusted and the grid dirty, as for update().
    #[inline]
    pub fn update_prefix<P>(
        &mut self,
        indices: &[usize],
        mut select: impl FnMut(&T) -> Option<P>,
        mut edit: impl FnMut(&mut T, P),
    ) -> usize {
        if self.prefix.as_ref().is_some_and(|p| !p.is_empty()) {
            for (n, &i) in indices.iter().enumerate() {
                let Some(value) = select(&self[i]) else {
                    return n;
                };
                self.update(i, |t| edit(t, value));
            }
            return indices.len();
        }
        let list = &mut self.rest;
        let ordered = std::mem::take(&mut list.6);
        let mut grid = list
            .5
            .get_mut()
            .ok()
            .and_then(Option::as_mut)
            .filter(|grid| !grid.all_dirty);
        if let Some(g) = &mut grid {
            g.all_dirty = true;
        }
        let rows: &mut [T] = &mut list.0;
        let mut unchanged = true;
        let mut stable = true;
        let mut n = 0;
        for &i in indices {
            let row = &mut rows[i];
            let Some(value) = select(row) else { break };
            let join = row.join_seq();
            let point = row.grid_point();
            list.2.writes += 1;
            row.touch();
            edit(row, value);
            stable &= row.join_seq() == join;
            unchanged &= point == row.grid_point();
            n += 1;
        }
        list.6 = ordered && stable;
        if let Some(grid) = grid {
            grid.all_dirty = !(stable && unchanged);
        }
        n
    }
    pub fn iter_mut(&mut self) -> super::IterMut<'_, T> {
        self.compact().iter_mut()
    }
    pub fn get_mut(&mut self, i: usize) -> Option<&mut T> {
        let (list, index) = self.at_mut(i);
        list.get_mut(index)
    }
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.get_mut(self.len().checked_sub(1)?)
    }
    pub fn locate(&self, join: JoinSeq) -> Option<usize> {
        if let Some(p) = &self.prefix {
            return p
                .locate(join)
                .or_else(|| self.rest.locate(join).map(|i| i + p.len()));
        }
        self.rest.locate(join)
    }
    pub fn locate_hinted(&self, join: JoinSeq, hint: usize) -> Option<usize> {
        let Some(p) = &self.prefix else {
            return self.rest.locate_hinted(join, hint);
        };
        if hint >= p.len() {
            self.rest
                .locate_hinted(join, hint - p.len())
                .map(|i| i + p.len())
                .or_else(|| p.locate(join))
        } else {
            p.locate_hinted(join, hint)
                .or_else(|| self.rest.locate(join).map(|i| i + p.len()))
        }
    }
    pub fn join_candidates(&self, after: Option<JoinSeq>, before: JoinSeq) -> Iter<'_, T> {
        let a: &[T] = self
            .prefix
            .as_ref()
            .map_or(&[], |p| p.join_candidates(after, before));
        a.iter().chain(self.rest.join_candidates(after, before))
    }
    pub fn grid_indices(&self, lo: [f64; 3], hi: [f64; 3], reach: f64) -> Option<Vec<usize>> {
        self.grid_candidates(super::grid::Region::Box(lo, hi), reach, |_| false)
    }
    /// A sphere query can reject whole corner cells before checking each
    /// point. Keep storage order and use the caller's precise distance test.
    pub fn grid_in_radius(
        &self,
        center: [f64; 3],
        reach: f64,
        skip: impl Fn([f64; 3]) -> bool,
    ) -> Option<Vec<usize>> {
        self.grid_candidates(super::grid::Region::Sphere(center), reach, skip)
    }
    fn grid_candidates(
        &self,
        region: super::grid::Region,
        reach: f64,
        skip: impl Fn([f64; 3]) -> bool,
    ) -> Option<Vec<usize>> {
        let Some(p) = &self.prefix else {
            return self.rest.grid_candidates(region, reach, skip);
        };
        let mut result = p.grid_candidates(region, reach, &skip)?;
        result.extend(
            self.rest
                .grid_candidates(region, reach, skip)?
                .into_iter()
                .map(|i| i + p.len()),
        );
        Some(result)
    }
}
impl<T> Index<usize> for Sweep<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        self.get(i).expect("list index out of range")
    }
}
impl<T: Joined> IndexMut<usize> for Sweep<T> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        self.get_mut(i).expect("list index out of range")
    }
}
impl<'a, T> IntoIterator for &'a Sweep<T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
impl<'a, T: Joined> IntoIterator for &'a mut Sweep<T> {
    type Item = &'a mut T;
    type IntoIter = super::IterMut<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use residency::{Journal, Kind, Owner};

    #[derive(Clone)]
    struct Row {
        id: u32,
        join: JoinSeq,
        at: [f64; 3],
    }
    impl Joined for Row {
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
    fn row(id: u32) -> Row {
        Row {
            id,
            join: JoinSeq::next(),
            at: [
                f64::from(id % 32),
                f64::from(id / 32 % 32),
                f64::from(id / 1024),
            ],
        }
    }

    #[test]
    fn contact_edits_stop_before_the_first_exception_and_keep_the_grid_current() {
        let mut list = Sweep::default();
        list.extend((1..=5120).map(row));
        let original = list[34].at;
        let moved = [141., -93., 26.];
        assert!(
            list.grid_indices(original, original, 4.)
                .unwrap()
                .contains(&34)
        );
        let stamp = list.stamp();
        let mut order = Vec::new();
        let n = list.update_prefix(
            &[0, 34, 53, 61],
            |v| (v.id != 54).then_some(v.id),
            |v, id| {
                order.push(id);
                v.at = moved;
            },
        );
        assert_eq!(n, 2);
        assert_eq!(order, [1, 35]);
        assert_ne!(list.stamp(), stamp);
        assert_eq!(list[53].at, row(54).at);
        assert_eq!(list[61].at, row(62).at);
        assert!(
            !list
                .grid_indices(original, original, 4.)
                .unwrap()
                .contains(&34)
        );
        assert_eq!(list.grid_indices(moved, moved, 4.).unwrap(), [0, 34]);

        // Crossing a full list's worth of cumulative shifts creates
        // the two pieces used during staggered detonations.
        for i in [1540, 1560, 1580, 1600] {
            list.remove_in_order(i);
        }
        assert!(list.prefix.is_some());
        let last = list[3100].id;
        let stop = list[3101].id;
        order.clear();
        let n = list.update_prefix(
            &[6, 3100, 3101, 3150],
            |v| (v.id != stop).then_some(v.id),
            |v, id| {
                order.push(id);
                v.at = moved;
            },
        );
        assert_eq!(n, 2);
        assert_eq!(order, [7, last]);
        assert_eq!(
            list.grid_indices(moved, moved, 4.).unwrap(),
            [0, 6, 34, 3100]
        );
    }

    #[test]
    fn scattered_removals_preserve_order_positions_and_structural_events() {
        let mut reference = JoinList::<Row>::default();
        let mut list = Sweep::<Row>::default();
        let (a, b) = (Journal::default(), Journal::default());
        let owner = Owner {
            dimension: mod_api::DimensionKey::OVERWORLD,
            kind: Kind::Tnt,
        };
        reference.bind_residency(&a, owner, |t| (t.id, t.join));
        list.bind_residency(&b, owner, |t| (t.id, t.join));
        for n in 1..=4821 {
            let r = row(n);
            list.push(r.clone());
            reference.push(r);
        }
        // A single deletion does not need a prefix. Later explosions and
        // callbacks hit both sides, push new residents and move old ones.
        let mut split = false;
        for (step, i) in [0, 1001, 1407, 2010, 2176, 0, 3902, 2980, 3721, 9, 4024]
            .into_iter()
            .enumerate()
        {
            let center = reference[i].at;
            assert_eq!(
                list.grid_indices(center, center, 4.),
                reference.grid_indices(center, center, 4.)
            );
            let before = list.stamp();
            assert_eq!(list.remove_in_order(i).id, reference.remove(i).id);
            assert_ne!(before, list.stamp());
            split |= list.prefix.is_some();
            let born = row(6000 + step as u32);
            list.push(born.clone());
            reference.push(born);
            for at in [7, 1453, 4212] {
                let previous = list.stamp();
                let edit = |t: &mut Row| t.at[0] += 2.;
                list.update(at, edit);
                reference.update(at, edit);
                assert_ne!(list.stamp(), previous);
                let join = reference[at].join;
                assert_eq!(list.locate_hinted(join, at.saturating_sub(1)), Some(at));
            }
        }
        assert!(split);
        for pass in 0..2 {
            if pass == 1 {
                list.compact();
            }
            assert!(
                reference
                    .iter()
                    .zip(&list)
                    .all(|(l, r)| l.id == r.id && l.at == r.at && l.join == r.join)
            );
            assert_eq!(list.len(), reference.len());
            for (i, r) in reference.iter().enumerate().step_by(409) {
                assert_eq!(list.locate(r.join), Some(i));
                assert_eq!(
                    list.grid_indices(r.at, r.at, 3.),
                    reference.grid_indices(r.at, r.at, 3.)
                );
            }
        }
        let mut expected = Vec::new();
        let mut actual = Vec::new();
        a.drain_into(&mut expected);
        b.drain_into(&mut actual);
        assert!(!expected.is_empty());
        assert_eq!(actual, expected);
    }
}
