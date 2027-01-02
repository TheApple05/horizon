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

// Angais / Riverlight 1.0, Surface.Contour. Clip and snap in the same
// binary units as the vertex stencil so adjacent sections share a position.
pub(super) fn directional(mask: u8) -> bool {
    let (below, above) = (mask & DOWN, mask >> 4);
    above & !below == 0 && (gradient(mask, WEST, EAST) != 0. || gradient(mask, NORTH, SOUTH) != 0.)
}

pub(super) fn contour(mask: u8, world: [i32; 3], exposed: bool, delta: Vec3) -> Vec3 {
    if !directional(mask) {
        return delta;
    }
    let [x, y, z] = world.map(i64::from);
    let fold = |k: i64| ((k & 1023) - 512).abs() as f32 / 256. - 1.;
    let shear = 0.59 * fold(186 * x - 322 * y + 116 * z + 137)
        + 0.41 * fold(74 * x + 232 * y - 246 * z - 343);
    let sign = |v: f32| if v == 0. { 0. } else { v.signum() };
    let sx = sign(gradient(mask, WEST, EAST));
    let sz = sign(gradient(mask, NORTH, SOUTH));
    let (b, a) = (mask & DOWN, mask >> 4);
    let lip = a == 0;
    let n = if lip { b } else { a }.count_ones();
    let u = jitter(seed(world));
    let grid = |v: f32| (v * 1024. + 0.5).floor() / 1024.;
    let point = |x, y, z| Vec3::new(grid(x), grid(y), grid(z));
    let planar = |bend: f32, radius: f32, shear_scale: f32, jitter_scale: f32, free: f32| {
        let shift = |s: f32, r: f32| {
            grid(
                s * (bend + radius * shear_scale * shear)
                    + r * if s == 0. { free } else { radius * jitter_scale },
            )
        };
        (shift(sx, u.x), shift(sz, u.z))
    };
    if !exposed {
        if a == b {
            return delta;
        }
        if !lip && b != DOWN {
            let saddle = |q: f32, r: f32| {
                if q.abs() > 0.1 {
                    (0.059 + r * 0.026).copysign(q)
                } else {
                    q * 0.42
                }
            };
            return point(saddle(delta.x, u.x), delta.y * 0.173, saddle(delta.z, u.z));
        }
        let (bend, height) = match (n, lip) {
            (1, true) => (-0.145, -0.062),
            (1, false) => (0.014, 0.065),
            (3, true) => (0.039, -0.066),
            (3, false) => (0.148, 0.135),
            (_, true) => (-0.117, -0.084),
            (_, false) => (0.129, 0.110),
        };
        let side =
            |s: f32, r: f32| s * (bend + 0.014 * shear) + r * if s == 0. { 0.057 } else { 0.021 };
        return point(
            side(sx, u.x),
            height + 0.017 * shear + 0.016 * u.y,
            side(sz, u.z),
        );
    }
    if a == b {
        let bend = match n {
            1 => -0.231,
            3 => 0.229,
            _ => 0.012,
        };
        let radius = if n == 2 { 0.160 } else { 0.075 };
        let (dx, dz) = planar(bend, radius, 0.67, 0.43, 0.098);
        return point(dx, 0.048 * u.y, dz);
    }
    if lip || b == DOWN {
        let (bend, height) = match (n, lip) {
            (1, true) => (-0.210, -0.146),
            (1, false) => (-0.026, 0.047),
            (3, true) => (0.018, -0.021),
            (3, false) => (0.208, 0.139),
            (_, true) => (-0.066, -0.097),
            (_, false) => (0.079, 0.086),
        };
        let radius = if n == 2 { 0.067 } else { 0.063 };
        let (dx, dz) = planar(bend, radius, 0.54, 0.46, 0.086);
        let length = dx.abs() + dz.abs();
        let scale = if length > 0.467 { 0.466 / length } else { 1. };
        let h = height + (0.066 * shear + 0.064 * u.y);
        return point(
            dx * scale,
            if lip {
                h.clamp(-0.178, -0.020)
            } else {
                h.clamp(0.020, 0.178)
            },
            dz * scale,
        );
    }
    let saddle = |d: f32, r: f32, s: f32| {
        if d.abs() < 0.09 {
            0.024 * r
        } else {
            0.60 * d + 0.055 * r + 0.023 * s * shear
        }
    };
    point(
        saddle(delta.x, u.x, sx),
        0.033 * u.y + 0.005 * shear,
        saddle(delta.z, u.z, sz),
    )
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
    // Values from Angais Surface.Node.evaluate and ledge at the birch bank
    // in the seed 1234 Java reference. Coordinates are 1/1024 of a block.
    #[test]
    fn dry_slopes_follow_riverlight_contours() {
        let world = [-584, 65, 43];
        for (mask, step, cliff) in [
            (0x05, [-139, -77, 30], [-102, -63, 46]),
            (0x5f, [113, 122, 30], [47, 125, 46]),
            (0x55, [-56, 24, 13], [-74, 47, 52]),
            (0x11, [-302, 24, -274], [-277, 47, -239]),
            (0x07, [21, -59, 46], [-14, -20, 21]),
            (0x15, [-44, 4, 5], [-192, 30, 13]),
            (0x37, [-6, 4, 74], [-15, 30, 165]),
            (0x6f, [-15, 254, 13], [-15, 254, 13]),
            (0x87, [0, 0, 0], [0, 0, 0]),
            (0xaf, [-140, 122, 30], [-87, 125, 46]),
        ] {
            let offset = corner(mask, 0, seed(world));
            for (exposed, expected) in [(false, step), (true, cliff)] {
                let p = contour(mask, world, exposed, offset);
                assert_eq!(
                    p * 1024.,
                    Vec3::from_array(expected.map(|q| q as f32)),
                    "mask {mask:#x}, cliff {exposed}"
                );
            }
        }
    }
}
