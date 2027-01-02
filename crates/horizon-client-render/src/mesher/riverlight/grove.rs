//! Each log owns a continuous section of a deterministic stem and its
//! branches. Both workers compute the same rings on a section boundary.
//! Keep a square foot where the full block occluded the supporting ground.
mod form;
mod limbs;
mod sprigs;
use super::{IVec3, Kind, OPAQUE_LAYER, Paint, SectionMesh, Site, UV, Vec3, mix, seed};
use form::{Species, Tree, direction};
pub(super) use sprigs::Sprigs;

const NEIGHBORS: [IVec3; 4] = [IVec3::X, IVec3::Z, IVec3::NEG_X, IVec3::NEG_Z];
const SIDES: usize = 16;
const STEP: f32 = std::f32::consts::TAU / SIDES as f32;
const CENTER: Vec3 = Vec3::new(0.5, 0., 0.5);

struct Ring {
    center: Vec3,
    points: [Vec3; SIDES],
}

fn snap(v: Vec3) -> Vec3 {
    (v * 1024.).round() * (1. / 1024.)
}

impl Tree {
    fn ring(&self, cell: Vec3, offset: f32, square: bool) -> Ring {
        let h = self.level as f32 + offset;
        let base = cell + CENTER + Vec3::Y * offset;
        if square {
            let points = std::array::from_fn(|i| {
                let d = direction(STEP * i as f32);
                base + snap(d * (0.5 / d.abs().max_element()))
            });
            return Ring {
                center: base,
                points,
            };
        }
        let center = base + snap(self.drift(h));
        let radius = self.radius(h);
        let flare = (1. - h * 1.6).max(0.);
        let points = std::array::from_fn(|i| {
            let theta = STEP * i as f32;
            let third = theta * 3. + self.phase;
            let fifth = theta * 5. - h * 0.43;
            let flute = 1.
                + 0.029 * (third + h * 0.48).cos()
                + (0.031 + 0.19 * flare) * (fifth + self.phase).sin()
                + (self.random(80 + i as u32) - 0.5) * (0.07 + 0.14 * flare);
            let wave = if h == 1. {
                0.036 * third.sin() + 0.017 * fifth.sin()
            } else {
                0.
            };
            center + snap(direction(theta) * (radius * flute) + Vec3::Y * wave)
        });
        Ring { center, points }
    }
}

