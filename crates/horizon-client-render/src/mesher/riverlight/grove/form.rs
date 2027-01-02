//! Seed, spine, fluting and branch layout from Riverlight Grove's TreeForm
//! (Angais ce76e9c). All height parameters are relative to the same root.
use super::{IVec3, Vec3, mix};
use std::f32::consts::{FRAC_PI_2, TAU};

const GOLDEN: f32 = 2.399_963_1;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::mesher::riverlight) enum Species {
    Birch,
    Oak,
    Spruce,
    Jungle,
    Other,
}

impl Species {
    pub(in crate::mesher::riverlight) fn from_name(name: &str) -> Self {
        match name {
            "birch_log" | "birch_leaves" => Self::Birch,
            "oak_log" | "oak_leaves" => Self::Oak,
            "spruce_log" | "spruce_leaves" => Self::Spruce,
            "jungle_log" | "jungle_leaves" => Self::Jungle,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Tree {
    pub(super) level: i32,
    pub(super) height: i32,
    pub(super) species: Species,
    pub(super) seed: u32,
    pub(super) phase: f32,
    pub(super) width: f32,
    lean: Vec3,
    bend: Vec3,
}

pub(super) fn direction(angle: f32) -> Vec3 {
    let (z, x) = angle.sin_cos();
    Vec3::new(x, 0., z)
}

pub(super) fn smooth(x: f32) -> f32 {
    let t = x.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

pub(super) fn unit(key: u32) -> f32 {
    (mix(key) >> 8) as f32 * (1. / 16_777_216.)
}

fn random(seed: u32, i: u32) -> f32 {
    unit(seed.wrapping_add(i.wrapping_mul(0x9e37_79b9)))
}

impl Tree {
    pub(super) fn new(root: IVec3, level: i32, height: i32, species: Species) -> Self {
        let seed = mix(mix((root.x as u32).wrapping_mul(0x2269_ae5d))
            .wrapping_add((root.z as u32).wrapping_mul(0x581b_c7f1))
            .wrapping_add((root.y as u32).wrapping_mul(0x175c_5479)));
        let phase = random(seed, 0) * TAU;
        let (base, sway) = match species {
            Species::Birch => (0.207, 1.),
            Species::Spruce => (0.242, 0.32),
            Species::Oak => (0.248, 1.),
            Species::Jungle | Species::Other => (0.274, 0.58),
        };
        let width = base + 0.048 * random(seed, 1) + 0.009 * (height - 4).min(6) as f32;
        let lean = direction(phase)
            * ((0.082 * height as f32).min(0.68) * (0.49 + 0.71 * random(seed, 2)) * sway);
        let bend = direction(phase + 2.13)
            * ((0.119 + 0.071 * random(seed, 3))
                * sway
                * if species == Species::Oak { 1.19 } else { 1. });
        Self {
            level,
            height,
            species,
            seed,
            phase,
            width,
            lean,
            bend,
        }
    }

    pub(super) fn random(&self, i: u32) -> f32 {
        random(self.seed, i)
    }

    pub(super) fn drift(&self, h: f32) -> Vec3 {
        let f = h / self.height as f32;
        let k = smooth((h - 0.3) * 0.5)
            * match self.species {
                Species::Spruce => 0.24,
                Species::Jungle | Species::Other => 0.61,
                _ => 1.,
            };
        let kick = Vec3::new(
            0.058 * (2.4 * h + self.phase).sin(),
            0.,
            0.068 * (1.82 * h + self.phase).cos(),
        );
        self.lean * f + self.bend * ((f * 5.7 + self.phase).sin() - self.phase.sin()) + kick * k
    }

    pub(super) fn radius(&self, h: f32) -> f32 {
        let f = h / self.height as f32;
        let butt = 0.52 * (-h * 3.8).exp();
        let taper = if self.species == Species::Spruce {
            0.705 * f + 0.12 * smooth((f - 0.78) / 0.22)
        } else {
            0.31 * f + 0.61 * smooth((f - 0.44) / 0.6)
        };
        self.width * (1.07 + butt - taper)
    }

    // TreeForm.crown is evaluated in the same root coordinates by both
    // the leaf block and the arm seeking it, even across a chunk boundary.
    pub(super) fn crown(&self, p: IVec3) -> Vec3 {
        let key = (p.x * 167 + p.y * 607 + p.z * 131) as u32;
        let rng = |salt: u32| self.random(key.wrapping_add(salt)) - 0.5;
        let dx = p.x as f32;
        let dz = p.z as f32;
        let h = p.y as f32;
        let height = self.height as f32;
        let distance = (dx * dx + dz * dz).sqrt();
        let angle = dz.atan2(dx);
        let axis = self.drift((h + 0.5).min(height));
        let phase = self.phase;
        if self.species == Species::Spruce {
            let outer = smooth(distance * 0.71);
            let reach = distance * (1.01 + 0.059 * (3. * angle + phase).sin()) + 0.07 * outer;
            let turn = 0.087 * (phase + h * 1.27).sin() + 0.128 * rng(42);
            let rise = 0.19 + 0.26 * smooth((h - 1.) / height) - 0.32 * outer + 0.23 * rng(37);
            return axis * 0.8 + direction(angle + turn) * reach + Vec3::Y * (h + 0.5 + rise);
        }
        let fringe = smooth((distance - 0.3) * 0.5);
        let twist = (self.random(16) - 0.5) * 0.84
            + 0.12 * (angle * 3. + phase).sin()
            + (h - height + 1.5) * (0.08 + 0.059 * (phase * 2.).cos());
        let wobble = 0.13 * (angle * 3. + phase).sin() + 0.092 * (angle * 5. - 0.62 * phase).sin();
        let (width, extent, hang, up) = match self.species {
            Species::Birch => (1.21, 2.8, 0.78, 1.84),
            Species::Jungle => (1.28, 2.65, 0.24, 0.56),
            _ => (1.14, 2.65, 0.49, 0.89),
        };
        let scale = width + wobble + 0.13 * rng(41);
        let reach = (distance * scale).min(extent + wobble * 1.14) + 0.14 * fringe;
        let droop = hang * fringe * (0.78 + 0.46 * (phase - angle * 2.).sin());
        let rise = up * (height / 6.).min(1.);
        let y = h + 0.5 + rise - droop + rng(37) * (0.61 + 0.72 * fringe) + wobble * 0.67;
        axis * 0.82
            + direction(angle + twist) * reach
            + Vec3::new(0.29 * rng(29), y, 0.29 * rng(33))
    }

    // Resolve the departure heights in tree space before selecting this
    // log's share. Repeated rows of leaves never produce a fan per log.
    pub(super) fn arms(&self, mut emit: impl FnMut(u32, f32, f32, f32)) {
        if self.species == Species::Spruce {
            // Conifer.java: stagger the whorls up the stem. Upper shoots
            // are shorter and more upright than the low, drooping limbs.
            let base = self.seed.wrapping_add(911 * self.level as u32);
            let phase = self.phase + GOLDEN * self.level as f32 + 0.42 * unit(base);
            let count = if self.level + 1 == self.height { 4 } else { 6 };
            for i in 0..count {
                let salt = 911 * self.level as u32 + i * 187;
                let key = base.wrapping_add(i * 187);
                let angle = phase
                    + TAU * (i as f32 + 0.48 * (unit(key.wrapping_add(1)) - 0.5)) / count as f32;
                let h = 0.24 + 0.7 * (i as f32 + unit(key.wrapping_add(2))) / count as f32;
                emit(salt, h, (self.level as f32 + h) / self.height as f32, angle);
            }
            return;
        }
        let birch = self.species == Species::Birch;
        let count = if birch { 9 } else { 7 }
            + u32::from(self.height >= 6)
            + u32::from(self.random(4) > 0.64);
        let depart = (self.height as f32 - if birch { 4.75 } else { 4.34 }
            + 0.69 * self.random(21))
        .max(1.4);
        if (self.level + 1) as f32 <= depart {
            return;
        }
        for i in 0..count {
            let salt = 211 + i * 47;
            let v = (i as f32 + 0.12 + 0.77 * self.random(salt)) / count as f32;
            let y = depart + (self.height as f32 - 0.11 - depart) * v;
            if y.floor() as i32 == self.level {
                let angle = self.phase
                    + FRAC_PI_2
                    + i as f32 * GOLDEN
                    + (self.random(salt + 1) - 0.5) * 0.48;
                emit(salt, y.fract(), v, angle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_tree_spirals_once_across_log_owners() {
        let root = IVec3::new(-193, 63, -32);
        let mut bearings = Vec::new();
        for level in 0..7 {
            Tree::new(root, level, 7, Species::Birch).arms(|_, h, _, angle| {
                assert!(h + level as f32 >= 1.4);
                bearings.push(angle);
            });
        }
        assert!((10..=11).contains(&bearings.len()));
        // No four-way cross or repeated opposite pairs on successive logs.
        assert!(
            bearings
                .windows(2)
                .all(|w| (1.91..2.89).contains(&(w[1] - w[0])))
        );
    }
}
