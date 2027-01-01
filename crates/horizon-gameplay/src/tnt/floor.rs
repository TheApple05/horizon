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
#[derive(Clone, Default)]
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

    pub(super) fn slide(
        &mut self,
        t: &PrimedTnt,
        world: &World,
        collision: &BlockCollisionRegistry,
        facts: &BlockFacts,
        wanted: Vec3,
        border: Option<&BorderGeometry>,
    ) -> Option<Vec3> {
        let p = t.position;
        if !t.on_ground
            || world.client_chunk_window.is_some()
            || collision.may_collide(world.air)
            || t.size_answer.is_some()
            || !(p.x.abs() <= 31_000_000. && p.z.abs() <= 31_000_000.)
            || !(p.y.abs() <= 1_000_000. && p.y == p.y.floor())
            || !(-0.5..=-0.00001).contains(&wanted.y)
            || !(wanted.x.abs() <= 0.25 && wanted.z.abs() <= 0.25)
            || border.is_some_and(|b| {
                b.is_inside_close_to_border(p.x, p.z, t.bounds().expand_towards(wanted))
            })
        {
            return None;
        }
        let origin = BlockPos::new(p.x.floor() as i32 & !3, p.y as i32, p.z.floor() as i32 & !3);
        let state = self.surface(world, origin)?;
        // A non-integral coordinate almost on a boundary may have
        // indistinguishable squared distances to two block centers. Preserve
        // the original tie breaker there. Exact integers pick the higher cell.
        let near_tie = |v: f64| v != v.round() && (v - v.round()).abs() < COLLISION_EPSILON;
        (collision.is_full_cube(state)
            && !collision.has_context_rule(state)
            && !collision.reaches_out(state)
            && &*facts.get(state).name != "minecraft:slime_block"
            && !near_tie(p.x)
            && !near_tie(p.z)
            && !near_tie(p.x + wanted.x)
            && !near_tie(p.z + wanted.z))
        .then(|| {
            // Y clips to zero first. Horizontal movement is unobstructed,
            // but a nonempty collider list zeroes sub-epsilon components.
            let axis = |v: f64| if v.abs() < COLLISION_EPSILON { 0. } else { v };
            Vec3::new(axis(wanted.x), 0., axis(wanted.z))
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::chunk::Chunk;
    use std::sync::Arc;

    #[test]
    fn a_cached_floor_tracks_edits_and_column_replacement() {
        let mut world = World::new(BlockStateId(0), 0);
        let stone = BlockStateId(1);
        let mut chunk = Chunk::empty(0, 0);
        for z in 2..10 {
            for x in 2..10 {
                chunk.set(x, 63, z, stone.0);
            }
        }
        let key = (0, 0);
        let chunk = Arc::new(chunk);
        world.chunks.insert(key, chunk.clone());
        let tile = BlockPos::new(4, 64, 4);
        let mut floors = FlatFloors::default();
        assert_eq!(floors.surface(&world, tile), Some(stone));
        // A hole under the last body invalidates the whole tile.
        world.set(7, 63, 7, world.air).unwrap();
        assert_eq!(floors.surface(&world, tile), None);
        world.chunks.insert(key, chunk);
        assert_eq!(floors.surface(&world, tile), Some(stone));
        // A neighbouring shape could reach a body across the edge.
        world.set(9, 64, 4, BlockStateId(2)).unwrap();
        assert_eq!(floors.surface(&world, tile), None);
        world.chunks.remove(&key);
        assert_eq!(floors.surface(&world, tile), None);
    }
}
