//! For a TNT box among bounded static shapes only the strip crossed
//! by each axis can clip that component. Keep the full swept box as
//! the membership test, from short landings to long diagonal flights.
use super::PrimedTnt;
use horizon_client::world::World;
use horizon_core::geometry::{Axis, COLLISION_EPSILON, Vec3, VoxelShape, border::BorderGeometry};
use horizon_core::position::BlockPos;
use horizon_world::block_collision::BlockCollisionRegistry;
use horizon_world::block_collision_scan::{FastOverlap, fast_box_overlap};

impl PrimedTnt {
    pub(super) fn strip_move(
        &self,
        world: &World,
        collision: &BlockCollisionRegistry<'_>,
        wanted: Vec3,
        border: Option<&BorderGeometry>,
    ) -> Option<Vec3> {
        // The caller already excluded entity obstacles, skipped moves and
        // colliding air. Leave unusual dimensions and extreme bounds alone.
        if !(1.0e-14..=16_384.0).contains(&wanted.length_squared())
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
        let mut below = 0;
        if border
            .is_some_and(|b| b.is_inside_close_to_border(self.position.x, self.position.z, whole))
            || horizon_client::block_contact::may_hold_near(world, lo, hi, |state| {
                if state == world.air {
                    return false;
                }
                if collision.has_context_rule(state) {
                    // LiquidCollision::shape returns empty for nonliving TNT.
                    // A resource pack may replace that answer for this context.
                    return collision.has_block_entity_shapes(state)
                        || !collision.registry().state(state).is_some_and(|s| {
                            matches!(s.name.as_str(), "minecraft:water" | "minecraft:lava")
                        })
                        || collision
                            .cached_shapes()
                            .context_collision_shape(
                                state,
                                horizon_world::collision_context::EntityContextKind::Other,
                            )
                            .is_some();
                }
                if !collision.may_collide(state) || collision.is_full_cube(state) {
                    return false;
                }
                let Ok(Some(shape)) = collision.cached_shapes().cached_shape(state) else {
                    return true;
                };
                // Keep joins far below the grid budget even if a partial shape
                // outside the strip touches the swept box on a boundary.
                if shape.sizes().into_iter().any(|d| d > 16) {
                    return true;
                }
                if collision.reaches_out(state) {
                    // A fence or wall can enter the strip from one block below.
                    // Leave moving pistons and other overhangs to the full scan.
                    let Ok(block) = collision.collision_block(state) else {
                        return true;
                    };
                    if block.moving_piston
                        || Axis::ALL.into_iter().any(|axis| {
                            shape.min(axis) < 0.0
                                || shape.max(axis) > if axis == Axis::Y { 2.0 } else { 1.0 }
                        })
                    {
                        return true;
                    }
                    below = 1;
                }
                false
            })
        {
            return None;
        }

        let mut moved = Vec3::ZERO;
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
                for y in (a[1] - below)..=b[1] {
                    for x in a[0]..=b[0] {
                        let state = world.block(x, y, z);
                        if state == world.air || !collision.may_collide(state) {
                            continue;
                        }
                        let at = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
                        amount = if collision.is_full_cube(state) {
                            if !whole.intersects_corners(at, at.add_vector(Vec3::new(1., 1., 1.))) {
                                continue;
                            }
                            VoxelShape::collide_block_at(
                                BlockPos::new(x, y, z),
                                axis,
                                start,
                                amount,
                            )
                        } else if collision.has_context_rule(state) {
                            // The only admitted contextual states are empty liquids.
                            continue;
                        } else {
                            let shape = collision.cached_shapes().cached_shape(state).ok()??;
                            if !shape
                                .bounds()
                                .is_some_and(|b| b.move_by(at).intersects(whole))
                            {
                                continue;
                            }
                            match fast_box_overlap(shape, at, whole) {
                                FastOverlap::Outside => continue,
                                FastOverlap::Boundary => return None,
                                FastOverlap::Inside => shape.moved(at).collide(axis, start, amount),
                            }
                        };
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
