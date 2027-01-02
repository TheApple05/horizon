//! Bent, tapered limbs. Adjacent bands share a transported cross-section
//! and sample the same width of bark at their joint (TreeForm, GroveRenderer).
use super::form::{Species, Tree, direction, unit};
use super::{IVec3, Kind, Paint, SectionMesh, Site, Vec3, mix};
use std::f32::consts::TAU;

struct Section {
    p: [Vec3; 4],
    u: [f32; 5],
}

fn guide(t: Vec3) -> Vec3 {
    if t.y.abs() > 0.94 {
        t.cross(Vec3::X).normalize()
    } else {
        t.cross(Vec3::Y).normalize()
    }
}

fn transport(g: Vec3, from: Vec3, to: Vec3) -> Vec3 {
    let cos = from.dot(to);
    if cos < -0.9999 {
        return guide(to);
    }
    let v = from.cross(to);
    let first = v.cross(g);
    (g + first + v.cross(first) / (1. + cos)).normalize()
}

impl Section {
    fn new(center: Vec3, tangent: Vec3, guide: Vec3, radius: f32, grain: f32) -> Self {
        let a = guide * radius;
        let b = tangent.cross(a);
        let p = [a, b, -a, -b].map(|d| center + d);
        // U covers the circumference once. Stretching a whole tile over
        // each face instead makes the bark streak along even a short fork.
        let span = (TAU * radius).clamp(0.14, 1.);
        let margin = (span * 0.5 + 0.018).min(0.5);
        let middle = grain.clamp(margin, 1. - margin);
        let u = std::array::from_fn(|i| 0.003 + 0.994 * (middle + (i as f32 * 0.25 - 0.5) * span));
        Self { p, u }
    }
}

fn sweep<const N: usize>(
    points: [Vec3; N],
    radii: [f32; N],
    key: u32,
    mut band: impl FnMut(&Section, &Section, [f32; 2]),
) -> Option<[Vec3; 4]> {
    let grain = 0.19 + 0.62 * unit(key.wrapping_add(132));
    let shift = 0.11 * (unit(key.wrapping_add(199)) - 0.5);
    let mut axis = (points[1] - points[0]).try_normalize()?;
    let mut basis = guide(axis);
    let mut previous = Section::new(points[0], axis, basis, radii[0], grain);
    let mut v = 0.997;
    for i in 1..N {
        let span = points[i] - points[i - 1];
        let left = span.try_normalize()?;
        let tangent = if i + 1 == N {
            left
        } else {
            let right = (points[i + 1] - points[i]).try_normalize()?;
            (left + right).try_normalize()?
        };
        basis = transport(basis, axis, tangent);
        axis = tangent;
        let next = Section::new(points[i], axis, basis, radii[i], grain + i as f32 * shift);
        // Begin a new tile at an elbow instead of stretching one set of
        // flecks across two or three metres of wood.
        let length = span.length().min(1.) * 0.994;
        if v - length < 0.003 {
            v = 0.997;
        }
        let end = (v - length).max(0.003);
        band(&previous, &next, [v, end]);
        previous = next;
        v = end;
    }
    Some(previous.p)
}

