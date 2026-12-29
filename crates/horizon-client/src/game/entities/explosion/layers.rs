//! A stale palette or a floor in the same section can hide entirely empty
//! space. Remember which horizontal layers actually contain a non-air cell.
//! Every result is conservative in X and Z, and exact in Y for whole columns.
use super::{BlockStateId, World};
use horizon_core::paletted::PalettedContainer;

#[derive(Default)]
pub(in crate::game) struct Layers {
    slots: Vec<Entry>,
}

#[derive(Default, Clone, Copy)]
struct Entry {
    stamp: (u64, u32),
    air: u32,
    occupied: u16,
}

impl Layers {
    fn section(&mut self, blocks: &PalettedContainer, air: u32) -> u16 {
        if let Some(state) = blocks.single_value() {
            return if state == air { 0 } else { u16::MAX };
        }
        let stamp = blocks.stamp();
        if self.slots.is_empty() {
            self.slots.resize(256, Entry::default());
        }
        let entry = &mut self.slots[stamp.0 as u8 as usize];
        if entry.stamp != stamp || entry.air != air {
            let mut occupied = 0u16;
            if !blocks.is_uniform(air) {
                for y in 0..16 {
                    if (0..256).any(|i| blocks.get(y * 256 + i) != air) {
                        occupied |= 1 << y;
                    }
                }
            }
            *entry = Entry {
                stamp,
                air,
                occupied,
            };
        }
        entry.occupied
    }

    /// Bit zero represents lo.y. Width is deliberately limited to one
    /// word. Missing columns and out-of-height cells follow World::block.
    pub(super) fn occupied(
        &mut self,
        world: &World,
        lo: [i32; 3],
        hi: [i32; 3],
        air: BlockStateId,
    ) -> u32 {
        let height = hi[1] - lo[1] + 1;
        debug_assert!((1..32).contains(&height));
        let all = (1u32 << height) - 1;
        let mut mask = 0;
        for cx in lo[0] >> 4..=hi[0] >> 4 {
            for cz in lo[2] >> 4..=hi[2] >> 4 {
                let Some(chunk) = world.chunks.get_chunk(cx, cz) else {
                    if world.air != air {
                        return all;
                    }
                    continue;
                };
                for sy in lo[1] >> 4..=hi[1] >> 4 {
                    let y = sy << 4;
                    let bits = match chunk.section_index(y) {
                        Some(i) => self.section(&chunk.sections[i].blocks, air.0),
                        None if air.0 == 0 => 0,
                        None => u16::MAX,
                    };
                    mask |= place(bits, y - lo[1]);
                    if mask & all == all {
                        return all;
                    }
                }
            }
        }
        mask & all
    }
}

fn place(layers: u16, offset: i32) -> u32 {
    if offset < 0 {
        u32::from(layers) >> -offset
    } else {
        u32::from(layers) << offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_masks_clip_negative_coordinates_and_high_sections() {
        for y in -50..50 {
            for height in [15, 25] {
                for offset in -15..height + 15 {
                    let wy = y + offset;
                    if (wy >> 4) < (y >> 4) || (wy >> 4) > ((y + height - 1) >> 4) {
                        continue;
                    }
                    let mask = place(1 << (wy & 15), ((wy >> 4) << 4) - y);
                    let expected = if (0..height).contains(&offset) {
                        1 << offset
                    } else {
                        0
                    };
                    assert_eq!(mask & ((1 << height) - 1), expected);
                }
            }
        }
    }

    #[test]
    fn reads_follow_stale_palettes_mutation_replacement_and_air_choice() {
        use horizon_core::paletted::Strategy;
        let mut layers = Layers::default();
        let mut section = PalettedContainer::new(Strategy::blocks(15), 0);
        assert_eq!(layers.section(&section, 0), 0);
        section.set(4095, 4);
        section.set(0, 3);
        assert_eq!(layers.section(&section, 0), 0x8001);
        let mut other = section.clone();
        other.set(4095, 0);
        section.set(0, 0);
        assert_eq!(layers.section(&other, 0), 1);
        assert_eq!(layers.section(&section, 0), 0x8000);
        section.set(4095, 0);
        assert_eq!(layers.section(&section, 0), 0);
        assert_eq!(layers.section(&section, 3), u16::MAX);
        assert_eq!(layers.section(&section, 0), 0);
    }
}
