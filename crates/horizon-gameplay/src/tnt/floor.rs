//! A short slide with a vanilla-size body resting on a plane of full cubes.
//! Support after a landing is checked separately from the movement sweep.
use super::PrimedTnt;
use horizon_client::{blocks::BlockFacts, world::World};
use horizon_core::{
    geometry::{COLLISION_EPSILON, Vec3, border::BorderGeometry},
    position::BlockPos,
};
use horizon_world::{block_collision::BlockCollisionRegistry, registry::BlockStateId};

/// Reuse only the identities of blocks, within one ordered pass. A write,
/// unload or replacement anywhere invalidates the proof. Shape, block
/// properties, fluid and world border decisions belong to the current move.
#[derive(Default)]
pub struct FlatFloors {
    tiles: Vec<Option<Tile>>,
}

#[derive(Clone, Copy)]
struct Tile {
    cursor: (u64, u64),
    origin: BlockPos,
    air: BlockStateId,
    surface: Option<BlockStateId>,
}

impl FlatFloors {
    fn surface(&mut self, world: &World, origin: BlockPos) -> Option<BlockStateId> {
        // Bounded even on scattered TNT. The low X/Z bits cover a
        // 128-by-128 platform before recycling a slot at the same height.
        let x = (origin.x >> 2) & 31;
        let z = (origin.z >> 2) & 31;
        let index = (x + z * 32) as usize;
        if self.tiles.is_empty() {
            self.tiles.resize(1024, None);
        }
        let cursor = world.chunks.touch_cursor();
        if let Some(tile) = self.tiles[index]
            && tile.cursor == cursor
            && tile.origin == origin
            && tile.air == world.air
        {
            return tile.surface;
        }
        let surface = plane(world, origin);
        self.tiles[index] = Some(Tile {
            cursor,
            origin,
            air: world.air,
            surface,
        });
        surface
    }

    pub(super) fn supports(
        &mut self,
        t: &PrimedTnt,
        world: &World,
        collision: &BlockCollisionRegistry<'_>,
        facts: &BlockFacts,
        wanted: Vec3,
        border: Option<&BorderGeometry>,
    ) -> bool {
        let p = t.position;
        if !t.on_ground
            || t.size_answer.is_some()
            || !(p.x.abs() <= 31_000_000. && p.z.abs() <= 31_000_000.)
            || !(p.y.abs() <= 1_000_000. && p.y == p.y.floor())
            || !(-0.5..=-0.00001).contains(&wanted.y)
            || !(wanted.x.abs() <= 0.25 && wanted.z.abs() <= 0.25)
            || border.is_some_and(|b| {
                b.is_inside_close_to_border(p.x, p.z, t.bounds().expand_towards(wanted))
            })
        {
            return false;
        }
        let origin = BlockPos::new(p.x.floor() as i32 & !3, p.y as i32, p.z.floor() as i32 & !3);
        let Some(state) = self.surface(world, origin) else {
            return false;
        };
        // A non-integral coordinate almost on a boundary may have
        // indistinguishable squared distances to two block centers. Preserve
        // the original tie breaker there. Exact integers pick the higher cell.
        let near_tie = |v: f64| v != v.round() && (v - v.round()).abs() < COLLISION_EPSILON;
        collision.is_full_cube(state)
            && !collision.has_context_rule(state)
            && !collision.reaches_out(state)
            && &*facts.get(state).name != "minecraft:slime_block"
            && !near_tie(p.x)
            && !near_tie(p.z)
            && !near_tie(p.x + wanted.x)
            && !near_tie(p.z + wanted.z)
    }
}

fn plane(world: &World, origin: BlockPos) -> Option<BlockStateId> {
    let y = origin.y;
    let state = world.block(origin.x, y - 1, origin.z);
    if state == world.air {
        return None;
    }
    // The 4x4 tile, plus 0.49 of body, at most 0.25 of slide and a
    // whole cell for shapes reaching out of neighbouring blocks. Check
    // the layer below the support for moving pistons too.
    for z in origin.z - 2..origin.z + 6 {
        for x in origin.x - 2..origin.x + 6 {
            if world.block(x, y, z) != world.air
                || world.block(x, y + 1, z) != world.air
                || world.block(x, y - 1, z) != state
            {
                return None;
            }
            let below = world.block(x, y - 2, z);
            if below != state && below != world.air {
                return None;
            }
        }
    }
    Some(state)
}

impl PrimedTnt {
    /// At integer feet height the two nearest block centers are just above
    /// and below the feet. A full cube below intersects the footprint. If
    /// the upper cell is always empty, nothing else can beat the lower one.
    /// Keep the ordered scan at x/z ties (including rounding), on custom
    /// bodies and whenever a powder snow query can invoke a listener.
    pub(super) fn center_support(
        &self,
        world: &World,
        collision: &BlockCollisionRegistry<'_>,
    ) -> Option<BlockPos> {
        let p = self.position;
        let inside = |v: f64| v.abs() <= 31_000_000. && (v - v.round()).abs() >= COLLISION_EPSILON;
        if self.size_answer.is_some()
            || !(p.y.abs() <= 1_000_000. && p.y == p.y.floor() && inside(p.x) && inside(p.z))
            || mod_api::__private::has_scoped_hook(mod_api::HookId::PowderSnowWalkable)
            || mod_api::__private::listened(mod_api::HookId::PowderSnowWalkable)
        {
            return None;
        }
        let (x, y, z) = (p.x.floor() as i32, p.y as i32, p.z.floor() as i32);
        let chunk = world.chunks.get(&(x >> 4, z >> 4))?;
        let below = chunk.block(x, y - 1, z);
        (collision.is_full_cube(below)
            && !collision.has_context_rule(below)
            && !collision.may_collide(chunk.block(x, y, z)))
        .then_some(BlockPos::new(x, y - 1, z))
    }

    /// Y is resolved first to zero. No horizontal face above it can
    /// clip a move. A nonempty collider list still zeroes sub-epsilon
    /// components, even when none of its shapes can clip that axis.
    pub(super) fn slide(
        &mut self,
        world: &World,
        wanted: Vec3,
        blocks: &horizon_world::movement_properties::BoundMovementProperties,
        context: &horizon_world::native_load_context::LoopContext,
    ) -> Option<f64> {
        let resolve = |v: f64| if v.abs() < COLLISION_EPSILON { 0.0 } else { v };
        let moved = Vec3::new(resolve(wanted.x), 0., resolve(wanted.z));
        if horizon_client::entities::move_applies(wanted, moved) {
            self.position = self.position.add_vector(moved);
        }
        let p = self.position;
        self.on_ground = true;
        self.support.supporting_block = Some(BlockPos::new(
            p.x.floor() as i32,
            p.y as i32 - 1,
            p.z.floor() as i32,
        ));
        self.support.on_ground_no_blocks = false;
        let landed = self.check_fall_damage(0.0);
        if moved.x != wanted.x {
            self.velocity.x = 0.;
        }
        if moved.z != wanted.z {
            self.velocity.z = 0.;
        }
        self.velocity.y = 0.;
        self.apply_speed(world, blocks, context);
        self.drag_and_burn();
        if self.fuse > 0 {
            self.in_water = false;
        }
        landed
    }
}