impl Site<'_> {
    fn branch<const N: usize>(
        &self,
        out: &mut SectionMesh,
        points: [Vec3; N],
        radii: [f32; N],
        key: u32,
        paint: Paint,
    ) {
        let end = sweep(points, radii, key, |a, b, [v0, v1]| {
            for i in 0..4 {
                let j = (i + 1) % 4;
                let uv = [
                    [a.u[i], v0],
                    [a.u[i + 1], v0],
                    [b.u[i + 1], v1],
                    [b.u[i], v1],
                ];
                self.quad(out, [a.p[i], a.p[j], b.p[j], b.p[i]], uv, paint);
            }
        });
        if let Some(tip) = end {
            self.quad(
                out,
                tip,
                [[0.45, 0.55], [0.55, 0.55], [0.55, 0.45], [0.45, 0.45]],
                paint,
            );
        }
    }

    fn clear(&self, p: Vec3) -> bool {
        let d = p.floor().as_ivec3() - self.cell;
        if d.abs().max_element() > 2 {
            return false;
        }
        if d.x == 0 && d.z == 0 && matches!(self.at(d), Kind::Stem { .. }) {
            return true;
        }
        matches!(self.at(d), Kind::Open | Kind::Leaves | Kind::Herb { .. })
    }

    fn target(&self, tree: &Tree, v: f32, angle: f32) -> Option<IVec3> {
        let layer = if tree.species == Species::Spruce {
            tree.level
        } else {
            tree.height - 3 + (3.01 * v).floor() as i32
        };
        let ring = if layer < tree.height - 1 { 2.38 } else { 1.12 };
        let rise = (layer - tree.level).clamp(0, 2);
        for radius in [ring, 1.] {
            for turn in [0., 0.43, -0.43, 0.81] {
                let offset = (direction(angle + turn) * radius).round().as_ivec3();
                let d = offset + IVec3::Y * rise;
                if self.at(d) == Kind::Leaves {
                    return Some(d);
                }
                if rise < 2 && self.at(d + IVec3::Y) == Kind::Leaves {
                    return Some(d + IVec3::Y);
                }
            }
        }
        None
    }

    pub(super) fn boughs(&self, out: &mut SectionMesh, tree: &Tree, axis: [Vec3; 2], wood: Paint) {
        let birch = tree.species == Species::Birch;
        let spruce = tree.species == Species::Spruce;
        // Don't let two rays fan back onto the same available leaf.
        // 5x5 positions on each of three levels fit in one stack mask.
        let mut occupied = 0_u128;
        tree.arms(|s, h, v, angle| {
            let Some(target) = self.target(tree, v, angle) else {
                return;
            };
            let bit = 1_u128 << (target.y * 25 + (target.z + 2) * 5 + target.x + 2);
            if occupied & bit != 0 {
                return;
            }
            let key = mix(tree.seed.wrapping_add(s * 3));
            let light = self.light(target);
            let base = axis[0].lerp(axis[1], h);
            let end = (self.cell + target).as_vec3()
                + Vec3::splat(0.5)
                + super::sprigs::shift(self.origin + target);
            let run = end - base;
            let horizontal = Vec3::new(run.x, 0., run.z);
            if horizontal.length_squared() < 0.25 {
                return;
            }
            let outward = horizontal.normalize();
            let side = outward.cross(Vec3::Y);
            let span = horizontal.length();
            if spruce {
                let age = 1. - v;
                let arc = (span * (0.037 + 0.103 * age + 0.065 * tree.random(s + 6))).min(0.44);
                let bend = (tree.random(s + 5) - 0.5) * 0.24 * span;
                let knee = base.lerp(end, 0.625) + side * bend - Vec3::Y * arc;
                if self.clear(knee) {
                    occupied |= bit;
                    let r = 0.013 + 0.022 * span;
                    self.branch(
                        out,
                        [base, knee, end],
                        [r, r * 0.6, r * 0.17],
                        key,
                        Paint { light, ..wood },
                    );
                }
                return;
            }
            let curve = if tree.random(s + 2) > 0.5 { 1. } else { -1. }
                * (0.112 + 0.155 * tree.random(s + 23))
                * (span * 0.51).min(1.);
            let radius = tree.radius(tree.level as f32 + h);
            let reach = (radius + 0.37).max(0.38 * span).min(span * 0.58);
            let rise = (0.16 + 0.273 * run.y + 0.18 * tree.random(s + 19))
                .min((reach - 0.67 * radius) * 1.21);
            let shoulder = base + outward * reach + Vec3::Y * rise + side * curve;
            let bend = (0.067 + tree.random(s + 3) * 0.27).min(0.23 * (end - shoulder).length());
            let elbow = shoulder.lerp(end, 0.54)
                + Vec3::Y * bend
                + side * (0.55 * curve + (tree.random(s + 4) - 0.5) * 0.34);
            if !self.clear(shoulder) || !self.clear(elbow) {
                return;
            }
            occupied |= bit;
            let r = (0.372 * radius).min(
                if birch { 0.113 } else { 0.134 }
                    * (1. - 0.5 * v)
                    * (0.76 + 0.56 * tree.random(s + 5)),
            );
            let shade = if birch { 0.76 } else { 0.82 } + 0.11 * tree.random(s + 6);
            let paint = Paint {
                light,
                tint: 0x010101 * (255. * shade) as u32,
                ..wood
            };
            self.branch(
                out,
                [base, shoulder, elbow, end],
                [r, r * 0.73, r * 0.43, r * 0.16],
                key,
                paint,
            );
            let sign = if key & 1 == 0 { 1. } else { -1. };
            let fork = end
                + side * (sign * (0.37 + 0.49 * tree.random(s + 8)))
                + outward * 0.28
                + Vec3::Y
                    * if birch {
                        -0.32 - 0.48 * tree.random(s + 13)
                    } else {
                        0.15
                    };
            let knee = elbow.lerp(fork, 0.5) + Vec3::Y * 0.225 + side * (sign * 0.154);
            self.spray(out, tree.species, [elbow, end], key, light);
            if r > 0.035 && self.clear(knee) && self.clear(fork) {
                let twig = key.wrapping_add(1);
                self.branch(
                    out,
                    [elbow, knee, fork],
                    [r * 0.31, r * 0.17, 0.0046],
                    twig,
                    paint,
                );
                self.spray(out, tree.species, [knee, fork], twig, light);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bark_follows_a_tapered_bend_without_twisted_or_stretched_faces() {
        let path = [
            Vec3::ZERO,
            Vec3::new(0.5, 0.7, 0.1),
            Vec3::new(1.3, 0.9, 0.4),
            Vec3::new(1.9, 0.8, 0.8),
        ];
        let mut joint = None;
        let mut segments = 0;
        let tip = sweep(path, [0.11, 0.08, 0.04, 0.016], 17, |a, b, [v0, v1]| {
            if let Some(previous) = joint {
                assert_eq!((a.p, a.u), previous);
            }
            joint = Some((b.p, b.u));
            let length = path[segments].distance(path[segments + 1]);
            assert!(((v0 - v1) / length - 1.).abs() < 0.01);
            assert!(b.u[4] - b.u[0] < a.u[4] - a.u[0]);
            for i in 0..4 {
                let j = (i + 1) % 4;
                let edge = a.p[j] - a.p[i];
                let n = edge.cross(b.p[j] - a.p[i]);
                assert!(n.dot(a.p[i] - path[segments]) > 0.);
                assert!(n.dot((b.p[j] - a.p[i]).cross(b.p[i] - a.p[i])) > 0.);
                let uv_width = a.u[i + 1] - a.u[i];
                assert!((0.9..1.3).contains(&(uv_width / edge.length())));
            }
            segments += 1;
        });
        assert_eq!(segments, 3);
        assert_eq!(tip, joint.map(|j| j.0));
    }
}
