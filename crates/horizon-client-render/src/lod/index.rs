//! Spatial addresses for one declared source extent. Camera distance limits
//! what is rendered, never which blocks the index must account for.
use super::{MAX_LEVEL, Plan, Split, TileKey};

/// A signed x in the upper 32 bits, a biased z in the next 24 and the
/// level in the last byte. Integer sorting preserves TileKey's (x, z,
/// level) order, including tiles on either side of the origin.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
struct Address(i64);

impl Address {
    const BIAS: i32 = 1 << 23;

    // Only tiles intersecting the validated extent have addresses.
    fn new(key: TileKey) -> Self {
        debug_assert!((-Self::BIAS..Self::BIAS).contains(&key.z));
        Self((i64::from(key.x) << 32) | (i64::from(key.z + Self::BIAS) << 8) | i64::from(key.level))
    }

    fn key(self) -> TileKey {
        TileKey {
            x: (self.0 >> 32) as i32,
            z: ((self.0 as u32) >> 8) as i32 - Self::BIAS,
            level: self.0 as u8,
        }
    }
}

const _: () = assert!(Address::BIAS * 16 >= 30_000_000);

/// A snapshot of planned leaves, without sampled data or a claim of readiness.
/// Bounds are half-open horizontal block coordinates [x0, z0, x1, z1).
pub struct WorldIndex {
    bounds: [i32; 4],
    leaves: Vec<Address>,
}

impl WorldIndex {
    pub(super) fn new(plan: &Plan, detail: i32, reduced: bool, bounds: [i32; 4]) -> Option<Self> {
        let [x0, z0, x1, z1] = bounds;
        // Legal horizontal block coordinates, independent of the moving border.
        if x0 >= x1 || z0 >= z1 || x0.min(z0) < -30_000_000 || x1.max(z1) > 30_000_000 {
            return None;
        }
        let mut index = Self {
            bounds,
            leaves: Vec::new(),
        };
        let size = 16 << MAX_LEVEL;
        for z in z0.div_euclid(size)..=(z1 - 1).div_euclid(size) {
            for x in x0.div_euclid(size)..=(x1 - 1).div_euclid(size) {
                index.visit(
                    TileKey {
                        x,
                        z,
                        level: MAX_LEVEL,
                    },
                    plan,
                    detail,
                    reduced,
                );
            }
        }
        index.leaves.sort_unstable();
        Some(index)
    }

    fn visit(&mut self, key: TileKey, plan: &Plan, detail: i32, reduced: bool) {
        if !key.overlaps(self.bounds) {
            return;
        }
        // Retain splits held by the view's hysteresis. Beyond it, apply
        // the same detail, elevation and zoom tests with no distance cutoff.
        if key.level > 0
            && (plan.split_band(key, i64::from(key.distance(plan.camera)), detail, reduced)
                == Split::Enter
                || plan.split.contains(&key))
        {
            for child in key.children() {
                self.visit(child, plan, detail, reduced);
            }
        } else {
            self.leaves.push(Address::new(key));
        }
    }

    pub fn len(&self) -> usize {
        self.leaves.len()
    }

    pub fn is_empty(&self) -> bool {
        self.leaves.is_empty()
    }

    /// The sole leaf owning a block, including the clipped edge tiles.
    pub fn owner(&self, [x, z]: [i32; 2]) -> Option<TileKey> {
        let [x0, z0, x1, z1] = self.bounds;
        if !(x0..x1).contains(&x) || !(z0..z1).contains(&z) {
            return None;
        }
        (0..=MAX_LEVEL).find_map(|level| {
            let size = 16 << level;
            let key = TileKey {
                x: x.div_euclid(size),
                z: z.div_euclid(size),
                level,
            };
            self.leaves
                .binary_search(&Address::new(key))
                .ok()
                .map(|_| key)
        })
    }

