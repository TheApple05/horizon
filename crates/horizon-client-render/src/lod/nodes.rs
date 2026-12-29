//! Planned tiles in one table. A node has exactly one split decision.
use super::{FxHashSet, MAX_LEVEL, TileKey};
use std::hash::{Hash, Hasher};

/// Each coordinate is a signed chunk index or coarser. The high 56 bits
/// hold x then z. The low byte holds the level and one split bit.
#[derive(Clone, Copy)]
struct Node(u64);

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

#[derive(Clone, Default)]
pub(super) struct Nodes {
    entries: FxHashSet<Node>,
    // Inclusive block bounds, so even the last block fits. Synthetic
    // plans without a root grid can still search every level.
    grid: Option<([i32; 4], u8)>,
}

impl Nodes {
    pub(super) fn set_grid(&mut self, roots: &[TileKey]) {
        // Plan visits a rectangle of same-sized roots in row order.
        if let (Some(first), Some(last)) = (roots.first(), roots.last()) {
            let [x, _, z] = first.origin();
            let [u, _, w] = last.origin();
            let end = last.size() - 1;
            self.grid = Some(([x, z, u + end, w + end], first.level));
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

    /// The finest planned tile here must be a leaf. Missing children
    /// outside the view do not turn a split parent into a leaf.
    pub(super) fn planned_leaf(&self, wx: i32, wz: i32) -> bool {
        let top = if let Some(([x, z, u, w], level)) = self.grid {
            if wx < x || wx > u || wz < z || wz > w {
                return false;
            }
            level
        } else {
            MAX_LEVEL
        };
        (0..=top)
            .find_map(|level| {
                let key = TileKey {
                    x: wx >> (level + 4),
                    z: wz >> (level + 4),
                    level,
                };
                self.entries.get(&Node::new(key, false))
            })
            .is_some_and(|n| !n.split())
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
            assert!(nodes.planned_leaf(wx, wz));
            nodes.set_split(root, true);
            assert!(!nodes.planned_leaf(wx, wz));
            nodes.insert(at(MAX_LEVEL - 1));
            assert!(nodes.planned_leaf(wx, wz));
            assert!(!nodes.planned_leaf(wx ^ (root.size() / 2), wz));
            assert!(!nodes.planned_leaf(wx, wz ^ (root.size() / 2)));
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
