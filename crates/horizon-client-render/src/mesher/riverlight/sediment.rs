//! Riverlight Landforms (Angais ce76e9c): SectionMesh.BedColumns, Sediment
//! and the elevation part of Surface.Node.fitBed. X/Z are section-relative,
//! Y is absolute so sections above and below a ledge see the same waterline.
use super::{Chunk, IVec3, Kind, Vec3};

// Two passes of [0.19, 0.62, 0.19]. A lattice corner interpolates four
// filtered column centres. For corners 0..=16 their union is -3..=18.
const WEIGHTS: [f32; 5] = [0.0361, 0.2356, 0.4566, 0.2356, 0.0361];
const WIDTH: usize = 22;

#[derive(Clone, Copy)]
struct Column {
    sea: i32,
    height: f32,
    filtered: Option<f32>,
}

/// Each mesh job borrows only its immutable region. Dry sections never
/// allocate the cache, and a remesh after a block edit never reuses it.
pub(crate) struct Sediment<'a> {
    region: &'a [[Option<&'a Chunk>; 3]; 3],
    hidden: &'a [bool],
    columns: Vec<Option<Column>>,
    pub(super) forest: super::grove::Forest<'a>,
}

impl<'a> Sediment<'a> {
    pub(crate) fn new(region: &'a [[Option<&'a Chunk>; 3]; 3], hidden: &'a [bool]) -> Self {
        Self {
            region,
            hidden,
            columns: Vec::new(),
            forest: super::grove::Forest::new(region, hidden),
        }
    }

    fn chunk(&self, p: IVec3) -> Option<&'a Chunk> {
        self.region[((p.z + 16) >> 4) as usize][((p.x + 16) >> 4) as usize]
    }

    fn kind(&self, kinds: &[Kind], chunk: &Chunk, p: IVec3) -> Option<Kind> {
        // Chunk::get returns air outside its layout. That would turn an
        // unknown column into a false water surface at a dimension edge.
        if p.y < chunk.min_y() || p.y >= chunk.max_y() {
            return None;
        }
        let id = chunk.get(p.x, p.y, p.z) as usize;
        if self.hidden.get(id) == Some(&true) {
            return None;
        }
        kinds.get(id).copied()
    }

    fn depth(&self, kinds: &[Kind], p: IVec3) -> Option<i32> {
        let chunk = self.chunk(p)?;
        for d in 1..=7 {
            match self.kind(kinds, chunk, p + IVec3::Y * d)? {
                Kind::Open => return Some(d),
                k if k.source_water() => {}
                _ => return None,
            }
        }
        None
    }

    fn read(&self, kinds: &[Kind], p: IVec3) -> Option<f32> {
        let chunk = self.chunk(p)?;
        for d in 0..10 {
            match self.kind(kinds, chunk, p - IVec3::Y * (d + 1))? {
                k if k.source_water() => {}
                k if k.ground() => return Some(-d as f32),
                // A known obstruction drops out of the weighted average.
                // Missing chunk data instead aborts the entire fit via '?'.
                _ => return Some(f32::NAN),
            }
        }
        Some(-10.0)
    }

    fn index(p: IVec3) -> usize {
        debug_assert!((-3..=18).contains(&p.x) && (-3..=18).contains(&p.z));
        (p.z + 3) as usize * WIDTH + (p.x + 3) as usize
    }

    fn sample(&mut self, kinds: &[Kind], p: IVec3) -> Option<f32> {
        let i = Self::index(p);
        if let Some(c) = self.columns[i]
            && c.sea == p.y
        {
            return Some(c.height);
        }
        let height = self.read(kinds, p)?;
        self.columns[i] = Some(Column {
            sea: p.y,
            height,
            filtered: None,
        });
        Some(height)
    }

    fn relax(&mut self, kinds: &[Kind], p: IVec3) -> Option<f32> {
        let index = Self::index(p);
        if let Some(c) = self.columns[index]
            && c.sea == p.y
            && c.filtered.is_some()
        {
            return c.filtered;
        }
        let mut sum = 0.0;
        let mut weight = 0.0;
        for (j, wz) in WEIGHTS.into_iter().enumerate() {
            for (k, wx) in WEIGHTS.into_iter().enumerate() {
                let q = p + IVec3::new(k as i32 - 2, 0, j as i32 - 2);
                let value = self.sample(kinds, q)?;
                if value.is_finite() {
                    let w = wx * wz;
                    sum += w * value;
                    weight += w;
                }
            }
        }
        if weight <= 0.001 {
            return None;
        }
        let height = sum / weight;
        // The central tap above always populates this slot for this sea.
        self.columns[index].as_mut()?.filtered = Some(height);
        Some(height)
    }

    // Only called when all eight cells are solid or source water, and
    // at least one of the four upper cells is water.
    pub(super) fn fit(&mut self, kinds: &[Kind], p: IVec3, mask: u8, delta: Vec3) -> Option<f32> {
        let below = mask & 15;
        let above = mask >> 4;
        let mut visible = below & !above;
        // Reject locked overhangs and vertical walls. Every remaining mask
        // has at least one upward step, hence ny > Sediment's 0.12 cutoff.
        if above & !below != 0 || visible == 0 {
            return None;
        }
        let corner = |i: i32| IVec3::new((i & 1) - 1, 0, (i >> 1) - 1);
        let depth = self.depth(kinds, p + corner((!above).trailing_zeros() as i32))?;
        let sea = p + IVec3::Y * depth;
        if self.columns.is_empty() {
            self.columns.resize(WIDTH * WIDTH, None);
        }
        // A flooded cave can sit under another water body. Every exposed
        // column must agree with this bed before smoothing any of them.
        while visible != 0 {
            let q = sea + corner(visible.trailing_zeros() as i32);
            if self.sample(kinds, q)? != -depth as f32 {
                return None;
            }
            visible &= visible - 1;
        }
        let a = self.relax(kinds, sea + corner(0))?;
        let b = self.relax(kinds, sea + corner(1))?;
        let c = self.relax(kinds, sea + corner(2))?;
        let d = self.relax(kinds, sea + corner(3))?;
        // Interpolate where the rounded lip or toe actually landed.
        let u = 0.5 + delta.x;
        let v = 0.5 + delta.z;
        let ab = a + (b - a) * u;
        let cd = c + (d - c) * u;
        let target = depth as f32 + ab + (cd - ab) * v;
        let y = delta.y;
        let limited = if mask == 15 {
            target.clamp(-0.35, 0.35)
        } else if y < -0.29 {
            target.clamp(-0.326, -0.16)
        } else if y > 0.29 {
            target.clamp(0.16, 0.326)
        } else {
            target.clamp(y - 0.017, y + 0.017)
        };
        let fitted = y + (limited - y) * if mask == 15 { 0.82 } else { 0.94 };
        Some((fitted * 1024.0 + 0.5).floor() / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::ColumnLayout;

    const KINDS: &[Kind] = &[Kind::Open, Kind::Sand, Kind::Water, Kind::Fixed];

    // A river straddling the X=0 chunk boundary and Y=16 section boundary.
    // The bed drops one block at 'step', and water reaches Y=20.
    fn river(step: i32) -> [Chunk; 2] {
        let layout = ColumnLayout::new(0, 32).unwrap();
        let mut pair = [-1, 0].map(|x| Chunk::with_layout(x, 0, layout));
        for x in -3..=2 {
            let chunk = &mut pair[usize::from(x >= 0)];
            let bed = if x < step { 16 } else { 15 };
            for z in 5..=10 {
                chunk.set(x, 14, z, 1);
                chunk.set(x, 15, z, if bed == 16 { 1 } else { 2 });
                for y in 16..20 {
                    chunk.set(x, y, z, 2);
                }
            }
        }
        pair
    }

    #[test]
    fn shared_bed_uses_the_shifted_position_and_all_six_columns() {
        let [west, east] = river(1);
        let mut left = [[None; 3]; 3];
        let mut right = left;
        left[1] = [None, Some(&west), Some(&east)];
        right[1] = [Some(&west), Some(&east), None];
        let mut a = Sediment::new(&left, &[]);
        let mut b = Sediment::new(&right, &[]);
        // The two filtered centres see 0.0361 and 0.2717 blocks of
        // additional depth. At u=1/2 and 5/8, 82% relaxation snaps to
        // -129/1024 and -154/1024 respectively.
        for (x, expected) in [(0.0, -129.0), (0.125, -154.0)] {
            let delta = Vec3::new(x, 0., 0.);
            let y = a.fit(KINDS, IVec3::new(16, 16, 8), 15, delta);
            assert_eq!(y, Some(expected / 1024.0));
            assert_eq!(b.fit(KINDS, IVec3::new(0, 16, 8), 15, delta), y);
        }
    }

    #[test]
    fn replacing_water_with_tall_seagrass_keeps_the_same_bed_across_sections() {
        let [west, mut east] = river(0);
        let mut kinds = KINDS.to_vec();
        kinds.extend([
            Kind::Aquatic { upper: false },
            Kind::Aquatic { upper: true },
        ]);
        let measure = |column: &Chunk| {
            let mut region = [[None; 3]; 3];
            region[1] = [Some(&west), Some(column), None];
            let mut bed = Sediment::new(&region, &[]);
            let p = IVec3::new(0, 15, 8);
            (
                bed.depth(&kinds, p),
                bed.read(&kinds, p + IVec3::Y * 5),
                bed.fit(&kinds, p, 0x5f, Vec3::new(-0.25, 0.3125, 0.)),
            )
        };
        let open = measure(&east);
        assert_eq!(open.0, Some(5));
        assert_eq!(open.1, Some(-5.));
        assert!(open.2.is_some());
        east.set(0, 15, 8, 4);
        east.set(0, 16, 8, 5);
        assert_eq!(measure(&east), open);
        east.set(0, 16, 8, 3);
        assert_eq!(measure(&east).0, None);
    }

    #[test]
    fn a_second_waterline_does_not_inherit_the_first_bed() {
        let mut pair = river(1);
        for x in -3..=2 {
            let chunk = &mut pair[usize::from(x >= 0)];
            for z in 5..=10 {
                chunk.set(x, 7, z, 1);
                for y in 8..12 {
                    chunk.set(x, y, z, 2);
                }
            }
        }
        let mut region = [[None; 3]; 3];
        region[1] = [Some(&pair[0]), Some(&pair[1]), None];
        let mut bed = Sediment::new(&region, &[]);
        let mut height = |y| bed.fit(KINDS, IVec3::new(0, y, 8), 15, Vec3::ZERO);
        assert_eq!(height(16), Some(-129. / 1024.));
        assert_eq!(height(8), Some(0.0));
        assert_eq!(height(16), Some(-129. / 1024.));
    }

    #[test]
    fn submerged_lip_and_toe_keep_their_separation() {
        let [west, east] = river(0);
        let mut region = [[None; 3]; 3];
        region[1] = [Some(&west), Some(&east), None];
        let mut bed = Sediment::new(&region, &[]);
        let p = IVec3::new(0, 16, 8);
        let lip = Vec3::new(-0.25, -0.3125, 0.);
        // The targets exceed the respective ledge limits of ±0.326.
        assert_eq!(bed.fit(KINDS, p, 0x05, lip), Some(-333. / 1024.));
        assert_eq!(bed.fit(KINDS, p - IVec3::Y, 0x5f, -lip), Some(333. / 1024.));
    }

    #[test]
    fn missing_halo_roofs_and_disconnected_flooded_caves_keep_the_original_corner() {
        let [mut west, mut east] = river(1);
        let check = |west: &Chunk, east: Option<&Chunk>, x| {
            let mut region = [[None; 3]; 3];
            region[1] = [None, Some(west), east];
            Sediment::new(&region, &[]).fit(KINDS, IVec3::new(x, 16, 8), 15, Vec3::ZERO)
        };
        // All four incident columns are available, but the last filter
        // tap in the adjacent chunk is not.
        assert_eq!(check(&west, None, 14), None);
        west.set(-1, 20, 7, 3);
        assert_eq!(check(&west, Some(&east), 16), None);
        west.set(-1, 20, 7, 0);
        east.set(0, 18, 7, 1);
        assert_eq!(check(&west, Some(&east), 16), None);
    }
}