    /// Stable tile order and the exact part of each tile within the source.
    pub fn tiles(&self) -> impl ExactSizeIterator<Item = (TileKey, [i32; 4])> + '_ {
        let [x0, z0, x1, z1] = self.bounds;
        self.leaves.iter().map(move |address| {
            let key = address.key();
            let [x, _, z] = key.origin();
            let size = key.size();
            (
                key,
                [x.max(x0), z.max(z0), (x + size).min(x1), (z + size).min(z1)],
            )
        })
    }

    /// Sum of planned horizontal block positions across the clipped leaves.
    pub fn area(&self) -> u64 {
        self.tiles()
            .map(|(_, [x0, z0, x1, z1])| (x1 - x0) as u64 * (z1 - z0) as u64)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lod::{MAX_CHUNKS, ZoomAim};
    use std::collections::BTreeMap;

    #[test]
    fn world_addresses_preserve_signed_tile_order_and_every_level() {
        assert_eq!(std::mem::size_of::<Address>(), 8);
        let mut keys = Vec::new();
        for level in 0..=MAX_LEVEL {
            let width = 16 << level;
            for x in [-30_000_000i32, -17, -1, 0, 16, 29_999_999] {
                for z in [-30_000_000i32, -16, -1, 0, 17, 29_999_999] {
                    keys.push(TileKey {
                        x: x.div_euclid(width),
                        z: z.div_euclid(width),
                        level,
                    });
                }
            }
        }
        let mut packed: Vec<_> = keys.iter().copied().map(Address::new).collect();
        keys.sort_unstable();
        packed.sort_unstable();
        assert!(packed.into_iter().map(Address::key).eq(keys));
    }

    // Independent rectangle sweep. Equal-area gaps and overlaps cancel in
    // a sum of tile areas, but produce distinct multiplicities here.
    fn audit(bounds: [i32; 4], boxes: impl IntoIterator<Item = [i32; 4]>) -> (i64, i64) {
        let [x0, z0, x1, z1] = bounds;
        let mut events = Vec::new();
        for [l, b, r, t] in boxes {
            let (l, b, r, t) = (l.max(x0), b.max(z0), r.min(x1), t.min(z1));
            if l < r && b < t {
                events.extend([(l, b, t, 1), (r, b, t, -1)]);
            }
        }
        events.sort_unstable();
        let mut endpoints = BTreeMap::<i32, i32>::new();
        let (mut last, mut covered, mut multiple) = (x0, 0, 0);
        for (x, b, t, change) in events {
            if x != last {
                let (mut prev, mut depth) = (z0, 0);
                for (&z, &delta) in &endpoints {
                    let area = i64::from(x - last) * i64::from(z - prev);
                    if depth > 0 {
                        covered += area;
                    }
                    if depth > 1 {
                        multiple += area;
                    }
                    depth += delta;
                    prev = z;
                }
                assert_eq!(depth, 0);
                last = x;
            }
            for (z, delta) in [(b, change), (t, -change)] {
                let value = endpoints.entry(z).or_default();
                *value += delta;
                if *value == 0 {
                    endpoints.remove(&z);
                }
            }
        }
        assert!(endpoints.is_empty());
        (i64::from(x1 - x0) * i64::from(z1 - z0) - covered, multiple)
    }

    #[test]
    fn square_coverage_is_independent_of_the_view_circle() {
        assert_eq!(audit([0, 0, 2, 2], [[0, 0, 1, 2]; 2]), (2, 2));
        const EDGE: i32 = 29_999_984;
        const BOUNDS: [i32; 4] = [-EDGE, -EDGE, EDGE, EDGE];
        for x in [4 - EDGE, 0, EDGE - 4] {
            for z in [4 - EDGE, 0, EDGE - 4] {
                let plan = Plan::new([x, z], 12, MAX_CHUNKS);
                let view = plan.nodes.difference(&plan.split).map(|key| {
                    let [l, _, b] = key.origin();
                    [l, b, l + key.size(), b + key.size()]
                });
                let (missing, multiple) = audit(BOUNDS, view);
                assert_eq!(multiple, 0);
                assert_eq!(missing > 0, x != 0 && z != 0, "view at {x},{z}");
                let map = WorldIndex::new(&plan, 12, false, BOUNDS).unwrap();
                assert_eq!(audit(BOUNDS, map.tiles().map(|(_, r)| r)), (0, 0));
                assert_eq!(map.area(), (2 * EDGE as u64).pow(2));
                assert!(map.owner([-x, -z]).is_some());
            }
        }
    }

    #[test]
    fn an_index_keeps_a_split_that_only_the_previous_view_requested() {
        let bounds = [0, 0, 64, 64];
        let tile = TileKey {
            x: 0,
            z: 0,
            level: 2,
        };
        // This tile splits inside eight widths. The camera just moved
        // beyond that threshold but is still short of ten widths.
        let old = Plan::new([-500, 32], 2, 128);
        let moved = Plan::with_previous([-540, 32], 2, 128, &old, 0, false, None);
        let fresh = Plan::new([-540, 32], 2, 128);
        assert!(old.split.contains(&tile) && moved.split.contains(&tile));
        assert!(!fresh.split.contains(&tile));
        let map = WorldIndex::new(&moved, 2, false, bounds).unwrap();
        let cold = WorldIndex::new(&fresh, 2, false, bounds).unwrap();
        let near = Plan::new([31, 31], 2, 128);
        let fine = WorldIndex::new(&near, 2, false, bounds).unwrap();
        assert_eq!((map.len(), cold.len(), fine.len()), (4, 1, 16));
        for x in [0, 31, 32, 63] {
            for z in [0, 31, 32, 63] {
                let child = TileKey {
                    x: x / 32,
                    z: z / 32,
                    level: 1,
                };
                assert_eq!(map.owner([x, z]), Some(child));
                assert_eq!(cold.owner([x, z]), Some(tile));
                assert_eq!(fine.owner([x, z]).unwrap().level, 0);
            }
        }
    }

    #[test]
    fn clipped_tiles_cover_shifted_extents_with_history_elevation_and_zoom() {
        let previous = Plan::new([-16, 16], 12, 256);
        let aim = ZoomAim::new(15., 7., 10.);
        let plan = Plan::with_previous([1, -3], 12, 128, &previous, 352, true, aim);
        for bounds in [
            [-1071, -512, 139, 513],
            [-15, -16, 0, 0],
            [201, 23, 202, 24],
            [-30_000_000, 17, -29_995_720, 30_000_000],
        ] {
            let map = WorldIndex::new(&plan, 12, true, bounds).unwrap();
            assert_eq!(audit(bounds, map.tiles().map(|(_, r)| r)), (0, 0));
            for (key, [l, b, r, t]) in map.tiles() {
                assert!(l < r && b < t);
                assert_eq!(map.owner([l, b]), Some(key));
                assert_eq!(map.owner([r - 1, t - 1]), Some(key));
            }
            assert_eq!(map.owner([bounds[2], bounds[1]]), None);
            assert_eq!(map.owner([bounds[0], bounds[3]]), None);
        }
        for bad in [[1, 0, 1, 2], [0, 10, 20, 9], [i32::MIN, 0, 1, i32::MAX]] {
            assert!(WorldIndex::new(&plan, 12, false, bad).is_none());
        }
    }
}
