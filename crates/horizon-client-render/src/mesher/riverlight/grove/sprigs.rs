//! A botanical scan folds about its stem. The anchor is measured in
//! texture space for each Riverlight plate (Sprigs.java, Angais ce76e9c).
use super::form::{Species, direction, unit};
use super::{Paint, SectionMesh, Site, Vec3};
use std::f32::consts::FRAC_PI_2;

#[derive(Default)]
pub(in crate::mesher::riverlight) struct Sprigs {
    birch: [Option<u16>; 4],
    oak: [Option<u16>; 3],
    birch_crown: [Option<u16>; 3],
    oak_crown: [Option<u16>; 4],
    spruce_crown: [Option<u16>; 2],
    jungle_crown: [Option<u16>; 2],
}

impl Sprigs {
    pub(in crate::mesher::riverlight) fn load(
        mut layer: impl FnMut(&str) -> Option<u16>,
        enabled: bool,
    ) -> Self {
        if !enabled {
            return Self::default();
        }
        Self {
            birch: [
                "minecraft:block/ms_birch_spray",
                "minecraft:block/ms_birch_frond",
                "minecraft:block/ms_birch_lace",
                "minecraft:block/ms_birch_tails",
            ]
            .map(&mut layer),
            oak: [
                "minecraft:block/ms_oak_spray",
                "minecraft:block/ms_oak_spread",
                "minecraft:block/ms_oak_lace",
            ]
            .map(&mut layer),
            birch_crown: [
                "minecraft:block/ms_birch_leaves_a",
                "minecraft:block/ms_birch_leaves_b",
                "minecraft:block/ms_birch_leaves_d",
            ]
            .map(&mut layer),
            spruce_crown: [
                "minecraft:block/ms_spruce_leaves_a",
                "minecraft:block/ms_spruce_leaves_b",
            ]
            .map(&mut layer),
            jungle_crown: [
                "minecraft:block/ms_jungle_leaves_a",
                "minecraft:block/ms_jungle_leaves_b",
            ]
            .map(&mut layer),
            oak_crown: [
                "minecraft:block/ms_oak_leaves_a",
                "minecraft:block/ms_oak_leaves_b",
                "minecraft:block/ms_oak_leaves_c",
                "minecraft:block/ms_oak_leaves_d",
            ]
            .map(&mut layer),
        }
    }

    pub(super) fn crown(&self, layer: u16) -> Option<Species> {
        let id = Some(layer);
        if self.birch_crown.contains(&id) || self.birch.contains(&id) {
            Some(Species::Birch)
        } else if self.oak_crown.contains(&id) || self.oak.contains(&id) {
            Some(Species::Oak)
        } else if self.spruce_crown.contains(&id) {
            Some(Species::Spruce)
        } else if self.jungle_crown.contains(&id) {
            Some(Species::Jungle)
        } else {
            None
        }
    }
}

struct Plate {
    layer: u16,
    anchor: [f32; 2],
    scale: f32,
    hinge: f32,
}

impl Sprigs {
    fn plate(&self, species: Species, rising: bool, choice: f32, size: f32) -> Option<Plate> {
        let (layer, u, v, scale) = match species {
            Species::Birch if rising && self.birch[1].is_some() => {
                (self.birch[1], 0.514, 0.957, 1.09 + 0.38 * size)
            }
            Species::Birch if choice < 0.46 && self.birch[2].is_some() => {
                (self.birch[2], 0.514, 0., 1.03 + 0.49 * size)
            }
            Species::Birch if choice < 0.86 && self.birch[3].is_some() => {
                (self.birch[3], 0.491, 0., 1.10 + 0.47 * size)
            }
            Species::Birch => (self.birch[0], 0.507, 0., 0.59 + 0.35 * size),
            Species::Oak if choice < 0.31 && self.oak[1].is_some() => {
                (self.oak[1], 0.026, 0.404, 0.85 + 0.37 * size)
            }
            Species::Oak if choice < 0.64 && self.oak[2].is_some() => {
                (self.oak[2], 0.508, 1., 0.66 + 0.41 * size)
            }
            Species::Oak => (self.oak[0], 0.142, 0.939, 0.63 + 0.33 * size),
            _ => return None,
        };
        let hinge = if species == Species::Birch || v == 1. {
            u
        } else {
            0.5
        };
        Some(Plate {
            layer: layer?,
            anchor: [u, v],
            scale,
            hinge,
        })
    }
}

impl Plate {
    fn fold(&self, root: Vec3, across: Vec3, down: Vec3, fold: f32) -> [[Vec3; 2]; 3] {
        let normal = across.cross(down).normalize();
        let [u, v] = self.anchor;
        [0., self.hinge, 1.].map(|s| {
            let curl = ((s - self.hinge).abs() - (u - self.hinge).abs()) * fold;
            [0., 1.]
                .map(|t| root + (across * (s - u) + down * (t - v) + normal * curl) * self.scale)
        })
    }
}

impl Site<'_> {
    pub(super) fn spray(
        &self,
        out: &mut SectionMesh,
        species: Species,
        [from, root]: [Vec3; 2],
        key: u32,
        light: u16,
    ) {
        let rand = |i: u32| unit(key.wrapping_add(i));
        let birch = species == Species::Birch;
        let rising = birch && (root.y > from.y + 0.04 || rand(0) > 0.89);
        let Some(plate) = self
            .landscape
            .sprigs
            .plate(species, rising, rand(11), rand(1))
        else {
            return;
        };
        let angle = (root.z - from.z).atan2(root.x - from.x);
        let yaw = angle + (rand(2) - 0.5) * 2.1;
        let across = direction(if birch { yaw + FRAC_PI_2 } else { yaw });
        let bias = if rising {
            -0.82
        } else if birch {
            0.18
        } else {
            -0.34
        };
        let down =
            (-Vec3::Y + direction(angle) * bias + across * (0.42 * (rand(3) - 0.5))).normalize();
        let wings = plate.fold(root, across, down, 0.29 + 0.38 * rand(4));
        let paint = Paint {
            layer: plate.layer,
            light,
            tint: 0xffffff,
            opaque: false,
        };
        let seam = 0.002 + plate.hinge * 0.996;
        for (i, [left, right]) in [[0.002, seam], [seam, 0.998]].into_iter().enumerate() {
            self.sheet_uv(
                out,
                [wings[i][0], wings[i][1], wings[i + 1][1], wings[i + 1][0]],
                [[left, 0.002], [left, 0.998], [right, 0.998], [right, 0.002]],
                paint,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folded_scans_keep_the_cut_stem_on_the_twig() {
        let plates = Sprigs::load(|_| Some(2), true);
        let twig = Vec3::new(1., 2., 3.);
        for kind in [Species::Birch, Species::Oak] {
            for choice in [0.15, 0.5, 0.8, 0.97] {
                for rising in [false, true] {
                    let scan = plates.plate(kind, rising, choice, 0.62).unwrap();
                    let wings = scan.fold(twig, Vec3::X, Vec3::NEG_Y, 0.54);
                    let [u, v] = scan.anchor;
                    let mid = |i: usize| wings[i][0].lerp(wings[i][1], v);
                    let cut = mid(0).lerp(mid(1), u / scan.hinge);
                    assert!(cut.distance(twig) < 0.00001);
                    assert!((mid(0) - mid(1)).cross(mid(2) - mid(1)).length_squared() > 1e-5);
                }
            }
        }
    }
}
