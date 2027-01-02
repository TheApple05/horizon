//! The eight-cell stencil and deterministic corner jitter from Riverlight
//! Landforms (Angais/Riverlight-Shaders, ce76e9c, Surface.java). Using one
//! binary lattice for every incident face makes neighboring section edges
//! coincide even when they were meshed on different workers.
use glam::Vec3;

const WEST: u8 = 0x55;
const EAST: u8 = 0xaa;
const NORTH: u8 = 0x33;
const SOUTH: u8 = 0xcc;
const DOWN: u8 = 0x0f;
const UP: u8 = 0xf0;

pub(super) fn seed([x, y, z]: [i32; 3]) -> u32 {
    let h = (x as u32).wrapping_mul(0x243f6a89)
        ^ (y as u32).wrapping_mul(0x9e3779b9)
        ^ (z as u32).wrapping_mul(0x6a09e667);
    mix(h)
}

pub(super) fn mix(mut h: u32) -> u32 {
    h = (h ^ (h >> 16)).wrapping_mul(0x7feb352d);
    h = (h ^ (h >> 15)).wrapping_mul(0x846ca68b);
    h ^ (h >> 16)
}

fn jitter(h: u32) -> Vec3 {
    Vec3::new(
        (h & 1023) as f32,
        ((h >> 10) & 1023) as f32,
        ((h >> 20) & 1023) as f32,
    ) * (2.0 / 1023.0)
        - Vec3::ONE
}

fn gradient(mask: u8, a: u8, b: u8) -> f32 {
    (mask & a).count_ones() as f32 - (mask & b).count_ones() as f32
}

pub(super) fn edge_extension(mask: u8) -> Vec3 {
    // An unsupported overhang pins the land vertex in corner(). Its
    // adjacent source water must share that lock (Surface.java).
    let below = mask & DOWN;
    if (mask >> 4) & !below != 0 {
        return Vec3::ZERO;
    }
    let offset = |a, b| 0.375 * -gradient(below, a, b).clamp(-1.0, 1.0);
    Vec3::new(offset(WEST, EAST), 0.0, offset(NORTH, SOUTH))
}

