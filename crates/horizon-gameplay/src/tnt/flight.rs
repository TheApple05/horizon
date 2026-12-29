//! Large diagonal steps can sweep thousands of cells. For an ordinary box
//! among static unit cubes only the narrow strip crossed by each axis can
//! clip that component. Keep the original swept box as the membership test.
use super::PrimedTnt;
use horizon_client::world::World;
use horizon_core::geometry::{COLLISION_EPSILON, Vec3, VoxelShape, border::BorderGeometry};
use horizon_world::block_collision::BlockCollisionRegistry;

impl PrimedTnt {
    pub(super) fn cube_move(
        &self,
        world: &World,
        collision: &BlockCollisionRegistry<'_>,
        wanted: Vec3,
        border: Option<&BorderGeometry>,
    ) -> Option<Vec3> {
        // The caller already excluded entity obstacles, skipped moves and
        // colliding air. Leave unusual dimensions and extreme bounds alone.
        if !(64.0..=16_384.0).contains(&wanted.length_squared())
            || self.size_answer.is_some()
            || !self
                .position
                .components()
                .into_iter()
                .all(|v| v.abs() <= 31_000_000.0)
            || wanted
                .components()
                .into_iter()
                .any(|v| v.abs() < COLLISION_EPSILON && v.to_bits() != 0)
        {
            return None;
        }
        let bounds = self.bounds();
        let whole = bounds.expand_towards(wanted);
        let (lo, hi) = horizon_client::block_contact::cells(whole, -1.01);
        if border
            .is_some_and(|b| b.is_inside_close_to_border(self.position.x, self.position.z, whole))
            || horizon_client::block_contact::may_hold_near(world, lo, hi, |state| {
                state != world.air
                    && (collision.has_context_rule(state)
                        || collision.reaches_out(state)
                        || (collision.may_collide(state) && !collision.is_full_cube(state)))
            })
        {
            return None;
        }

        let mut moved = Vec3::ZERO;
        let cube = VoxelShape::block();
        for axis in wanted.step_order() {
            let mut amount = wanted.component(axis);
            if amount == 0.0 {
                continue;
            }
            let start = bounds.move_by(moved);
            let strip = start.expand_towards(Vec3::ZERO.with_component(axis, amount));
            let (a, b) = horizon_client::block_contact::cells(strip, -1.0e-6);
            // Same Z/Y/X order and shape translation as BlockCollisionScan.
            'cells: for z in a[2]..=b[2] {
                for y in a[1]..=b[1] {
                    for x in a[0]..=b[0] {
                        let state = world.block(x, y, z);
                        if state == world.air || !collision.may_collide(state) {
                            continue;
                        }
                        let at = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
                        if !whole.intersects_corners(at, at.add_vector(Vec3::new(1., 1., 1.))) {
                            continue;
                        }
                        amount = cube.moved(at).collide(axis, start, amount);
                        if amount.to_bits() == 0 {
                            break 'cells;
                        }
                        // collide_all rounds a sub-epsilon remainder to zero
                        // only when another collider follows, even off-strip.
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
}
