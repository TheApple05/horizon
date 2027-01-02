//! Sampling the emitted triangles (including their actual diagonal) keeps
//! stems, basal rosettes and stones seated on the terrain after deformation.
use super::{IVec3, Kind, Paint, SectionMesh, Sediment, Site, Vec3, mix};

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

pub(super) fn sample([a, b, c, d]: [Vec3; 4], u: f32, v: f32) -> Vec3 {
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

struct Frond {
    species: usize,
    angle: f32,
    length: f32,
    lean: f32,
    fold: bool,
}

// SectionMesh.anchorAquatic follows the bed with both halves. In contrast,
// PlantAnchor.model tapers the lower dry stem to zero at its first joint.
#[derive(Clone, Copy)]
pub(super) enum Anchor {
    Dry { joint: bool },
    Wet { upper: bool },
}

impl Anchor {
    fn shift(self, corners: [Vec3; 4], d: Vec3) -> Vec3 {
        let [a, b, c, e] = corners;
        match self {
            Self::Dry { joint } => {
                let strength = if joint { 1. - d.y } else { 1. };
                let u = d.x.clamp(0.035, 0.965);
                let v = d.z.clamp(0.035, 0.965);
                // The lower diagonal seats the stem even on a rotated model.
                let forward = sample(corners, u, v);
                let reverse = sample([b, a, e, c], 1. - u, v);
                let delta = if forward.y < reverse.y {
                    forward
                } else {
                    reverse
                };
                delta * strength
            }
            Self::Wet { .. } => {
                let embed = (0.155 * (a.y + c.y - b.y - e.y).abs()).min(0.082);
                a.lerp(b, d.x).lerp(e.lerp(c, d.x), d.z) - Vec3::Y * embed
            }
        }
    }
}

impl Site<'_> {
    pub(super) fn anchor(
        &self,
        out: &mut SectionMesh,
        start: [usize; 2],
        anchor: Anchor,
        sediment: &mut Sediment<'_>,
    ) {
        let base = if matches!(anchor, Anchor::Wet { upper: true }) {
            // Require a real lower half. Every root corner then touches
            // source water, including across a section boundary. Never
            // sample a dry cliff's extra row below the two-cell padding.
            if self.at(IVec3::NEG_Y) != (Kind::Aquatic { upper: false }) {
                return;
            }
            IVec3::NEG_Y
        } else {
            IVec3::ZERO
        };
        if !self.at(base - IVec3::Y).ground() {
            return;
        }
        let first = [IVec3::ZERO, IVec3::X, IVec3::X + IVec3::Z, IVec3::Z]
            .map(|d| self.displacement(d + base, sediment));
        for group in [&mut out.solid[start[0]..], &mut out.translucent[start[1]..]] {
            for v in group {
                let p = Vec3::from_array(v.pos);
                let d = (p - self.cell.as_vec3()).clamp(Vec3::ZERO, Vec3::ONE);
                v.pos = (p + anchor.shift(first, d)).to_array();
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
            for quad in group.as_chunks_mut::<4>().0 {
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

    pub(super) fn cover(
        &self,
        out: &mut SectionMesh,
        top: [Vec3; 4],
        kind: Kind,
        tint: u32,
        shoulders: &[Option<[Vec3; 4]>; 4],
    ) {
        let light = self.light(IVec3::Y);
        let sky = light & 0xf0;
        let bank = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z]
            .into_iter()
            .any(|offset| {
                self.at(offset).source_water() || self.at(offset + IVec3::Y).source_water()
            });
        let h = self.random;
        let angle = TAU * unit(h);
        let root = sample(top, 0.20 + 0.60 * unit(h), 0.20 + 0.60 * unit(h >> 16));
        let submerged = self.at(IVec3::Y).source_water();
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
        if submerged || sky < 40 || light >> 8 > 112 {
            return;
        }
        if [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z]
            .into_iter()
            .any(|d| self.at(IVec3::Y + d) == Kind::Fixed)
        {
            return;
        }

        let cfg = &self.landscape.settings;
        if cfg.blades
            && kind == Kind::Meadow
            && let Some(layer) = self.landscape.blade
        {
            self.blades(out, top, bank, layer, light, None);
            if !bank {
                for (side, face) in shoulders.iter().enumerate() {
                    if let Some(face) = face {
                        self.blades(out, *face, false, layer, light, Some(side));
                    }
                }
            }
        }
        if !cfg.understorey || !matches!(self.at(IVec3::Y * 2), Kind::Open | Kind::Herb { .. }) {
            return;
        }
        let (patch, species) = patch_at(self.origin.x, self.origin.z);
        let lush = bank || sky < 192 || patch > 0.61;
        let shade = ((1.0 - f32::from(sky) / 240.) * 3.65).clamp(0., 1.);
        let chance = 0.084 + patch * 0.68 + shade * 0.13 + if bank { 0.14 } else { 0.0 };
        // The Java understorey avoids lamp-lit builds.
        if light >> 8 < 96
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
                self.understorey_spray(
                    out,
                    top,
                    root,
                    Frond {
                        species: i,
                        angle: theta,
                        length,
                        lean,
                        fold: j < 2 && (i < 3 || lush),
                    },
                    light,
                    tint,
                );
            }
        }
    }

    // Riverlight plants are rooted strips, split along a single UV rib for
    // broad species. Sink both sides through the deformed ground and share
    // the rib in both wind and shadow passes.
    fn understorey_spray(
        &self,
        out: &mut SectionMesh,
        top: [Vec3; 4],
        root: Vec3,
        frond: Frond,
        light: u16,
        tint: u32,
    ) {
        let Frond {
            species,
            angle,
            length,
            lean,
            fold,
        } = frond;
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
    fn jointed_stems_keep_their_seams_on_a_slope() {
        let slope = [
            Vec3::Y * 0.25,
            Vec3::Y * 0.125,
            Vec3::Y * 0.25,
            Vec3::Y * 0.125,
        ];
        let foot = Vec3::new(0.5, 0., 0.5);
        let joint = foot + Vec3::Y;
        let root = Anchor::Dry { joint: true };
        assert_eq!(root.shift(slope, joint), Vec3::ZERO);
        assert_eq!(root.shift(slope, foot), Vec3::Y * 0.125);
        let top = Anchor::Wet { upper: true }.shift(slope, foot);
        assert_eq!(Anchor::Wet { upper: false }.shift(slope, joint), top);
        // Bilinear saddle at the centre minus the original root embed.
        assert!((top.y - 0.14875).abs() < 1.0e-6);
    }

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
