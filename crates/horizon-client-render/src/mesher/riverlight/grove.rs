//! Vertical trunks are swept through shared horizontal rings. A square
//! junction against a full cube prevents the soil that it occludes showing
//! a hole. Persistent leaves and non-upright logs keep their baked models.
use super::{IVec3, Kind, OPAQUE_LAYER, Paint, SectionMesh, Site, UV, Vec3, mix, seed};

const NEIGHBORS: [IVec3; 4] = [IVec3::X, IVec3::Z, IVec3::NEG_X, IVec3::NEG_Z];

// Clockwise in XZ when viewed along -Y with +Z down the page.
const RING: [[f32; 2]; 8] = [
    [1., 0.],
    [1., 1.],
    [0., 1.],
    [-1., 1.],
    [-1., 0.],
    [-1., -1.],
    [0., -1.],
    [1., -1.],
];

fn joint(pos: Vec3, world: IVec3, radius: f32) -> [Vec3; 8] {
    let hash = seed(world.to_array());
    let center = pos + Vec3::new(0.5, 0., 0.5);
    if radius == 0.0 {
        return RING.map(|[x, z]| center + Vec3::new(x * 0.5, 0., z * 0.5));
    }
    // Snap ring vertices to a shared binary lattice. A column spanning a
    // section boundary must not depend on either worker's origin.
    let lean = Vec3::new((hash & 255) as f32 - 127.5, 0., (hash >> 24) as f32 - 127.5) * 0.00036;
    std::array::from_fn(|i| {
        let [x, z] = RING[i];
        let variation = 0.955 + 0.09 * ((hash >> (i * 3)) & 7) as f32 / 7.;
        let d = Vec3::new(x, 0., z).normalize() * (radius * variation) + lean;
        center + (d * 1024.).round() * (1. / 1024.)
    })
}

