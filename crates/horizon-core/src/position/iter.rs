//! Inclusive block boxes in vanilla's fixed and movement-dependent visit orders.
use super::BlockPos;
use crate::geometry::{Aabb, Axis, Vec3, floor_i32};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockIterationTooLarge;
impl std::fmt::Display for BlockIterationTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("block box exceeds the positive Java-int iteration domain")
    }
}
impl std::error::Error for BlockIterationTooLarge {}

/// Value iterator; each position is independent of later cursor updates.
///
/// Bounds are inclusive, including an AABB's floored maximum face. Boxes whose
/// true volume exceeds i32::MAX are rejected instead of reproducing Java's
/// overflowed counts. A caller can lazily limit a supported box with `take`.
#[derive(Clone, Debug)]
pub struct BlockBoxIter {
    point: [i32; 3],
    start: [i32; 3],
    end: [i32; 3],
    steps: [i32; 3],
    // Innermost axis first.
    axes: [Axis; 3],
    remaining: usize,
}
impl BlockBoxIter {
    fn new(
        a: BlockPos,
        b: BlockPos,
        direction: Option<Vec3>,
    ) -> Result<Self, BlockIterationTooLarge> {
        let a = [a.x, a.y, a.z];
        let b = [b.x, b.y, b.z];
        let min = std::array::from_fn::<_, 3, _>(|i| a[i].min(b[i]));
        let max = std::array::from_fn::<_, 3, _>(|i| a[i].max(b[i]));
        let sizes = std::array::from_fn::<_, 3, _>(|i| (max[i] as i64 - min[i] as i64 + 1) as u64);
        let count = sizes
            .into_iter()
            .try_fold(1u64, |total, size| {
                total.checked_mul(size).filter(|v| *v <= i32::MAX as u64)
            })
            .ok_or(BlockIterationTooLarge)?;
        let mut start = min;
        let mut steps = [1; 3];
        let axes = if let Some(direction) = direction {
            for axis in Axis::ALL {
                let i = axis as usize;
                // NaN takes the negative direction in Java's dcmpl branch.
                let forward = direction.component(axis) >= 0.0;
                if !forward {
                    start[i] = max[i];
                    steps[i] = -1;
                }
            }
            let [first, second, third] = direction.step_order();
            [third, second, first]
        } else {
            [Axis::X, Axis::Y, Axis::Z]
        };
        let end = std::array::from_fn(|i| if steps[i] > 0 { max[i] } else { min[i] });
        Ok(Self {
            point: start,
            start,
            end,
            steps,
            axes,
            remaining: count as usize,
        })
    }
}
impl Iterator for BlockBoxIter {
    type Item = BlockPos;
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        let [x, y, z] = self.point;
        self.remaining -= 1;
        // Carry to the next axis only at the end of this row or plane.
        // The final cell never needs to step beyond its endpoint.
        if self.remaining != 0 {
            for axis in self.axes {
                let i = axis as usize;
                if self.point[i] != self.end[i] {
                    self.point[i] = self.point[i].wrapping_add(self.steps[i]);
                    break;
                }
                self.point[i] = self.start[i];
            }
        }
        Some(BlockPos::new(x, y, z))
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}
impl ExactSizeIterator for BlockBoxIter {}
impl std::iter::FusedIterator for BlockBoxIter {}

impl BlockPos {
    #[inline]
    pub fn containing(point: Vec3) -> Self {
        Self::new(floor_i32(point.x), floor_i32(point.y), floor_i32(point.z))
    }
    pub fn between_closed(a: Self, b: Self) -> Result<BlockBoxIter, BlockIterationTooLarge> {
        BlockBoxIter::new(a, b, None)
    }
    pub fn between_closed_box(b: Aabb) -> Result<BlockBoxIter, BlockIterationTooLarge> {
        Self::between_closed(
            Self::containing(b.min_position()),
            Self::containing(b.max_position()),
        )
    }
    pub fn between_corners_in_direction(
        a: Self,
        b: Self,
        direction: Vec3,
    ) -> Result<BlockBoxIter, BlockIterationTooLarge> {
        BlockBoxIter::new(a, b, Some(direction))
    }
    pub fn between_box_corners_in_direction(
        b: Aabb,
        direction: Vec3,
    ) -> Result<BlockBoxIter, BlockIterationTooLarge> {
        Self::between_corners_in_direction(
            Self::containing(b.min_position()),
            Self::containing(b.max_position()),
            direction,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn carries_in_movement_order_at_integer_edges() {
        let a = BlockPos::new(i32::MAX, -1, i32::MIN);
        let b = BlockPos::new(i32::MAX - 1, 1, i32::MIN + 3);
        for x in [-3.0, 0.0, 2.0] {
            for y in [-1.0, 0.0, 1.0] {
                for z in [-2.0, 0.0, 3.0] {
                    let d = Vec3::new(x, y, z);
                    let mut cells = BlockPos::between_corners_in_direction(a, b, d).unwrap();
                    let [outer, middle, inner] = d.step_order();
                    let mut expected: Vec<_> = BlockPos::between_closed(a, b).unwrap().collect();
                    let coordinate = |p: &BlockPos, axis: Axis| {
                        let v = [p.x, p.y, p.z][axis as usize];
                        if d.component(axis) < 0.0 { !v } else { v }
                    };
                    expected
                        .sort_by_key(|p| [outer, middle, inner].map(|axis| coordinate(p, axis)));
                    assert_eq!(expected.len(), 24);
                    for (i, p) in expected.into_iter().enumerate() {
                        assert_eq!(cells.len(), 24 - i);
                        assert_eq!(cells.clone().next(), Some(p));
                        assert_eq!(cells.next(), Some(p));
                    }
                    assert_eq!(cells.len(), 0);
                    assert_eq!(cells.next(), None);
                    assert_eq!(cells.next(), None);
                }
            }
        }
    }

    #[test]
    fn ordering_inclusive_faces_and_value_independence() {
        let a = BlockPos::new(-1, 0, 0);
        let b = BlockPos::new(0, 1, 0);
        assert_eq!(
            BlockPos::between_closed(b, a).unwrap().collect::<Vec<_>>(),
            vec![a, BlockPos::new(0, 0, 0), BlockPos::new(-1, 1, 0), b]
        );
        assert_eq!(
            BlockPos::between_corners_in_direction(a, b, Vec3::new(-1.0, 0.0, 0.0))
                .unwrap()
                .collect::<Vec<_>>(),
            vec![BlockPos::new(0, 0, 0), a, b, BlockPos::new(-1, 1, 0)]
        );
        assert_eq!(
            BlockPos::between_closed_box(Aabb::unit_cube(Vec3::ZERO))
                .unwrap()
                .len(),
            8
        );
        assert_eq!(
            BlockPos::between_closed(BlockPos::new(i32::MIN, 0, 0), BlockPos::new(i32::MAX, 0, 0))
                .unwrap_err(),
            BlockIterationTooLarge
        );
    }
}
