//! Planned tiles in one table. A node has exactly one split decision.
use super::{FxHashSet, MAX_LEVEL, TileKey};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Each coordinate is a signed chunk index or coarser. The high 56 bits
/// hold x then z. The low byte holds the level and one split bit.
#[derive(Clone, Copy)]
struct Node(u64);

/// Snapshot lookups have no ordering requirement. Keep just the
/// coordinates and level in each bucket and hash the packed word.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Sample(u64);

impl Sample {
    pub(super) fn new(key: TileKey) -> Self {
        Self(Node::new(key, false).0)
    }
}

impl Node {
    fn fits(key: TileKey) -> bool {
        let chunk = |v: i32| (i32::MIN >> 4..=i32::MAX >> 4).contains(&v);
        chunk(key.x) && chunk(key.z) && key.level <= MAX_LEVEL
    }

    fn new(key: TileKey, split: bool) -> Self {
        debug_assert!(Self::fits(key));
        Self(
            ((key.x as u64) << 36)
                | (((key.z as u64) & 0x0fff_ffff) << 8)
                | (u64::from(key.level) << 1)
                | u64::from(split),
        )
    }

    fn key(self) -> TileKey {
        TileKey {
            x: (self.0 as i64 >> 36) as i32,
            // Move the sign of z to bit 31 before shifting it back.
            z: (self.0 >> 4) as i32 >> 4,
            level: (self.0 as u8) >> 1,
        }
    }

    fn split(self) -> bool {
        self.0 & 1 != 0
    }
}

// Look up a tile without knowing its split decision. Hash the original
// key to preserve the scheduler's iteration order.
impl PartialEq for Node {
    fn eq(&self, other: &Self) -> bool {
        self.0 >> 1 == other.0 >> 1
    }
}
impl Eq for Node {}
impl Hash for Node {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

/// A plan can be replaced before it ever sends a mesh job. Allocate
/// the shared owner only when the first batch needs one.
pub(super) enum Storage {
    Local(Nodes),
    Shared(Arc<Nodes>),
}

impl Default for Storage {
    fn default() -> Self {
        Self::Local(Nodes::default())
    }
}

impl std::ops::Deref for Storage {
    type Target = Nodes;

    fn deref(&self) -> &Nodes {
        match self {
            Self::Local(nodes) => nodes,
            Self::Shared(nodes) => nodes,
        }
    }
}

impl Storage {
    // Drop the allocation before building the next view when no jobs
    // still read this one. Its nodes remain available for split history.
    pub(super) fn reclaim(&mut self) {
        if let Self::Shared(owner) = self
            && let Some(nodes) = Arc::get_mut(owner)
        {
            *self = Self::Local(std::mem::take(nodes));
        }
    }

    pub(super) fn share(&mut self) -> Arc<Nodes> {
        match self {
            Self::Shared(owner) => owner.clone(),
            Self::Local(nodes) => {
                let owner = Arc::new(std::mem::take(nodes));
                *self = Self::Shared(owner.clone());
                owner
            }
        }
    }
}

// Tests can edit a synthetic plan after dispatch. The renderer always
// builds a new plan when its view changes.
#[cfg(test)]
impl std::ops::DerefMut for Storage {
    fn deref_mut(&mut self) -> &mut Nodes {
        match self {
            Self::Local(nodes) => nodes,
            Self::Shared(nodes) => Arc::make_mut(nodes),
        }
    }
}

#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
pub(super) struct Nodes {
    entries: FxHashSet<Node>,
    // First block, inclusive offsets of the last block and root level.
    // Synthetic plans without a root grid can still search every level.
    grid: Option<([i32; 2], [u32; 2], u8)>,
}

impl Nodes {
    pub(super) fn set_grid(&mut self, roots: &[TileKey]) {
        // Plan visits a rectangle of same-sized roots in row order.
        if let (Some(first), Some(last)) = (roots.first(), roots.last()) {
            let [x, _, z] = first.origin();
            let [u, _, w] = last.origin();
            let end = last.size() - 1;
            self.grid = Some((
                [x, z],
                [x.abs_diff(u + end), z.abs_diff(w + end)],
                first.level,
            ));
        }
    }

    pub(super) fn add(&mut self, key: TileKey, split: bool) -> bool {
        self.entries.insert(Node::new(key, split))
    }

    // A neighbour one chunk outside the world must miss, never wrap.
    pub(super) fn state(&self, key: &TileKey) -> Option<bool> {
        if !Node::fits(*key) {
            return None;
        }
        self.entries.get(&Node::new(*key, false)).map(|n| n.split())
    }

    pub(super) fn contains(&self, key: &TileKey) -> bool {
        self.state(key).is_some()
    }
    pub(super) fn split(&self, key: &TileKey) -> bool {
        self.state(key) == Some(true)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = TileKey> + '_ {
        self.entries.iter().map(|n| n.key())
    }

    pub(super) fn leaves(&self) -> impl Iterator<Item = TileKey> + '_ {
        self.entries.iter().filter(|n| !n.split()).map(|n| n.key())
    }