impl Site<'_> {
    // A beam or freestanding post must retain its ordinary block model.
    // Search only the job's immutable centre column. Both sides of a
    // section boundary see the same tree from root to crown.
    pub(super) fn is_tree(&self, center: &super::Chunk, stem: Kind) -> bool {
        let end = |direction: i32| {
            (1..=40)
                .map(|distance| {
                    let y = self.origin.y.saturating_add(distance * direction);
                    let state = center.get(self.cell.x, y, self.cell.z) as usize;
                    if self.mesher.hidden_states.get(state) == Some(&true) {
                        Kind::Fixed
                    } else {
                        self.landscape
                            .kinds
                            .get(state)
                            .copied()
                            .unwrap_or(Kind::Fixed)
                    }
                })
                .find(|k| *k != stem)
        };
        end(1) == Some(Kind::Leaves) && end(-1).is_some_and(Kind::ground)
    }

    // Each joint uses only the two adjoining blocks and their shared halo.
    // The result is unchanged when either side is built by a different job.
    fn joint_radius(&self, offset: IVec3, stem: Kind) -> f32 {
        let lower = offset - IVec3::Y;
        let upper = offset;
        let tip = self.at(upper) == Kind::Leaves;
        if self.at(lower) != stem || self.at(upper) != stem && !tip {
            return 0.;
        }
        let mut leaves = 0;
        for y in [lower, upper] {
            for step in NEIGHBORS {
                match self.at(y + step) {
                    Kind::Leaves => leaves += 1,
                    Kind::Open | Kind::Herb { .. } => {}
                    _ => return 0.,
                }
            }
        }
        if tip {
            return 0.17;
        }
        if leaves != 0 {
            return 0.255 - 0.009 * leaves as f32;
        }
        if self.at(lower - IVec3::Y).ground() {
            return 0.354;
        }
        if matches!(self.at(lower - IVec3::Y), Kind::Stem { .. })
            && matches!(self.at(upper + IVec3::Y), Kind::Stem { .. } | Kind::Leaves)
        {
            return 0.305;
        }
        0.
    }

    pub(super) fn stem(
        &self,
        out: &mut SectionMesh,
        start: [usize; 2],
        bark: u16,
        end: u16,
        distant: bool,
    ) {
        let stem = Kind::Stem { bark, end };
        let bottom = self.joint_radius(IVec3::ZERO, stem);
        let top = self.joint_radius(IVec3::Y, stem);
        if bottom == 0.0 && top == 0.0 {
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
        let a = joint(cell, self.origin, bottom);
        let b = joint(cell + Vec3::Y, self.origin + IVec3::Y, top);
        // Provenance and owner tags are assigned by the caller, once all
        // quads of this block (including any branches) have been emitted.
        out.solid.truncate(start[0]);
        out.solid_tints.truncate(start[0] / 4);
        out.solid_looks.truncate(start[0] / 4);
        let rooted = self.at(IVec3::NEG_Y).ground();
        let (trunk, limb) = if self.landscape.birch[0] == Some(bark) {
            let base = if rooted { 1 } else { 2 };
            (self.landscape.birch[base], self.landscape.birch[2])
        } else if self.landscape.oak[0] == Some(bark) {
            (
                if rooted { self.landscape.oak[1] } else { None },
                self.landscape.oak[2],
            )
        } else {
            (None, None)
        };
        let paint = Paint {
            layer: trunk.unwrap_or(bark),
            light: self.light(IVec3::Y),
            tint: 0xffffff,
            opaque: true,
        };
        for i in 0usize..8 {
            let j = (i + 1) % 8;
            let u = (i % 4) as f32 * 0.25;
            let uv = [[u + 0.25, 1.], [u, 1.], [u, 0.], [u + 0.25, 0.]];
            let light = self.light(NEIGHBORS[i.div_ceil(2) % 4]);
            let tone = 228 + (mix(self.random.wrapping_add(i as u32)) % 28);
            let side = Paint {
                light,
                tint: 0x010101 * tone,
                ..paint
            };
            self.quad(out, [a[j], a[i], b[i], b[j]], uv, side);
        }
        for (up, ring, step) in [(true, b, IVec3::Y), (false, a, IVec3::NEG_Y)] {
            if self.at(step) == stem {
                continue;
            }
            let cap = Paint {
                layer: end,
                light: self.light(step),
                ..paint
            };
            if self.at(step).ground() {
                // The full-cube floor was culled under the wood, and this
                // square-ended root covers its opening.
                continue;
            }
            let points = if up {
                [0, 7, 6, 5, 4, 3, 2, 1]
            } else {
                [0, 1, 2, 3, 4, 5, 6, 7]
            };
            if (if up { top } else { bottom }) == 0.0 {
                self.quad(out, [1, 3, 5, 7].map(|i| ring[points[i]]), UV, cap);
            } else {
                for indices in [[0, 1, 2, 3], [0, 3, 4, 7], [7, 4, 5, 6]] {
                    let ids = indices.map(|i| points[i]);
                    let uv = ids.map(|i| [RING[i][0] * 0.5 + 0.5, RING[i][1] * 0.5 + 0.5]);
                    self.quad(out, ids.map(|i| ring[i]), uv, cap);
                }
            }
        }
        if distant {
            return;
        }
        for (i, step) in NEIGHBORS.into_iter().enumerate() {
            if self.at(step) == Kind::Leaves
                || self.at(step) == Kind::Open && self.at(step + IVec3::Y) == Kind::Leaves
            {
                let dx = step.as_vec3();
                let tangent = dx.cross(Vec3::Y);
                let shift = ((self.random >> (i * 6)) & 63) as f32 * 0.005 - 0.1575;
                let base = cell + Vec3::new(0.5, 0.31 + shift, 0.5);
                let rise = if self.at(step) == Kind::Leaves {
                    0.52
                } else {
                    1.04
                };
                let end = base + dx * 0.88 + tangent * shift + Vec3::Y * rise;
                let paint = Paint {
                    layer: limb.unwrap_or(bark),
                    light: self.light(step),
                    ..paint
                };
                self.branch(out, base, end, paint);
            }
        }
    }

    fn branch(&self, out: &mut SectionMesh, base: Vec3, end: Vec3, paint: Paint) {
        let axis = (end - base).normalize();
        let tangent = axis.cross(Vec3::Y).normalize();
        let bitangent = axis.cross(tangent);
        let axes = [tangent, bitangent, -tangent, -bitangent];
        let start = axes.map(|d| base + d * 0.114);
        let stop = axes.map(|d| end + d * 0.038);
        for i in 0..4 {
            let j = (i + 1) % 4;
            self.quad(out, [start[i], start[j], stop[j], stop[i]], UV, paint);
        }
        self.quad(out, stop, UV, paint);
    }

    pub(super) fn crown(
        &self,
        out: &mut SectionMesh,
        start: [usize; 2],
        distant: bool,
        tint: Option<u32>,
    ) {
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
        let world = IVec3::new(-12, 0, 106);
        let top = joint(Vec3::Y * 16., world, 0.31);
        let bottom = joint(Vec3::ZERO, world, 0.31);
        for (a, b) in top.into_iter().zip(bottom) {
            assert_eq!(a - Vec3::Y * 16., b);
            assert!((0.0..1.0).contains(&b.x) && (0.0..1.0).contains(&b.z));
        }
        let foot = joint(Vec3::ZERO, world, 0.);
        assert_eq!(foot[1], Vec3::X + Vec3::Z);
        assert_eq!(foot[5], Vec3::ZERO);
    }
}