pub(super) fn corner(mask: u8, water: u8, h: u32) -> Vec3 {
    let below = mask & DOWN;
    let above = mask >> 4;
    let inverted = water == 0 && above != below && below & !above == 0;
    let mask = if inverted { mask.rotate_left(4) } else { mask };
    let below = mask & DOWN;
    let above = mask >> 4;
    if below == 0 || mask == 255 || above & !below != 0 {
        return Vec3::ZERO;
    }
    let edge = |side| i32::from(mask & side != 0 && mask & side != side);
    let [w, e, n, s, d, u] = [WEST, EAST, NORTH, SOUTH, DOWN, UP].map(edge);
    let count = w + e + n + s + d + u;
    if count == 0
        || (gradient(mask, WEST, EAST) == 0.0
            && gradient(mask, NORTH, SOUTH) == 0.0
            && below == above)
    {
        return Vec3::ZERO;
    }
    let mut delta = Vec3::new((e - w) as f32, (u - d) as f32, (s - n) as f32);
    let mut noise = if mask == DOWN {
        Vec3::new(0.145, 0.054, 0.145)
    } else {
        Vec3::new(0.024, 0.025, 0.024)
    };
    if (water == 0 || mask | water == 255)
        && count == 4
        && u != d
        && (e - w).abs() + (n - s).abs() == 1
    {
        delta *= 0.31;
        noise = Vec3::splat(0.016);
    } else {
        delta *= (1.12 / count as f32).min(0.285);
    }
    if water == 0 {
        match mask {
            WEST | EAST => noise.x = 0.086,
            NORTH | SOUTH => noise.z = 0.086,
            _ => {}
        }
    } else if mask | water == 255 && water & UP != 0 {
        if mask == DOWN {
            noise = Vec3::new(0.207, 0.062, 0.207);
        } else if mask.count_ones() == 1 {
            delta *= 0.88;
        } else if above != 0 {
            let gx = gradient(above, WEST, EAST);
            let gz = gradient(above, NORTH, SOUTH);
            if gx == 0.0 && gz == 0.0 {
                delta.x = 0.0;
                delta.z = 0.0;
                noise.x = 0.0;
                noise.z = 0.0;
            } else if gx != 0.0 && gz != 0.0 {
                let reach = if above.count_ones() == 1 {
                    0.115
                } else {
                    0.208
                };
                delta.x = gx.signum() * reach;
                delta.z = gz.signum() * reach;
                noise.x = 0.020;
                noise.z = 0.020;
            } else if gx != 0.0 {
                delta.x = gx.signum() * delta.x.abs().max(0.10);
                delta.z = 0.0;
            } else {
                delta.z = gz.signum() * delta.z.abs().max(0.10);
                delta.x = 0.0;
            }
        }
    } else if water & UP != 0 {
        if below != DOWN || above != 0 {
            return Vec3::ZERO;
        }
        delta = Vec3::ZERO;
        noise = Vec3::Y * 0.024;
    } else {
        if below | water != DOWN {
            return Vec3::ZERO;
        }
        let shore = Vec3::new(
            gradient(below, WEST, EAST),
            0.0,
            gradient(below, NORTH, SOUTH),
        );
        let (depth, width, height, rise) = match (above, below.count_ones()) {
            (1.., _) => (0.135, 0.0, 0.06, 0.023),
            (_, 1) => (-0.217, 0.019, -0.053, 0.021),
            (_, 2) => (-0.068, 0.088, 0.004, 0.078),
            _ => (0.208, 0.019, 0.024, 0.078),
        };
        delta = shore * depth + Vec3::Y * height;
        noise = shore.abs() * width + Vec3::Y * rise;
    }
    if inverted {
        delta *= Vec3::new(0.98, -0.98, 0.98);
        noise *= 0.98;
    }
    let v = (delta + noise * jitter(h)) * 1024.0 + Vec3::splat(0.5);
    v.floor() * (1.0 / 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overhangs_steps_and_waterline_stay_bounded_and_share_exact_chunk_edges() {
        // The displacement envelope and named fixtures are from
        // Riverlight's landforms/test/SurfaceChecks.java.
        for mask in 0..=255u8 {
            for wet in 0..=255u8 {
                if mask & wet != 0 {
                    continue;
                }
                for i in 0..40 {
                    let h = if i < 32 {
                        seed([i * 307, -i * 13, -i * 173])
                    } else {
                        ((i & 1) as u32 * 1023)
                            | (((i >> 1 & 1) as u32 * 1023) << 10)
                            | (((i >> 2 & 1) as u32 * 1023) << 20)
                    };
                    let offset = corner(mask, wet, h);
                    assert!(offset.abs().max_element() < 0.375);
                    assert_eq!((offset + Vec3::splat(16.0)) - Vec3::splat(16.0), offset);
                    if wet & DOWN != 0 && (mask | wet != 255 || wet & UP == 0) {
                        assert!(offset.y > -0.08);
                    }
                }
            }
        }
        let bank = corner(0xaa, 5, seed([-89, 63, 826]));
        assert!(bank.x < -0.25 && bank.y > 0.);
        let overhang = corner(0xa0, 0, seed([-89, 66, 826]));
        assert!(overhang.x > 0.21 && overhang.y > 0.21);
        assert_eq!(corner(0xa0, 5, seed([-89, 66, 826])), Vec3::ZERO);
        assert_eq!(corner(0xa5, 0, seed([-89, 66, 826])), Vec3::ZERO);
        let h = seed([0, -1, 0]);
        let shoulder = corner(0x05, 0, h);
        let toe = corner(0x5f, 0, h);
        assert!(shoulder.x < -0.28 && shoulder.y < -0.28);
        assert!(toe.x > 0.28 && toe.y > 0.28);
        assert_eq!(corner(0x87, 0, h), Vec3::ZERO);
        assert_eq!(edge_extension(0x05), -Vec3::X * 0.375);
    }

    #[test]
    fn a_bank_overhang_pins_both_the_terrain_and_the_water_sheet() {
        // West soil, east water. Moving one upper block east leaves it
        // unsupported. The same lock must hold for both sides of the seam.
        assert_eq!(edge_extension(0x15), -Vec3::X * 0.375);
        assert_eq!(corner(0x25, 0x0a, seed([8, 5, 8])), Vec3::ZERO);
        assert_eq!(edge_extension(0x25), Vec3::ZERO);
    }

    #[test]
    fn extending_the_water_sheet_under_a_bank_never_inverts_a_triangle() {
        // Exhaust every land/source-water neighborhood of the middle
        // cell and every combination of pinned corners, on both diagonals.
        for cells in 0..512_u16 {
            if cells & 16 != 0 {
                continue;
            }
            for pinned in 0..16 {
                let points: [Vec3; 4] = std::array::from_fn(|i| {
                    let (x, z) = (i & 1, i >> 1);
                    let shift = x + 3 * z;
                    let below = (((cells >> shift) & 3) | ((cells >> (shift + 1)) & 12)) as u8;
                    let base = Vec3::new(x as f32, 0., z as f32);
                    if pinned & (1 << i) != 0 {
                        base
                    } else {
                        base + edge_extension(below)
                    }
                });
                for i in 0..4 {
                    let a = points[i ^ 1] - points[i];
                    let b = points[i ^ 2] - points[i];
                    let area = a.x * b.z - a.z * b.x;
                    let signed = if matches!(i, 1 | 2) { -area } else { area };
                    assert!(
                        signed > 0.05,
                        "folded liquid surface for {cells} / {pinned}"
                    );
                }
            }
        }
    }
}