    /// A waiting leaf owns its full footprint. Inside a split node
    /// with no finer entry, the containing child is outside the plan.
    /// The second result is the width of the aligned region.
    pub(super) fn planned_region(&self, wx: i32, wz: i32) -> (bool, i32) {
        let top = if let Some(([x, z], [dx, dz], level)) = self.grid {
            // A negative offset wraps beyond the view. Both the offset
            // and the inclusive limit fit even across the signed extremes.
            if (wx.wrapping_sub(x) as u32 > dx) | (wz.wrapping_sub(z) as u32 > dz) {
                return (false, 16 << level);
            }
            level
        } else {
            MAX_LEVEL
        };
        let (mut x, mut z) = (wx >> 4, wz >> 4);
        for level in 0..=top {
            let key = TileKey { x, z, level };
            if let Some(node) = self.entries.get(&Node::new(key, false)) {
                return if node.split() {
                    (false, 8 << level)
                } else {
                    (true, 16 << level)
                };
            }
            x >>= 1;
            z >>= 1;
        }
        (false, 16 << top)
    }
}

#[cfg(test)]
impl Nodes {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
    pub(super) fn insert(&mut self, key: TileKey) {
        self.add(key, false);
    }
    pub(super) fn set_split(&mut self, key: TileKey, split: bool) {
        self.entries.replace(Node::new(key, split));
    }
    pub(super) fn remove(&mut self, key: &TileKey) {
        self.entries.remove(&Node::new(*key, false));
    }
    pub(super) fn extend(&mut self, keys: impl IntoIterator<Item = TileKey>) {
        for k in keys {
            self.insert(k);
        }
    }
    pub(super) fn retain(&mut self, keep: impl Fn(TileKey) -> bool) {
        self.entries.retain(|n| keep(n.key()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clipped_grid_keeps_its_last_block_but_not_missing_children() {
        for (wx, wz) in [(i32::MIN, i32::MAX), (i32::MAX, i32::MIN)] {
            let at = |level: u8| TileKey {
                x: wx >> (level + 4),
                z: wz >> (level + 4),
                level,
            };
            let mut nodes = Nodes::default();
            let root = at(MAX_LEVEL);
            nodes.set_grid(&[root]);
            nodes.insert(root);
            assert_eq!(nodes.planned_region(wx, wz), (true, root.size()));
            nodes.set_split(root, true);
            assert_eq!(nodes.planned_region(wx, wz), (false, root.size() / 2));
            nodes.insert(at(MAX_LEVEL - 1));
            assert_eq!(nodes.planned_region(wx, wz), (true, root.size() / 2));
            assert_eq!(
                nodes.planned_region(wx ^ (root.size() / 2), wz),
                (false, root.size() / 2)
            );
            assert_eq!(
                nodes.planned_region(wx, wz ^ (root.size() / 2)),
                (false, root.size() / 2)
            );
        }
    }

    #[test]
    fn a_leaf_and_its_wrapped_counterpart_stay_in_different_views() {
        for level in 0..=MAX_LEVEL {
            for (x, other) in [(i32::MAX, i32::MIN), (i32::MIN, i32::MAX)] {
                let at = |wx: i32| TileKey {
                    x: wx >> (level + 4),
                    z: 0,
                    level,
                };
                let mut nodes = Nodes::default();
                nodes.set_grid(&[at(x)]);
                nodes.insert(at(x));
                assert_eq!(nodes.planned_region(x, 0), (true, at(x).size()));
                assert_eq!(nodes.planned_region(other, 0), (false, at(x).size()));
                // A grid spanning the two extremes needs an unsigned offset.
                nodes.set_grid(&[at(i32::MIN), at(i32::MAX)]);
                nodes.insert(at(other));
                assert_eq!(nodes.planned_region(other, 0), (true, at(other).size()));
                assert_eq!(nodes.planned_region(x, 0), (true, at(x).size()));
            }
        }
    }

    #[test]
    fn coordinates_and_splits_survive_all_levels_without_aliases() {
        let mut nodes = Nodes::default();
        for level in 0..=MAX_LEVEL {
            let lo = i32::MIN >> (level + 4);
            let hi = i32::MAX >> (level + 4);
            for x in [lo, -1, 0, hi] {
                for z in [lo, -1, 0, hi] {
                    let key = TileKey { x, z, level };
                    let split = level > 0 && x != z;
                    assert_eq!(Node::new(key, split).key(), key);
                    assert!(nodes.add(key, split));
                    assert_eq!(nodes.state(&key), Some(split));
                }
            }
        }
        for x in [
            (i32::MIN >> 4) - 1,
            (i32::MAX >> 4) + 1,
            1 << 28,
            -(1 << 28),
        ] {
            assert_eq!(nodes.state(&TileKey { x, z: 0, level: 0 }), None);
            assert_eq!(
                nodes.state(&TileKey {
                    x: 0,
                    z: x,
                    level: 0
                }),
                None
            );
        }
        assert_eq!(
            nodes.state(&TileKey {
                x: 0,
                z: 0,
                level: 128
            }),
            None
        );
    }
}
