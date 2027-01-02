//! Riverlight Blades by Angais, SectionGrass / GrassTop (ce76e9c).
//! Keep one immutable sample per host patch on the worker. Only nearby,
//! visible samples need float coordinates and a population for this frame.
use super::{IVec3, Kind, SectionMesh, Site, Vec3};
use bytemuck::{Pod, Zeroable};

pub(crate) const BLADE_BUCKETS: usize = 28;
/// 16 wet tiles * (63 canopy + 119 turf) * 3x density.
pub(crate) const MAX_BLADES: u32 = 8736;
const WET: i16 = -1;
const DRY: i16 = 256;
const UNIT: f32 = 1. / 1024.;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct BladePatch {
    // Signed, section-local, matching Landforms' 1/1024-block lattice.
    corners: [[i16; 3]; 4],
    tag: u32,
    cover: i16,
    light: u16,
    layer: u16,
}

/// The five per-instance attributes read by gfx/riverlight_blade.wgsl.
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub(crate) struct BladeInstance {
    pub(crate) corners: [[f32; 4]; 4],
    pub(crate) material: [u32; 2],
}

fn smooth(u: f32) -> f32 {
    let t = u.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn hash(IVec3 { x, y, z }: IVec3, tile: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x7b0baf13)
        ^ (y as u32).wrapping_mul(0x503b832d)
        ^ (z as u32).wrapping_mul(0x80e8d793)
        ^ tile.wrapping_mul(0x1af1786d);
    h = (h ^ (h >> 16)).wrapping_mul(0x6da5940f);
    h = (h ^ (h >> 15)).wrapping_mul(0x963c1e49);
    h ^ (h >> 16)
}

// Half-octave bins limit spare indices. The shader shrinks each blade
// from the continuous population, preserving the same root at transitions.
fn bucket(n: u32) -> usize {
    if n <= 1 {
        return 0;
    }
    let b = u32::BITS - (n - 1).leading_zeros();
    (2 * b - u32::from(b > 1 && n <= (3 << (b - 2)))) as usize
}

impl BladePatch {
    /// Translate after subtracting the camera from the section origin in
    /// double precision. Both passes use the same camera-relative origin.
    pub(crate) fn instance(
        &self,
        origin: [f32; 3],
        density: f32,
    ) -> Option<(usize, u32, BladeInstance)> {
        if !density.is_finite() || density <= 0. {
            return None;
        }
        let origin = Vec3::from_array(origin);
        let point = |i: usize| Vec3::from_array(self.corners[i].map(f32::from)) * UNIT;
        let center = origin + (point(0) + point(2)) * 0.5;
        let sq = center.length_squared();
        let ledge = self.cover < WET;
        let reach_squared = if ledge { 900. } else { 324. };
        if sq >= reach_squared || !sq.is_finite() {
            return None;
        }
        let density = density.min(3.);
        let distance = sq.sqrt();
        let (population, habitat) = if ledge {
            let mask = -2 - i32::from(self.cover);
            let level = mask >> 12;
            let fall = smooth((30. - distance) / 7.);
            (
                density * fall * 865. / ((1 << (2 * level)) as f32 * (1. + 0.0041 * sq)),
                -f32::from(self.cover),
            )
        } else {
            let wet = self.cover == WET;
            let fall = smooth((18. - distance) * 0.20);
            let canopy = (if wet { 63. } else { 700. }) / (1. + 0.052 * sq);
            let turf = (if wet { 119. } else { 1660. }) / (1. + 0.0033 * sq * sq);
            let level = self.tag >> 30;
            let (scale, habitat) = if wet {
                (16. / (1 << (2 * level)) as f32, 0.75 + level as f32 * 0.125)
            } else {
                (
                    f32::from(self.cover) / f32::from(DRY),
                    -((self.tag >> 24) as f32) / 64.,
                )
            };
            (density * (canopy + turf) * fall * scale, habitat)
        };
        if population <= 0.01 {
            return None;
        }
        let count = (population.ceil() as u32).min(MAX_BLADES);
        let attr = [
            (self.tag & 0xffffff) as f32,
            population,
            f32::from(self.light),
            habitat,
        ];
        let corners = std::array::from_fn(|i| (origin + point(i)).extend(attr[i]).to_array());
        Some((
            bucket(count),
            count,
            BladeInstance {
                corners,
                material: [u32::from(self.layer), u32::from(self.light)],
            },
        ))
    }
}

