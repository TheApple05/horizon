//! Spatial addresses for one declared source extent. Camera distance limits
//! what is rendered, never which blocks the index must account for.
use super::{MAX_LEVEL, Plan, TileKey};

/// A snapshot of planned leaves, without sampled data or a claim of readiness.
/// Bounds are half-open horizontal block coordinates [x0, z0, x1, z1).
pub struct WorldIndex {
    bounds: [i32; 4],
    leaves: Vec<TileKey>,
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
        if plan.split.contains(&key) || plan.should_split(key, detail, reduced, false) {
            for child in key.children() {
                self.visit(child, plan, detail, reduced);
            }
        } else {
            self.leaves.push(key);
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
            self.leaves.binary_search(&key).ok().map(|_| key)
        })
    }

    /// Stable tile order and the exact part of each tile within the source.
    pub fn tiles(&self) -> impl ExactSizeIterator<Item = (TileKey, [i32; 4])> + '_ {
        let [x0, z0, x1, z1] = self.bounds;
        self.leaves.iter().map(move |&key| {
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
