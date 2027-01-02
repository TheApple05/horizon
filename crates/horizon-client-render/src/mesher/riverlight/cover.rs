//! Sampling the emitted triangles (including their actual diagonal) keeps
//! stems, basal rosettes and stones seated on the terrain after deformation.
use super::{IVec3, Kind, Paint, SectionMesh, Site, Vec3, mix};

const TAU: f32 = std::f32::consts::TAU;
const GOLDEN: f32 = 2.399_963_1;

// Riverlight Understorey: NAMES, RATIO and BASE from Understorey.java
// and GroveFloor.java. Root positions are in texture space, not metres.
pub(super) const PLANTS: [(&str, f32, f32); 18] = [
    ("bramble_cane", 0.83, 0.327),
    ("hazel_wand", 0.77, 0.514),
    ("fern_frond", 0.72, 0.505),
    ("bent_grass", 1.15, 0.50),
    ("woodrush", 1.42, 0.50),
    ("thatch", 1.80, 0.50),
    ("wild_rye", 1.21, 0.50),
    ("bramble_scrub", 1.91, 0.46),
    ("soft_shrub", 1.26, 0.50),
    ("bank_tussocks", 1.59, 0.48),
    ("willowherb", 0.57, 0.433),
    ("fescue", 1.12, 0.50),
    ("sedge", 0.85, 0.50),
    ("wisp", 1.19, 0.47),
    ("dry_weeds", 1.02, 0.54),
    ("grasslets", 1.52, 0.30),
    ("clover", 1.08, 0.50),
    ("meadowsweet", 1.10, 0.48),
];

fn cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// Rotate in f64 before taking a floor, to retain sub-block precision
// even as a player approaches the world border.
fn field(u: f64, v: f64, salt: u32) -> f32 {
    const DX: u32 = 0x90d98ef5;
    const DZ: u32 = 0xa2e9bcef;
    let a = cubic((u - u.floor()) as f32);
    let b = cubic((v - v.floor()) as f32);
    let k = (u.floor() as i32 as u32)
        .wrapping_mul(DX)
        .wrapping_add((v.floor() as i32 as u32).wrapping_mul(DZ))
        .wrapping_add(salt);
    let random = |key| (mix(key) >> 8) as f32 * (1.0 / 16777216.0);
    let row = |k: u32| random(k) * (1.0 - a) + random(k.wrapping_add(DX)) * a;
    row(k) * (1.0 - b) + row(k.wrapping_add(DZ)) * b
}

fn patch_at(x: i32, z: i32) -> (f32, f32) {
    let x = f64::from(x);
    let z = f64::from(z);
    let a = 0.8131 * x + 0.5821 * z;
    let b = 0.8131 * z - 0.5821 * x;
    let large = field(a * 0.068, b * 0.068, 0x1d8da49e);
    let small = field((a - b) * 0.19, (b + a) * 0.19, 0xe3381cd5);
    let patch = cubic((0.40 * large + 0.60 * small - 0.21) * 1.76);
    (patch, field(a * 0.134, b * 0.134, 0x4365a321))
}

fn sample([a, b, c, d]: [Vec3; 4], u: f32, v: f32) -> Vec3 {
    if u >= v {
        a * (1.0 - u) + b * (u - v) + c * v
    } else {
        a * (1.0 - v) + d * (v - u) + c * u
    }
}

fn unit(h: u32) -> f32 {
    (h & 65535) as f32 * (1.0 / 65535.0)
}

fn direction(angle: f32) -> Vec3 {
    let (s, c) = angle.sin_cos();
    Vec3::new(c, 0.0, s)
}

// The dry-surface exposure curve and tile hash used by SectionGrass.
// Horizon can rotate the top quad, so choose the unsigned Y projection.
fn blade_coverage([a, b, c, d]: [Vec3; 4]) -> f32 {
    let n = (c - a).cross(b - d);
    if n.y.abs() <= 0.0001 {
        return 0.;
    }
    let upright = n.y.abs() / n.length();
    1. - cubic((0.78 - upright) / 0.37)
}

fn blade_seed(IVec3 { x, y, z }: IVec3, tile: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x7b0baf13)
        ^ (y as u32).wrapping_mul(0x503b832d)
        ^ (z as u32).wrapping_mul(0x80e8d793)
        ^ tile.wrapping_mul(0x1af1786d);
    h = (h ^ (h >> 16)).wrapping_mul(0x6da5940f);
    h = (h ^ (h >> 15)).wrapping_mul(0x963c1e49);
    h ^ (h >> 16)
}

