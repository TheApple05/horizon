//! Compound oak limbs and exposed roots from Angais TreeForm.
use super::forest::{Host, Link};
use super::form::{Tree, direction};
use super::{
    CENTER, Forest, IVec3, Kind, NEIGHBORS, Paint, SectionMesh, Site, Species, UV, Vec3, snap,
};
use std::f32::consts::TAU;

impl Host {
    // A link and its children may be owned by different sections. Resolve
    // their shared joint in tree coordinates before adding a section offset.
    fn node(&self, link: Link) -> Vec3 {
        let p = link.position - self.root;
        let h = p.y as f32;
        if link.distance == 0 {
            let offset = self.tree.drift(h).lerp(self.tree.drift(h + 1.), 0.16);
            return snap(offset + Vec3::Y * (h + 0.16));
        }
        let key = (p.x * 269 + p.y * 977 + p.z * 661) as u32;
        let rng = |i| self.tree.random(key.wrapping_add(i)) - 0.5;
        snap(
            p.as_vec3()
                + Vec3::new(
                    0.29 * rng(0),
                    0.37 + (0.083 * f32::from(link.distance)).min(0.42) + 0.16 * rng(1),
                    0.29 * rng(2),
                ),
        )
    }
}

impl Site<'_> {
    pub(super) fn oak_limb(
        &self,
        out: &mut SectionMesh,
        (host, parent, link): (Host, Link, Link),
        bark: u16,
        distant: bool,
        forest: &mut Forest<'_>,
    ) {
        let p = link.position - host.root;
        let root = (self.cell - p).as_vec3() + CENTER;
        let start = root + host.node(parent);
        let end = root + host.node(link);
        let tangent = (end - start).normalize();
        let side = tangent.cross(Vec3::Y).normalize_or_zero();
        let key = p.x * 193 + p.y * 257 + p.z * 907;
        let rand = |i| host.tree.random((key as u32).wrapping_add(i));
        let r = 0.19 / (1. + 0.24 * f32::from(link.distance));
        let a = start - tangent * 0.064;
        let b = end + tangent * 0.045;
        let light = NEIGHBORS
            .into_iter()
            .chain([IVec3::Y, IVec3::NEG_Y])
            .map(|d| self.light(d))
            .max()
            .unwrap_or_default();
        let paint = Paint {
            layer: self.landscape.oak_limb.unwrap_or(bark),
            tint: 0xe5e5e5,
            light,
            opaque: true,
        };
        if distant {
            let tip = if link.terminal { 0.73 } else { 1.04 };
            self.branch(out, [a, b], [r * 1.19, r * tip], key as u32, paint);
        } else {
            let mid = start.lerp(end, 0.53)
                + Vec3::Y * (0.03 + 0.091 * rand(0))
                + side * (0.17 * (rand(1) - 0.5));
            let tip = if link.terminal { 0.66 } else { 0.92 };
            self.branch(
                out,
                [a, mid, b],
                [r * 1.12, r * 0.98, r * tip],
                key as u32,
                paint,
            );
        }
        if !link.terminal {
            return;
        }
        let mut targets = 0_u32;
        let kinds = &self.landscape.kinds;
        for i in 0..12 {
            let angle = host.tree.phase + key as f32 * 0.23 + i as f32 * 2.399_963_1;
            let d = (direction(angle) * 1.34).round().as_ivec3() + IVec3::Y * (1 + i % 3);
            let bit = 1 << (d.x + 1 + 3 * (d.z + 1) + 9 * (d.y - 1));
            let pos = self.origin + d;
            if targets & bit != 0 || forest.at(kinds, pos) != Kind::Leaves(Species::Oak) {
                continue;
            }
            let shift = forest
                .host(kinds, pos, Species::Oak)
                .map_or(Vec3::Y * 0.5, |owner| {
                    let rel = pos - owner.root;
                    snap(owner.tree.crown(rel) - rel.as_vec3())
                });
            let tip = (self.cell + d).as_vec3() + CENTER + shift;
            let elbow = end.lerp(tip, 0.51)
                + Vec3::Y * 0.14
                + direction(angle + 1.57) * (0.48 * (rand(i as u32) - 0.5));
            let mid = self.origin + (elbow.floor().as_ivec3() - self.cell);
            if mid != self.origin
                && !matches!(
                    forest.at(kinds, mid),
                    Kind::Leaves(_) | Kind::Open | Kind::Herb { .. }
                )
            {
                continue;
            }
            let salt = (key + i) as u32;
            if distant {
                self.branch(out, [end, tip], [r * 0.74, 0.007], salt, paint);
            } else {
                self.branch(
                    out,
                    [end, elbow, tip],
                    [r * 0.68, r * 0.41, 0.007],
                    salt,
                    paint,
                );
            }
            targets |= bit;
            if targets.count_ones() == 3 {
                break;
            }
        }
    }

    pub(super) fn roots(&self, out: &mut SectionMesh, tree: &Tree, paint: Paint) {
        let base = self.cell.as_vec3() + CENTER;
        for i in 0..6 {
            let s = 50 + 3 * i;
            let dir = direction(tree.phase + i as f32 * TAU / 6. + (tree.random(s) - 0.5) * 0.73);
            let side = dir.cross(Vec3::Y);
            let length = 0.57 + tree.random(s + 1) * 0.66;
            let foot =
                dir * (length * 1.23).min(1.165) + side * ((tree.random(s + 1) - 0.5) * 0.27);
            let d = foot.round().as_ivec3();
            if !self.at(d - IVec3::Y).ground()
                || !matches!(self.at(d), Kind::Open | Kind::Herb { .. })
            {
                continue;
            }
            let h = 0.17 + 0.37 * tree.random(s + 2);
            let a = base + tree.drift(h) + Vec3::Y * h + dir * (tree.width * 0.52);
            let b = base
                + dir * (length * 0.49)
                + Vec3::Y * 0.065
                + side * ((tree.random(s + 2) - 0.5) * 0.17);
            let c = base + foot - Vec3::Y * 0.385;
            let width = tree.width * (0.64 + 0.48 * tree.random(s + 3));
            let tint = if tree.species == Species::Birch {
                0xa3a3a3
            } else {
                0xc4c4c4
            };
            self.branch(
                out,
                [a, b, c],
                [width * 0.54, width * 0.35, 0.016],
                tree.seed.wrapping_add(s),
                Paint {
                    light: self.light(d),
                    tint,
                    ..paint
                },
            );
        }
    }

    // The old log occluded this face. Its replacement is narrower at
    // waist height. Restore the wall of the bank beside the rounded foot.
    pub(super) fn reveal_soil(&self, out: &mut SectionMesh) {
        for d in NEIGHBORS {
            let name = match self.at(d) {
                Kind::Meadow => "minecraft:block/grass_block_side",
                Kind::Soil => "minecraft:block/dirt",
                Kind::Sand => "minecraft:block/sand",
                Kind::Rock => "minecraft:block/stone",
                _ => continue,
            };
            let layers = &self.mesher.render.sprite_layers;
            let Some(layer) = layers
                .get(name)
                .or_else(|| layers.get("minecraft:block/dirt"))
                .and_then(|&id| u16::try_from(id).ok())
            else {
                continue;
            };
            let p = self.cell.as_vec3() + CENTER + d.as_vec3() * 0.5;
            let t = d.as_vec3().cross(Vec3::Y) * 0.5;
            self.quad(
                out,
                [p - t, p + t, p + t + Vec3::Y, p - t + Vec3::Y],
                UV,
                Paint {
                    layer,
                    light: self.light(d + IVec3::Y),
                    tint: 0xffffff,
                    opaque: true,
                },
            );
        }
    }
}
