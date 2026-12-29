//! The sections touched by an ordinary power-four blast. Take the views
//! before damage so even a nested explosion cannot change the ray inputs.
use super::{BlockStateId, Fluid, World};
use horizon_client::{
    blocks::BlockFacts,
    chunk::{self, Section},
};
use std::sync::Arc;

/// None for air, otherwise the floor set by the block's fluid.
#[inline]
pub(super) fn fluid_floor(facts: &BlockFacts, state: BlockStateId, fluid: Fluid) -> Option<f32> {
    if fluid != Fluid::None {
        Some(100.0)
    } else if state == facts.air || facts.is_air(state) {
        None
    } else {
        Some(0.0)
    }
}

pub(super) struct Snapshot {
    sections: [Option<Arc<Section>>; 8],
    occupied: u32,
    bottom: i32,
}

// The walk is at most 15 cells across: along each axis two adjacent
// sections are distinguished by the low bit of their section number.
fn index(x: i32, y: i32, z: i32) -> usize {
    ((x & 16) >> 4 | (z & 16) >> 3 | (y & 16) >> 2) as usize
}

impl Snapshot {
    pub(super) fn take(world: &World, lo: [i32; 3], hi: [i32; 3], occupied: u32) -> Option<Self> {
        debug_assert!((0..3).all(|k| hi[k] - lo[k] == 14));
        let mut sections = std::array::from_fn(|_| None);
        for cx in lo[0] >> 4..=hi[0] >> 4 {
            for cz in lo[2] >> 4..=hi[2] >> 4 {
                let Some(chunk) = world.chunks.get_chunk(cx, cz) else {
                    continue;
                };
                for cy in lo[1] >> 4..=hi[1] >> 4 {
                    let section = chunk.section_index(cy << 4)?;
                    sections[index(cx << 4, cy << 4, cz << 4)] =
                        Some(Arc::clone(&chunk.sections[section]));
                }
            }
        }
        Some(Self {
            sections,
            occupied,
            bottom: lo[1],
        })
    }

    /// Used only when the calculator and block resistance callbacks are absent.
    #[inline]
    pub(super) fn cost(&self, facts: &BlockFacts, [x, y, z]: [i32; 3]) -> f32 {
        if self.occupied & (1 << (y - self.bottom)) == 0 {
            return 0.0;
        }
        let Some(section) = &self.sections[index(x, y, z)] else {
            // The caller established that a missing column reads as ordinary air.
            return 0.0;
        };
        let state = BlockStateId(section.get(chunk::index(x, y, z)));
        if state == facts.air {
            return 0.0;
        }
        let f = facts.get(state);
        fluid_floor(facts, state, f.fluid)
            .map_or(0.0, |water| (f.explosion_resistance.max(water) + 0.3) * 0.3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn mixed_cube_captures_all_eight_sections_before_edits() {
        let root = std::env::var_os("HORIZON_TEST_RESOURCES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION)
            });
        let assets = horizon_client::assets::Assets::load(&root).unwrap();
        let facts = BlockFacts::load(&root, assets.registry).unwrap();
        let mut world = World::new(facts.air, 42);
        let lo = [-7, 201, -7];
        let hi = [7, 215, 7];
        let materials = [
            "stone", "glass", "water", "cave_air", "oak_slab", "dirt", "obsidian", "tnt",
        ];
        let mut cells = Vec::new();
        for cx in -1..=0 {
            for cz in -1..=0 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(chunk::Chunk::empty(cx, cz)));
                for y in [207, 208] {
                    let [x, z] = [cx, cz].map(|c| 3 + 7 * c);
                    let name = materials[cells.len()];
                    let state = assets
                        .registry
                        .default_state(&format!("minecraft:{name}"))
                        .unwrap();
                    world.set(x, y, z, state).unwrap();
                    let f = facts.get(state);
                    let expected = if f.fluid != Fluid::None {
                        (f.explosion_resistance.max(100.0) + 0.3) * 0.3
                    } else if facts.is_air(state) {
                        0.0
                    } else {
                        (f.explosion_resistance.max(0.0) + 0.3) * 0.3
                    };
                    cells.push(([x, y, z], expected));
                }
            }
        }
        let original = Snapshot::take(&world, lo, hi, u32::MAX).unwrap();
        for &([x, y, z], _) in &cells {
            world.set(x, y, z, facts.air).unwrap();
        }
        let edited = Snapshot::take(&world, lo, hi, u32::MAX).unwrap();
        for (p, expected) in cells {
            assert_eq!(original.cost(&facts, p).to_bits(), expected.to_bits());
            assert_eq!(edited.cost(&facts, p), 0.0);
        }
    }
}