// Continuous fields across the section border, stretched along contours.
fn noise(x: f32, z: f32, seed: i32) -> f32 {
    let i = x.floor() as i32;
    let j = z.floor() as i32;
    let u = smooth(x - x.floor());
    let v = smooth(z - z.floor());
    let lattice =
        |i: i32, j: i32| (hash(IVec3::new(i & 1023, j & 1023, seed), 0) >> 8) as f32 / 16777216.;
    let row = |j: i32| lattice(i, j) * (1. - u) + lattice(i + 1, j) * u;
    row(j) * (1. - v) + row(j + 1) * v
}

fn ledge_mask(top: [Vec3; 4], origin: IVec3, tilt: f32, cliff: f32) -> i16 {
    let retain = (1. - smooth(tilt * 1.24)) * (1. - 0.76 * smooth((cliff - 0.63) / 0.37));
    if retain < 0.08 {
        return 0;
    }
    let section = (origin & IVec3::splat(8191 - 15)).as_vec3();
    let mut weights = 0i16;
    for (i, p) in top.into_iter().enumerate() {
        let [x, y, z] = (p + section).to_array();
        let island = noise((3. * x - z + y) * 0.125, (2. * z + x - 2. * y) * 0.125, 91);
        let band = noise(x + z + island * 0.86, (z - x) * 0.375 + 2.25 * y, 213);
        let field = smooth((island * 0.59 + band * 0.41 - 0.388) * 3.42);
        weights |= ((7. * field * retain).round() as i16) << (3 * i);
    }
    if weights == 0 { 0 } else { -2 - weights }
}

