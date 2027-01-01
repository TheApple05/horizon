//! Fast diagonal TNT moves can cover thousands of blocks in their bounding box.
//! For unit cubes, only the strip swept along each successive axis can stop it.
use super::PrimedTnt;
use horizon_client::{block_contact, world::World};
use horizon_core::geometry::{Aabb, COLLISION_EPSILON, Vec3, VoxelShape, border::BorderGeometry};
use horizon_world::block_collision::BlockCollisionRegistry;

impl PrimedTnt {
    pub(super) fn strip_move(
        &self,
        world: &World,
        collision: &BlockCollisionRegistry,
        wanted: Vec3,
        border: Option<&BorderGeometry>,
    ) -> Option<Vec3> {
        // Leave short moves, unusual dimensions and extreme bounds to the normal scan.
        if !(16.0..=16_384.0).contains(&wanted.length_squared())
            || self.size_answer.is_some()
            || !self
                .position
                .components()
                .into_iter()
                .all(|v| v.abs() <= 31_000_000.0)
            || collision.may_collide(world.air)
        {
            return None;
        }
        let bounds = self.bounds();
        let whole = bounds.expand_towards(wanted);
        if border
            .is_some_and(|b| b.is_inside_close_to_border(self.position.x, self.position.z, whole))
        {
            return None;
        }
        // Include the scan's outer cells. Even one possible partial, dynamic or
        // contextual shape anywhere in those sections requires the original walk.
        let (lo, hi) = block_contact::cells(whole, -1.01);
        let mut has_cubes = false;
        if block_contact::may_hold_near(world, lo, hi, |state| {
            if !collision.may_collide(state) {
                return false;
            }
            has_cubes = true;
            !collision.is_full_cube(state)
        }) {
            return None;
        }
        if !has_cubes {
            return Some(wanted);
        }
        clip_cubes(bounds, wanted, |x, y, z| {
            collision.is_full_cube(world.block(x, y, z))
        })
    }
}

fn clip_cubes(bounds: Aabb, wanted: Vec3, is_cube: impl Fn(i32, i32, i32) -> bool) -> Option<Vec3> {
    // A nonempty collider list can zero tiny components and change negative zero.
    if wanted
        .components()
        .into_iter()
        .any(|v| v.abs() < COLLISION_EPSILON && v.to_bits() != 0)
    {
        return None;
    }
    let whole = bounds.expand_towards(wanted);
    let block = VoxelShape::block();
    let mut moved = Vec3::ZERO;
    for axis in wanted.step_order() {
        let mut amount = wanted.component(axis);
        if amount == 0.0 {
            continue;
        }
        let start = bounds.move_by(moved);
        let strip = start.expand_towards(Vec3::ZERO.with_component(axis, amount));
        let (a, b) = block_contact::cells(strip, -1.0e-6);
        // Same order, sweep membership and world-space faces as BlockCollisionScan.
        'cells: for z in a[2]..=b[2] {
            for y in a[1]..=b[1] {
                for x in a[0]..=b[0] {
                    if !is_cube(x, y, z) {
                        continue;
                    }
                    let at = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
                    if !whole.intersects_corners(at, at.add_vector(Vec3::new(1., 1., 1.))) {
                        continue;
                    }
                    amount = block.moved(at).collide(axis, start, amount);
                    if amount.to_bits() == 0 {
                        break 'cells;
                    }
                    // collide_all rounds a tiny remainder to zero only when
                    // another collider follows, possibly outside this strip.
                    if amount.abs() < COLLISION_EPSILON {
                        return None;
                    }
                }
            }
        }
        moved = moved.with_component(axis, amount);
    }
    Some(moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::geometry::resolve_shape_movement;

    #[test]
    fn diagonal_strips_match_all_cubes_in_the_sweep() {
        let cells = [
            [0, -1, 0],
            [-4, 0, 0],
            [3, 0, 0],
            [0, 3, 0],
            [1, 1, 2],
            [2, 0, 4],
            [0, 0, 5],
            [-3, 0, 6],
            [-3, 0, 7],
        ];
        for x0 in [-29_999_950, 0, 29_999_950] {
            let size = PrimedTnt::SIZE;
            let min = Vec3::new(f64::from(x0) + 0.5 - size / 2.0, 0.0, 0.5 - size / 2.0);
            let body = Aabb::new(min, min.add_vector(Vec3::new(size, size, size)));
            let cubes = cells.map(|[x, y, z]| {
                VoxelShape::block().moved(Vec3::new(f64::from(x0 + x), f64::from(y), f64::from(z)))
            });
            for wanted in [
                Vec3::new(12., -10., 12.),
                Vec3::new(-12., -10., 8.),
                Vec3::new(9., -1., 12.),
                Vec3::new(-23.386, -15.089, -35.274),
                Vec3::new(7., 11., 6.),
                Vec3::new(0., -19., 0.),
            ] {
                let whole = body.expand_towards(wanted);
                let all: Vec<_> = cubes
                    .iter()
                    .filter(|c| c.bounds().unwrap().intersects(whole))
                    .collect();
                let moved = clip_cubes(body, wanted, |x, y, z| cells.contains(&[x - x0, y, z]));
                assert_eq!(moved.unwrap(), resolve_shape_movement(wanted, body, &all));
            }
        }
    }
}