impl Site<'_> {
    // Only the two incident blocks and their shared halo decide whether
    // a joint meets a full cube. An occluded block must stay closed.
    fn square_joint(&self, offset: IVec3, stem: Kind) -> bool {
        if self.at(offset - IVec3::Y) != stem
            || (self.at(offset) != stem && self.at(offset) != Kind::Leaves)
        {
            return true;
        }
        [offset - IVec3::Y, offset].into_iter().any(|p| {
            NEIGHBORS.into_iter().any(|step| {
                !matches!(
                    self.at(p + step),
                    Kind::Open | Kind::Herb { .. } | Kind::Leaves
                )
            })
        })
    }

    fn band(
        &self,
        out: &mut SectionMesh,
        a: &Ring,
        b: &Ring,
        v: [f32; 2],
        paint: Paint,
        shift: usize,
    ) {
        for i in 0..SIDES {
            let j = (i + 1) % SIDES;
            let k = ((i + shift) % (SIDES / 2)) as f32;
            let u = |t: f32| 0.003 + 0.994 * t / (SIDES / 2) as f32;
            let uv = [
                [u(k + 1.), v[0]],
                [u(k), v[0]],
                [u(k), v[1]],
                [u(k + 1.), v[1]],
            ];
            let light = self.light(NEIGHBORS[((i + 2) / 4) % 4]);
            self.quad(
                out,
                [a.points[j], a.points[i], b.points[i], b.points[j]],
                uv,
                Paint { light, ..paint },
            );
        }
    }

    pub(super) fn stem(
        &self,
        out: &mut SectionMesh,
        start: [usize; 2],
        bark: u16,
        end: u16,
        distant: bool,
        tree: Tree,
    ) {
        let stem = Kind::Stem { bark, end };
        let bottom = self.square_joint(IVec3::ZERO, stem);
        let top = self.square_joint(IVec3::Y, stem);
        if bottom && top {
            return;
        }
        // Custom models, server resource overrides and translucent
        // remappings should not lose their hand-authored faces.
        if out.translucent.len() != start[1]
            || out.solid[start[0]..].iter().any(|v| {
                let layer = v.layer & !OPAQUE_LAYER;
                layer != bark && layer != end
            })
        {
            return;
        }
        let cell = self.cell.as_vec3();
        let a = tree.ring(cell, 0., bottom);
        let b = tree.ring(cell, 1., top);
        // The caller assigns provenance once all quads have been emitted.
        out.solid.truncate(start[0]);
        out.solid_tints.truncate(start[0] / 4);
        out.solid_looks.truncate(start[0] / 4);
        let rooted = tree.level == 0;
        let (trunk, limb) = match tree.species {
            Species::Birch if rooted => (self.landscape.birch[1], None),
            Species::Birch => {
                let aged = self.landscape.birch[2];
                let use_aged = tree.level == 1 || tree.random(600 + tree.level as u32) > 0.34;
                (if use_aged { aged } else { None }, aged)
            }
            Species::Oak => (
                if rooted { self.landscape.oak[1] } else { None },
                self.landscape.oak[2],
            ),
            _ => (None, None),
        };
        let paint = Paint {
            layer: trunk.unwrap_or(bark),
            light: self.light(IVec3::Y),
            tint: 0xffffff,
            opaque: true,
        };
        let shift = (tree.seed as usize) & 7;
        if rooted {
            // No extra buried faces: the underlying terrain still has its
            // hidden top removed. The first rounded band meets that square.
            let foot = tree.ring(cell, 0.31, false);
            if distant {
                self.band(out, &a, &foot, [0.997, 0.58], paint, shift);
            } else {
                let skirt = tree.ring(cell, 0.108, false);
                self.band(out, &a, &skirt, [0.997, 0.755], paint, shift);
                self.band(out, &skirt, &foot, [0.755, 0.58], paint, shift);
            }
            self.band(out, &foot, &b, [0.58, 0.003], paint, shift);
        } else {
            self.band(out, &a, &b, [0.997, 0.003], paint, shift);
        }
        if self.at(IVec3::Y) != stem {
            let cap = Paint {
                layer: end,
                ..paint
            };
            if top {
                self.quad(out, [2, 14, 10, 6].map(|i| b.points[i]), UV, cap);
            } else {
                for i in (0..SIDES).step_by(2) {
                    let point = |j: usize| b.points[j % SIDES];
                    let uv = |j: usize| {
                        let v = direction(STEP * (j % SIDES) as f32);
                        [0.5 + 0.48 * v.x, 0.5 + 0.48 * v.z]
                    };
                    self.quad(
                        out,
                        [b.center, point(i + 2), point(i + 1), point(i)],
                        [[0.5, 0.5], uv(i + 2), uv(i + 1), uv(i)],
                        cap,
                    );
                }
            }
        }
        if !distant && !top {
            self.boughs(
                out,
                &tree,
                [a.center, b.center],
                Paint {
                    layer: limb.unwrap_or(bark),
                    ..paint
                },
            );
        }
    }

    pub(super) fn crown(
        &self,
        out: &mut SectionMesh,
        start: [usize; 2],
        distant: bool,
        tint: Option<u32>,
    ) {
        // Riverlight's leaves are folded scans, not cube faces. Transform
        // every plate about the same centre to keep its folded ribs intact.
        let species = out
            .solid
            .get(start[0])
            .or_else(|| out.translucent.get(start[1]))
            .and_then(|v| self.landscape.sprigs.crown(v.layer & !OPAQUE_LAYER));
        if let Some(species) = species {
            let center = self.cell.as_vec3() + Vec3::splat(0.5);
            let target = center + sprigs::shift(self.origin);
            let exposed = self.at(IVec3::NEG_Y) == Kind::Open;
            let height = if !exposed {
                1.
            } else if species == Species::Birch {
                1.135
            } else {
                1.05
            };
            let scale = Vec3::new(1.055, height, 1.055);
            for group in [&mut out.solid[start[0]..], &mut out.translucent[start[1]..]] {
                for v in group {
                    v.pos = (target + (Vec3::from_array(v.pos) - center) * scale).to_array();
                }
            }
            if !distant && exposed && self.random & 3 == 0 {
                let root = target - Vec3::Y * 0.21;
                let from = target
                    - direction(self.random as f32 * (std::f32::consts::TAU / u32::MAX as f32))
                        * 0.35;
                self.spray(
                    out,
                    species,
                    [from, root],
                    self.random,
                    self.light(IVec3::NEG_Y),
                );
            }
            return;
        }
        let offsets: [Vec3; 8] = std::array::from_fn(|i| {
            let i = i as i32;
            self.crown_offset(IVec3::new(i & 1, (i >> 2) & 1, (i >> 1) & 1))
        });
        let mut sprig = None;
        for group in [&mut out.solid[start[0]..], &mut out.translucent[start[1]..]] {
            for quad in group.as_chunks_mut::<4>().0 {
                for v in &mut *quad {
                    let p = Vec3::from_array(v.pos);
                    // The pack's folded crown cards extend past the block
                    // frame. Both windings must bend with the same field.
                    let d = (p - self.cell.as_vec3()).clamp(Vec3::ZERO, Vec3::ONE);
                    let plane = |i: usize| {
                        offsets[i]
                            .lerp(offsets[i + 1], d.x)
                            .lerp(offsets[i + 2].lerp(offsets[i + 3], d.x), d.z)
                    };
                    v.pos = (p + plane(0).lerp(plane(4), d.y)).to_array();
                }
                if !distant && sprig.is_none() && self.random & 1 != 0 {
                    let [a, b, c, d] = std::array::from_fn(|i| Vec3::from_array(quad[i].pos));
                    let normal = (b - a).cross(c - a).normalize_or_zero();
                    if normal.length_squared() < 0.9 {
                        continue;
                    }
                    let face = normal.round().as_ivec3();
                    if self.at(face) != Kind::Open {
                        continue;
                    }
                    let p = (a + b + c + d) * 0.25;
                    let paint = Paint {
                        layer: quad[0].layer & !OPAQUE_LAYER,
                        tint: tint.unwrap_or(0xffffff),
                        light: quad[0].light,
                        opaque: false,
                    };
                    sprig = Some((p, normal, paint));
                }
            }
        }
        if let Some((p, normal, paint)) = sprig {
            let tangent = normal.any_orthonormal_vector();
            let tip = p + normal * 0.48 - Vec3::Y * 0.115;
            for side in [tangent, normal.cross(tangent)] {
                self.sheet(
                    out,
                    [
                        p - side * 0.13,
                        p + side * 0.13,
                        tip + side * 0.29,
                        tip - side * 0.29,
                    ],
                    paint,
                );
            }
        }
    }

    fn crown_offset(&self, corner: IVec3) -> Vec3 {
        let mut gradient = Vec3::ZERO;
        let mut count = 0;
        for i in 0..8 {
            let d = IVec3::new(i & 1, (i >> 2) & 1, (i >> 1) & 1);
            match self.at(corner + d - IVec3::ONE) {
                Kind::Open | Kind::Herb { .. } => {}
                Kind::Leaves => {
                    gradient += d.as_vec3() * 2. - Vec3::ONE;
                    count += 1;
                }
                _ => return Vec3::ZERO,
            }
        }
        if count == 8 {
            return Vec3::ZERO;
        }
        let h = seed((self.origin + corner).to_array());
        let noise = Vec3::new(
            (h & 255) as f32,
            ((h >> 8) & 255) as f32,
            ((h >> 16) & 255) as f32,
        ) * (1. / 255.)
            - Vec3::splat(0.5);
        let shift = gradient.normalize_or_zero() * ((4 - count) as f32 * 0.067) + noise * 0.26;
        (shift * 1024.).round() * (1. / 1024.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rings_join_across_section_boundaries_and_leave_the_footprint_intact() {
        let root = IVec3::new(-12, -3, 106);
        let lower = Tree::new(root, 2, 7, Species::Birch);
        let upper = Tree::new(root, 3, 7, Species::Birch);
        let top = lower.ring(Vec3::Y * 15., 1., false);
        let bottom = upper.ring(Vec3::ZERO, 0., false);
        for (a, b) in top.points.into_iter().zip(bottom.points) {
            assert_eq!(a - Vec3::Y * 16., b);
        }
        let foot = Tree::new(root, 0, 7, Species::Birch).ring(Vec3::ZERO, 0., true);
        assert_eq!(foot.points[2], Vec3::X + Vec3::Z);
        assert_eq!(foot.points[10], Vec3::ZERO);
        assert!(
            foot.points
                .iter()
                .all(|p| p.x == 0. || p.x == 1. || p.z == 0. || p.z == 1.)
        );
    }
}