// Height at a world-space XZ within the projected triangles. Reject an
// overturned or degenerate triangle instead of anchoring a plant to air.
fn contact([a, b, c, d]: [Vec3; 4], p: Vec3) -> Option<f32> {
    for (left, right) in [(b, c), (c, d)] {
        let u = left - a;
        let v = right - a;
        let det = u.x * v.z - u.z * v.x;
        if det.abs() < 1.0e-6 {
            continue;
        }
        let x = ((p.x - a.x) * v.z - (p.z - a.z) * v.x) / det;
        let y = (u.x * (p.z - a.z) - u.z * (p.x - a.x)) / det;
        if x >= -1.0e-5 && y >= -1.0e-5 && x + y <= 1.00001 {
            return Some(a.y + x * u.y + y * v.y);
        }
    }
    None
}

fn unfolded([a, b, c, d]: [Vec3; 4]) -> bool {
    let n = (b - a).cross(c - a);
    let m = (c - a).cross(d - a);
    let dot = n.dot(m);
    dot > 1.0e-7 && dot * dot > 0.09 * n.length_squared() * m.length_squared()
}

impl Site<'_> {
    // Sample the same lattice displacement on both halves of a two-block
    // plant. The lower of the two possible face diagonals keeps the base
    // seated even when a pack rotates the soil model at random.
    pub(super) fn anchor(&self, out: &mut SectionMesh, start: [usize; 2], upper: bool) {
        let base = if upper { IVec3::NEG_Y } else { IVec3::ZERO };
        if !self.at(base - IVec3::Y).ground() {
            return;
        }
        let first = [IVec3::ZERO, IVec3::X, IVec3::X + IVec3::Z, IVec3::Z]
            .map(|d| self.displacement(d + base));
        let other = [first[1], first[0], first[3], first[2]];
        for group in [&mut out.solid[start[0]..], &mut out.translucent[start[1]..]] {
            for v in group {
                let p = Vec3::from_array(v.pos);
                let d = (p - self.cell.as_vec3()).clamp(Vec3::ZERO, Vec3::ONE);
                let a = sample(first, d.x, d.z);
                let b = sample(other, 1. - d.x, d.z);
                let delta = if a.y < b.y { a } else { b };
                v.pos = (p + delta).to_array();
            }
        }
    }

    // RiverlightMaterials attaches tuft and flower cards to its grass block
    // models. Submit those same cards, moved with the actual face diagonal.
    pub(super) fn seat_cards(
        &self,
        out: &mut SectionMesh,
        start: [usize; 2],
        original: [Vec3; 4],
        top: [Vec3; 4],
    ) {
        let cards = &self.landscape.meadow_cards;
        if cards.is_empty() || original == top {
            return;
        }
        let [a, b, _, d] = original;
        let axes = [b - a, d - a];
        for group in [&mut out.solid[start[0]..], &mut out.translucent[start[1]..]] {
            for quad in group.chunks_exact_mut(4) {
                if cards
                    .binary_search(&(quad[0].layer & !super::OPAQUE_LAYER))
                    .is_err()
                {
                    continue;
                }
                for vertex in quad {
                    let p = Vec3::from_array(vertex.pos);
                    let [u, v] = axes.map(|axis| (p - a).dot(axis).clamp(0., 1.));
                    vertex.pos = (p + (sample(top, u, v) - sample(original, u, v))).to_array();
                }
            }
        }
    }

    pub(super) fn cover(&self, out: &mut SectionMesh, top: [Vec3; 4], kind: Kind, tint: u32) {
        let light = self.light(IVec3::Y);
        let sky = light & 0xf0;
        let bank = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z]
            .into_iter()
            .any(|offset| {
                self.at(offset) == Kind::Water || self.at(offset + IVec3::Y) == Kind::Water
            });
        let h = self.random;
        let angle = TAU * unit(h);
        let root = sample(top, 0.20 + 0.60 * unit(h), 0.20 + 0.60 * unit(h >> 16));
        let submerged = self.at(IVec3::Y) == Kind::Water;
        if matches!(kind, Kind::Rock | Kind::Sand) {
            let plate = if submerged {
                6
            } else if root.y < self.cell.y as f32 + 0.976 {
                3
            } else {
                0
            };
            let index = plate + ((h >> 5) % 3) as usize;
            if (bank || submerged)
                && !h.is_multiple_of(if submerged { 2 } else { 3 })
                && let Some(layer) = self.landscape.stones[index]
            {
                let stone = Paint {
                    layer,
                    light,
                    tint: 0xffffff,
                    opaque: true,
                };
                self.pebble(out, root, angle, 0.048 + 0.115 * unit(mix(h)), stone);
            }
            if !bank || kind == Kind::Rock {
                return;
            }
        }
        if submerged
            || sky < 40
            || light >> 8 > 112
            || !matches!(self.at(IVec3::Y * 2), Kind::Open | Kind::Herb { .. })
        {
            return;
        }
        if [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z]
            .into_iter()
            .any(|d| self.at(IVec3::Y + d) == Kind::Fixed)
        {
            return;
        }

        let cfg = &self.landscape.settings;
        let (patch, species) = patch_at(self.origin.x, self.origin.z);
        let lush = bank || sky < 192 || patch > 0.61;
        let shade = ((1.0 - f32::from(sky) / 240.) * 3.65).clamp(0., 1.);
        let chance = 0.084 + patch * 0.68 + shade * 0.13 + if bank { 0.14 } else { 0.0 };
        // The Java understorey avoids lamp-lit builds.
        if cfg.understorey
            && light >> 8 < 96
            && sky >= 48
            && self.at(IVec3::Y) == Kind::Open
            && unit(mix(h ^ 0x9e3779b9)) < chance.min(0.95)
        {
            let plants = if bank {
                [9, 12, 4, if h & 3 == 0 { 10 } else { 17 }]
            } else if shade > 0.5 && species > 0.59 {
                [8, 0, 7, 1]
            } else if shade > 0.5 {
                [2, 2, 2, 2]
            } else if species < 0.31 {
                [5, 14, 13, 15]
            } else if species < 0.60 {
                [3, 11, 13, 16]
            } else {
                [6, 12, 11, 15]
            };
            for (j, i) in plants.into_iter().enumerate() {
                let variant = unit(mix(h.wrapping_add(j as u32)));
                let length =
                    (0.36 + 0.35 * patch + if bank { 0.09 } else { 0.0 }) * (0.74 + variant * 0.37);
                let theta = angle + GOLDEN * j as f32 + (variant - 0.5) * 0.54;
                let lean = if i == 2 {
                    0.25 + j as f32 * 0.185
                } else {
                    0.15 + 0.27 * variant
                };
                let length = length * if matches!(i, 15..=17) { 0.55 } else { 1.0 };
                self.spray(
                    out,
                    top,
                    root,
                    i,
                    theta,
                    length,
                    lean,
                    j < 2 && (i < 3 || lush),
                    light,
                    tint,
                );
            }
        }
        if !cfg.blades || kind != Kind::Meadow {
            return;
        }
        let Some(layer) = self.landscape.blade else {
            if let Some(layer) = self.landscape.grass {
                let paint = Paint {
                    layer,
                    light,
                    tint,
                    opaque: false,
                };
                let width = direction(angle) * 0.17;
                let top = root + Vec3::Y * 0.24;
                self.sheet(
                    out,
                    [root - width, root + width, top + width, top - width],
                    paint,
                );
            }
            return;
        };
        let fraction = if bank { 1.0 } else { blade_coverage(top) };
        // A stable prefix per density. U encodes candidate rank in the
        // horizontally uniform blade texture. Both faces, the main draw
        // and the shadow pass therefore select the same blades.
        let count = (fraction * if lush { 24.0 } else { 16.0 }).round() as u32;
        for i in 0..count {
            let rng = blade_seed(self.origin, i);
            let base = sample(top, 0.07 + unit(rng) * 0.86, 0.07 + unit(rng >> 16) * 0.86)
                - Vec3::Y * 0.025;
            let height = (0.095 + 0.135 * unit(rng.rotate_left(6))) * if lush { 1.27 } else { 1.0 };
            let d = direction(angle + GOLDEN * i as f32);
            let width = d.cross(Vec3::Y) * (height * 0.078);
            let tip =
                base + Vec3::Y * height + d * (height * (0.17 + 0.46 * unit(rng.rotate_left(12))));
            let paint = Paint {
                layer,
                light,
                tint,
                opaque: false,
            };
            let rank = (i as f32 + 0.5) / count as f32;
            let slot = (rank * 128.0).floor();
            let left = (slot + 0.25) / 128.0;
            let right = (slot + 0.75) / 128.0;
            self.sheet_uv(
                out,
                [
                    base - width,
                    base + width,
                    tip + width * 0.09,
                    tip - width * 0.09,
                ],
                [[left, 1.], [right, 1.], [right, 0.], [left, 0.]],
                paint,
            );
        }
    }

    // Riverlight plants are rooted strips, split along a single UV rib for
    // broad species. Sink both sides through the deformed ground and share
    // the rib in both wind and shadow passes.
    #[allow(clippy::too_many_arguments)]
    fn spray(
        &self,
        out: &mut SectionMesh,
        top: [Vec3; 4],
        root: Vec3,
        species: usize,
        angle: f32,
        length: f32,
        lean: f32,
        fold: bool,
        light: u16,
        tint: u32,
    ) {
        let (_, ratio, rib) = PLANTS[species];
        let authored = self.landscape.plants[species];
        let fallback = if species == 2 {
            self.landscape.fern
        } else {
            self.landscape.grass
        };
        let Some(layer) = authored.or(fallback) else {
            return;
        };
        let width = length * ratio;
        let dir = direction(angle);
        let normal = Vec3::Y.cross(dir);
        let narrow = species < 3 || species == 10;
        let mut foot = width * if narrow { 0.54 } else { 0.81 };
        let (mut p, mut q) = loop {
            if foot < 0.019 {
                return;
            }
            let p = root - dir * (foot * rib);
            let q = root + dir * (foot * (1.0 - rib));
            if let (Some(a), Some(b)) = (contact(top, p), contact(top, q))
                && (a - root.y).abs().max((b - root.y).abs()) < length * 0.22
            {
                break (p.with_y(a), q.with_y(b));
            }
            foot *= 0.68;
        };
        let sink = if narrow { 0.045 } else { 0.086 };
        let saddle = (p.y * (1.0 - rib) + q.y * rib - root.y).max(0.0);
        p.y -= sink + saddle;
        q.y -= sink + saddle;
        let center = root - Vec3::Y * sink;
        let tip = center + length * (normal * lean + Vec3::Y * (1.0 - lean * lean).sqrt());
        let bend = normal * if fold { 0.135 * width } else { 0.0 };
        let left = tip - dir * (rib * width) - bend;
        let right = tip + dir * ((1. - rib) * width) - bend;
        let paint = Paint {
            layer,
            light,
            tint: if authored.is_some() { 0xf6f8ee } else { tint },
            opaque: false,
        };
        if fold {
            let a = [p, left, tip, center];
            let b = [center, tip, right, q];
            if unfolded(a) && unfolded(b) {
                self.sheet_uv(out, a, [[0., 1.], [0., 0.], [rib, 0.], [rib, 1.]], paint);
                self.sheet_uv(out, b, [[rib, 1.], [rib, 0.], [1., 0.], [1., 1.]], paint);
            }
        } else {
            let stem = [p, left, right, q];
            if unfolded(stem) {
                self.sheet_uv(out, stem, [[0., 1.], [0., 0.], [1., 0.], [1., 1.]], paint);
            }
        }
    }

    fn pebble(&self, out: &mut SectionMesh, base: Vec3, angle: f32, scale: f32, paint: Paint) {
        let a = direction(angle) * scale;
        let b = a.cross(Vec3::Y) * 0.68;
        let ring = [a, b, -a, -b];
        let foot = base - Vec3::Y * (scale * 0.5);
        let tip = base + Vec3::Y * (scale * 0.46);
        for i in 0..4 {
            let p = ring[i];
            let q = ring[(i + 1) % 4];
            self.quad(
                out,
                [foot + q, foot + p, tip + p * 0.45, tip + q * 0.45],
                super::UV,
                paint,
            );
        }
        self.quad(
            out,
            [0, 3, 2, 1].map(|i| tip + ring[i] * 0.45),
            super::UV,
            paint,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_follow_folded_triangles_without_floating_over_the_diagonal() {
        let top = [Vec3::ZERO, Vec3::X, Vec3::ONE, Vec3::Z];
        assert_eq!(sample(top, 0.75, 0.25), Vec3::new(0.75, 0.25, 0.25));
        assert_eq!(sample(top, 0.25, 0.75), Vec3::new(0.25, 0.25, 0.75));
        assert_eq!(sample(top, 0.5, 0.5), Vec3::splat(0.5));
        assert_eq!(contact(top, Vec3::new(0.25, 5., 0.75)), Some(0.25));
        assert_eq!(contact(top, Vec3::new(0.75, -5., 0.25)), Some(0.25));
        assert_eq!(contact(top, Vec3::new(-0.01, 1., 0.25)), None);
        assert!(!unfolded([Vec3::ZERO, Vec3::X, Vec3::ONE, Vec3::X]));
    }
}