impl Site<'_> {
    // SectionMesh.exposure uses only the two-cell halo. A one-block step
    // stays grassy; continued drops form bare ledges with islands of turf.
    fn cliff(&self, offset: IVec3) -> u32 {
        let Some((mask, 0)) = self.landscape.stencil(self.pad, self.cell + offset) else {
            return 0;
        };
        if !super::surface::directional(mask) {
            return 0;
        }
        self.exposure(offset, mask)
    }

    pub(super) fn exposure(&self, offset: IVec3, mask: u8) -> u32 {
        let lower = mask & 15;
        let upper = mask >> 4;
        if upper == lower {
            return 255;
        }
        if upper != 0 && lower != 15 {
            return 218;
        }
        let rising = upper != 0;
        let check = if rising { upper } else { 15 ^ lower };
        let earth = |p| match self.at(p) {
            Kind::Open | Kind::Herb { .. } => Some(false),
            k if k.ground() => Some(true),
            _ => None,
        };
        let mut strength = 0;
        for i in 0..4 {
            if check & (1 << i) == 0 {
                continue;
            }
            let x = i & 1;
            let z = i >> 1;
            let p = offset + IVec3::new(x - 1, if rising { 1 } else { -2 }, z - 1);
            let Some(solid) = earth(p) else { continue };
            if solid == rising {
                return if rising { 221 } else { 247 };
            }
            if earth(p + IVec3::X * (2 * x - 1)) == Some(rising)
                || earth(p + IVec3::Z * (2 * z - 1)) == Some(rising)
            {
                strength = 92;
            }
        }
        strength
    }

    pub(super) fn blades(
        &self,
        out: &mut SectionMesh,
        mut top: [Vec3; 4],
        wet: bool,
        layer: u16,
        light: u16,
        side: Option<usize>,
    ) {
        // Horizon bakes the opposite winding. Preserve the A-C diagonal,
        // including rotated pack models, and point the sampled normal up.
        let normal = (top[2] - top[0]).cross(top[1] - top[3]);
        if normal.y.abs() <= 0.0001 {
            return;
        }
        let up = normal.y.abs() / normal.length();
        if let Some(side) = side {
            // Continue grass across a rounded step only when the face
            // points upward and the step leads to another meadow.
            let outward = [IVec3::NEG_X, IVec3::X, IVec3::NEG_Z, IVec3::Z][side];
            if up <= 0.34
                || normal.y * normal.dot(outward.as_vec3()) <= 0.
                || self.at(outward - IVec3::Y) != Kind::Meadow
            {
                return;
            }
        }
        if normal.y < 0. {
            top.swap(1, 3);
        }
        let cliff = if wet {
            0.
        } else {
            let sum: u32 = top
                .into_iter()
                .map(|p| self.cliff(p.round().as_ivec3() - self.cell))
                .sum();
            sum as f32 / 1020.
        };
        let (tilt, bare) = if side.is_some() {
            if cliff >= 0.29 {
                return;
            }
            ((0.61 - up) / 0.32, 0.29)
        } else {
            ((0.78 - up) / 0.37, 0.54)
        };
        let exposure = if wet {
            0.
        } else {
            tilt.max(cliff / bare).clamp(0., 1.)
        };
        let cover = if wet {
            WET
        } else if side.is_none() && cliff >= 0.225 {
            ledge_mask(top, self.origin, tilt, cliff)
        } else {
            let fraction = if side.is_some() {
                (0.18 + 0.35 * normal.y.abs()).clamp(0.23, 0.85)
            } else {
                1.
            };
            (fraction * (1. - smooth(exposure)) * f32::from(DRY)).round() as i16
        };
        if cover == 0 {
            return;
        }
        let n = if wet { 4u32 } else { 1 };
        let tag = (n.trailing_zeros() << 30) | (((exposure * 63.).round() as u32) << 24);
        out.note_sprite_layer(layer);
        out.blades.reserve((n * n) as usize);
        for tile in 0..n * n {
            let corners = [(0, 0), (1, 0), (1, 1), (0, 1)].map(|(dx, dz)| {
                let u = (tile % n + dx) as f32 / n as f32;
                let v = (tile / n + dz) as f32 / n as f32;
                let p = super::cover::sample(top, u, v);
                p.to_array().map(|x| (x * 1024.).round() as i16)
            });
            // Reserve 0..16 for the top grid. The first edge on a
            // shoulder runs along (-dir.z, 0, dir.x).
            let seed_tile = side.map_or(tile, |s| [19, 18, 16, 17][s] + 4 * tile);
            out.blades.push(BladePatch {
                corners,
                light,
                cover,
                layer,
                tag: tag | (hash(self.origin, seed_tile) & 0xffffff),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_wet_and_ledge_patches_match_the_original_population_curves() {
        // Java SectionGrass.population and matPopulation at density 0.75.
        // The camera moves down the Z axis through the patch centre.
        let patch = BladePatch {
            corners: [
                [-512, 0, -512],
                [512, 0, -512],
                [512, 0, 512],
                [-512, 0, 512],
            ],
            light: 0x30f0,
            layer: 7,
            tag: 0xabcdef,
            cover: DRY,
        };
        let wet = BladePatch {
            cover: WET,
            tag: 0x80abcdef,
            ..patch
        };
        let ledge = BladePatch {
            cover: -4097,
            ..patch
        };
        for (d, expected) in [
            (0., [1770, 137, 649]),
            (8., [208, 18, 514]),
            (15., [32, 3, 338]),
            (17., [4, 1, 297]),
            (18., [0, 0, 279]),
            (27., [0, 0, 65]),
            (30., [0, 0, 0]),
        ] {
            let counts = [patch, wet, ledge].map(|p| {
                p.instance([0., 0., d], 0.75).map_or(0, |(_, n, v)| {
                    assert_eq!(v.corners[0], [-0.5, 0., d - 0.5, 0xabcdef as f32]);
                    n
                })
            });
            assert_eq!(counts, expected);
        }
        let full_bank = BladePatch {
            cover: WET,
            ..patch
        };
        let (bin, count, _) = full_bank.instance([0.; 3], 3.).unwrap();
        assert_eq!(count, 8736);
        assert!(bin < BLADE_BUCKETS);
        assert!(patch.instance([0.; 3], 0.).is_none());
        assert!(patch.instance([0.; 3], f32::NAN).is_none());
    }
}
