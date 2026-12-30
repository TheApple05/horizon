use super::{
    DensityError, DensityVolume, GradientTable, dot, lerp2, lerp3, smoothstep,
    smoothstep_derivative, wrap,
};
use crate::{geometry::floor_i32, random::RandomSource};

#[derive(Clone, Debug)]
pub struct PerlinNoise {
    table: GradientTable,
}

impl PerlinNoise {
    pub fn new(random: &mut impl RandomSource) -> Self {
        Self {
            table: GradientTable::new(random, 256.0),
        }
    }
    pub fn table(&self) -> &GradientTable {
        &self.table
    }
    pub fn range(&self) -> [f32; 2] {
        [-2.0, 2.0]
    }
    pub fn get2(&self, x: f64, z: f64) -> f32 {
        self.get3(wrap(x), 0.0, wrap(z))
    }
    pub fn get3(&self, x: f64, y: f64, z: f64) -> f32 {
        let (cell, relative) = self.coordinates([x, y, z]);
        let point = relative.map(|v| v as f32);
        self.sample(cell, point, point[1])
    }

    fn coordinates(&self, point: [f64; 3]) -> ([i32; 3], [f64; 3]) {
        let shifted: [f64; 3] = std::array::from_fn(|i| wrap(point[i]) + self.table.offsets[i]);
        let cell = shifted.map(floor_i32);
        (
            cell,
            std::array::from_fn(|i| shifted[i] - f64::from(cell[i])),
        )
    }

    fn gradients(&self, cell: [i32; 3]) -> [[f32; 3]; 8] {
        self.gradients_at(
            self.table.permute(cell[0]),
            self.table.permute(cell[0].wrapping_add(1)),
            cell[1],
            cell[2],
        )
    }

    #[inline]
    fn corner_rows(&self, p: i32, q: i32, cell_y: i32) -> [u8; 4] {
        let a = p.wrapping_add(cell_y);
        let b = q.wrapping_add(cell_y);
        // The permutation stores bytes and returns them widened to i32.
        [a, b, a.wrapping_add(1), b.wrapping_add(1)].map(|i| self.table.permute(i) as u8)
    }

    #[inline]
    fn corner_gradient(&self, rows: [u8; 4], cell_z: i32, i: usize) -> [f32; 3] {
        self.table.gradient(
            i32::from(rows[i % 4])
                .wrapping_add(cell_z)
                .wrapping_add((i / 4) as i32),
        )
    }

    #[inline]
    fn gradients_at(&self, p: i32, q: i32, cell_y: i32, cell_z: i32) -> [[f32; 3]; 8] {
        let rows = self.corner_rows(p, q, cell_y);
        std::array::from_fn(|i| self.corner_gradient(rows, cell_z, i))
    }

    fn corner_values(gradients: [[f32; 3]; 8], point: [f32; 3]) -> [f32; 8] {
        std::array::from_fn(|i| {
            dot(
                gradients[i],
                [
                    point[0] - (i & 1) as f32,
                    point[1] - ((i >> 1) & 1) as f32,
                    point[2] - ((i >> 2) & 1) as f32,
                ],
            )
        })
    }

    fn sample(&self, cell: [i32; 3], point: [f32; 3], interpolation_y: f32) -> f32 {
        let values = Self::corner_values(self.gradients(cell), point);
        lerp3(
            [
                smoothstep(point[0]),
                smoothstep(interpolation_y),
                smoothstep(point[2]),
            ],
            values,
        )
    }

    /// Returns the sampled value and adds its gradient into the supplied array.
    pub fn noise_with_derivative(&self, x: f64, y: f64, z: f64, derivative: &mut [f32; 3]) -> f32 {
        let (cell, relative) = self.coordinates([x, y, z]);
        let point = relative.map(|v| v as f32);
        let gradients = self.gradients(cell);
        let values = Self::corner_values(gradients, point);
        let fade = point.map(smoothstep);
        let gradient =
            std::array::from_fn::<_, 3, _>(|axis| lerp3(fade, gradients.map(|g| g[axis])));
        let changes = [
            lerp2(
                fade[1],
                fade[2],
                [
                    values[1] - values[0],
                    values[3] - values[2],
                    values[5] - values[4],
                    values[7] - values[6],
                ],
            ),
            lerp2(
                fade[2],
                fade[0],
                [
                    values[2] - values[0],
                    values[6] - values[4],
                    values[3] - values[1],
                    values[7] - values[5],
                ],
            ),
            lerp2(
                fade[0],
                fade[1],
                [
                    values[4] - values[0],
                    values[5] - values[1],
                    values[6] - values[2],
                    values[7] - values[3],
                ],
            ),
        ];
        for axis in 0..3 {
            derivative[axis] += gradient[axis] + smoothstep_derivative(point[axis]) * changes[axis];
        }
        lerp3(fade, values)
    }

    #[inline]
    fn horizontal(
        &self,
        volume: DensityVolume,
        axis: usize,
        index: usize,
        scale: f64,
    ) -> (i32, f32, f32) {
        let shifted =
            wrap(f64::from(volume.coordinate(axis, index)) * scale) + self.table.offsets[axis];
        let cell = floor_i32(shifted);
        let offset = (shifted - f64::from(cell)) as f32;
        (cell, offset, smoothstep(offset))
    }

    // When adjacent heights use different cells, no XZ dot product carries over.
    // Resolve their four XY permutations once for all Z columns.
    fn add_distinct(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        amplitude: f32,
        bottom: usize,
        samples: &[YSample],
        skip: impl Fn(usize, usize) -> bool,
    ) {
        let [nx, ny, nz] = volume.sizes();
        let mut cache = [[0; 4]; STACK_Y];
        for x in 0..nx {
            let (cx, dx, fx) = self.horizontal(volume, 0, x, xz_scale);
            let p = self.table.permute(cx);
            let q = self.table.permute(cx.wrapping_add(1));
            let rows = &mut cache[..samples.len()];
            for (row, sample) in rows.iter_mut().zip(samples) {
                *row = self.corner_rows(p, q, sample.cell);
            }
            for z in 0..nz {
                let (cz, dz, fz) = self.horizontal(volume, 2, z, xz_scale);
                let first = (z * nx + x) * ny + bottom;
                let column = &mut buffer[first..first + samples.len()];
                let value = |sample: &YSample, row: [u8; 4]| {
                    let dots = std::array::from_fn(|i| {
                        let [gx, gy, gz] = self.corner_gradient(row, cz, i);
                        let x = dx - (i & 1) as f32;
                        let z = dz - (i >> 2) as f32;
                        let y = sample.offset - ((i >> 1) & 1) as f32;
                        gx * x + gz * z + gy * y
                    });
                    amplitude * lerp3([fx, sample.fade, fz], dots)
                };
                // Independent groups of four keep the cached path's operation order.
                let mut blocks = column.chunks_exact_mut(4);
                let mut cells = rows.chunks_exact(4);
                let mut lanes = samples.chunks_exact(4);
                for (i, ((block, group), points)) in blocks
                    .by_ref()
                    .zip(cells.by_ref())
                    .zip(lanes.by_ref())
                    .enumerate()
                {
                    if skip(first + i * 4, 4) {
                        continue;
                    }
                    let group: &[[u8; 4]; 4] = group.try_into().unwrap();
                    let points: &[YSample; 4] = points.try_into().unwrap();
                    let block: &mut [f32; 4] = block.try_into().unwrap();
                    let values: [f32; 4] = std::array::from_fn(|i| value(&points[i], group[i]));
                    for (out, increment) in block.iter_mut().zip(values) {
                        *out += increment;
                    }
                }
                let (tail, left, rest) = (
                    blocks.into_remainder(),
                    cells.remainder(),
                    lanes.remainder(),
                );
                let start = first + samples.len() - tail.len();
                for (i, ((out, row), sample)) in tail.iter_mut().zip(left).zip(rest).enumerate() {
                    if skip(start + i, 1) {
                        continue;
                    }
                    *out += value(sample, *row);
                }
            }
        }
    }
    /// Add a scaled volume in Y strips. Each strip shares coordinates across X and Z.
    /// Extra buffer elements are untouched; short buffers are rejected up front.
    pub fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) -> Result<(), DensityError> {
        self.add_volume::<true>(buffer, volume, xz_scale, y_scale, amplitude, None)
    }

    /// `BATCH` = false evaluates one Y at a time: the reference the batched loop is tested against.
    fn add_volume<const BATCH: bool>(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        fudge_y_scale: Option<f64>,
    ) -> Result<(), DensityError> {
        self.add_selected::<BATCH>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            fudge_y_scale,
            |_, _| false,
        )
    }

    fn add_selected<const BATCH: bool>(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        fudge_y_scale: Option<f64>,
        skip: impl Fn(usize, usize) -> bool + Copy,
    ) -> Result<(), DensityError> {
        if buffer.len() < volume.size() {
            return Err(DensityError::BufferTooShort);
        }
        let height = volume.sizes()[1];
        // Compute Y inputs once for all columns in this strip.
        let mut stack = [YSample::default(); STACK_Y];
        let max_scale = f64::MAX / -f64::from(i32::MIN);
        let regular = xz_scale.abs() <= max_scale
            && y_scale.abs() <= max_scale
            && amplitude.is_finite()
            && fudge_y_scale.is_none_or(f64::is_finite);
        let mut next = 0;
        while next < height {
            let bottom = next;
            let size_y = (height - bottom).min(STACK_Y);
            let ys = &mut stack[..size_y];
            for (y, sample) in ys.iter_mut().enumerate() {
                let input_y = f64::from(volume.coordinate(1, bottom + y)) * y_scale;
                let shifted_y = wrap(input_y) + self.table.offsets[1];
                let cell = floor_i32(shifted_y);
                let dy = shifted_y - f64::from(cell);
                *sample = YSample {
                    cell,
                    fade: smoothstep(dy as f32),
                    offset: match fudge_y_scale {
                        Some(scale) => (dy - compute_fudge_y(input_y, dy, scale)) as f32,
                        None => dy as f32,
                    },
                };
            }
            let size_y = strip_len(ys, height - bottom);
            next += size_y;
            let ys = &ys[..size_y];
            // Preserve the cached loop's NaN propagation for nonfinite
            // parameters or scales that can overflow at an i32 coordinate.
            if BATCH
                && regular
                && size_y >= 4
                && ys[0].cell != i32::MIN
                && ys.windows(2).all(|w| w[0].cell != w[1].cell)
            {
                self.add_distinct(buffer, volume, xz_scale, amplitude, bottom, ys, skip);
                continue;
            }

            self.add_repeated::<BATCH>(buffer, volume, xz_scale, amplitude, bottom, ys, skip);
        }
        Ok(())
    }

    fn add_repeated<const BATCH: bool>(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        amplitude: f32,
        bottom: usize,
        ys: &[YSample],
        skip: impl Fn(usize, usize) -> bool,
    ) {
        let [size_x, height, size_z] = volume.sizes();
        let size_y = ys.len();
        // Every XZ column uses the same four-lane starts in this strip.
        // Compute them once, retaining the scalar tails and cell boundaries.
        let mut four_at = [false; STACK_Y];
        if BATCH {
            let mut y = 0;
            while y + 4 <= size_y {
                if ys[y + 1..y + 4].iter().all(|s| s.cell == ys[y].cell) {
                    four_at[y] = true;
                    y += 4;
                } else {
                    y += 1;
                }
            }
        }
        let mut index = bottom;
        for z in 0..size_z {
            let (cell_z, dz, fade_z) = self.horizontal(volume, 2, z, xz_scale);
            for x in 0..size_x {
                let (cell_x, dx, fade_x) = self.horizontal(volume, 0, x, xz_scale);
                let p = self.table.permute(cell_x);
                let q = self.table.permute(cell_x.wrapping_add(1));
                let mut previous_y = i32::MIN;
                let mut xz_dots = [0.0_f32; 8];
                let mut y_gradients = [0.0_f32; 8];
                let column = &mut buffer[index..index + size_y];
                let mut y = 0;
                while y < size_y {
                    let sample = &ys[y];
                    // Keep the original four-lane boundaries, including for NaNs.
                    let four = four_at[y];
                    if four {
                        if skip(index + y, 4) {
                            y += 4;
                            continue;
                        }
                    } else if skip(index + y, 1) {
                        y += 1;
                        continue;
                    }
                    if previous_y != sample.cell {
                        let gradients = self.gradients_at(p, q, sample.cell, cell_z);
                        for i in 0..8 {
                            xz_dots[i] = gradients[i][0] * (dx - (i & 1) as f32)
                                + gradients[i][2] * (dz - ((i >> 2) & 1) as f32);
                            y_gradients[i] = gradients[i][1];
                        }
                        previous_y = sample.cell;
                    }
                    // Four Ys in one cell share the corners: side by side, LLVM computes them
                    // as vectors. Cell boundaries and the column's tail go one at a time.
                    if four {
                        add_four(
                            &mut column[y..y + 4],
                            &ys[y..y + 4],
                            xz_dots,
                            y_gradients,
                            fade_x,
                            fade_z,
                            amplitude,
                        );
                        y += 4;
                        continue;
                    }
                    let out = &mut column[y];
                    let dy = sample.offset;
                    let values = std::array::from_fn(|i| {
                        xz_dots[i] + y_gradients[i] * (dy - ((i >> 1) & 1) as f32)
                    });
                    *out += amplitude * lerp3([fade_x, sample.fade, fade_z], values);
                    y += 1;
                }
                index += height;
            }
        }
    }
}

// A full 384-block LOD column has 49 points at spacing 8.
// Taller volumes reuse these arrays without a heap allocation.
const STACK_Y: usize = 49;
const _: () = assert!(STACK_Y >= 4);

// The scalar tail and add_four can propagate different NaN payloads.
// Postpone up to three points so the next strip starts on a group boundary.
#[inline]
fn strip_len(samples: &[YSample], remaining: usize) -> usize {
    let len = samples.len();
    if len == remaining {
        return len;
    }
    let last = samples[len - 1].cell;
    let run = samples.iter().rev().take_while(|s| s.cell == last).count();
    len - run % 4
}

#[derive(Clone, Copy, Default)]
struct YSample {
    cell: i32,
    fade: f32,
    /// The Y offset inside the cell used for the corner values, after any fudge.
    offset: f32,
}

#[derive(Clone, Debug)]
pub struct SmearedPerlinNoise {
    base: PerlinNoise,
    fudge_y_scale: f64,
}

impl SmearedPerlinNoise {
    pub fn new(random: &mut impl RandomSource, fudge_y_scale: f64) -> Self {
        Self {
            base: PerlinNoise::new(random),
            fudge_y_scale,
        }
    }
    pub fn table(&self) -> &GradientTable {
        self.base.table()
    }
    pub fn range(&self) -> Result<[f32; 2], super::NanRange> {
        let bound = (self.fudge_y_scale.abs() + 2.0) as f32;
        if bound.is_nan() {
            Err(super::NanRange)
        } else {
            Ok([-bound, bound])
        }
    }
    pub fn get2(&self, x: f64, z: f64) -> f32 {
        self.get3(wrap(x), 0.0, wrap(z))
    }
    pub fn get3(&self, x: f64, y: f64, z: f64) -> f32 {
        let (cell, relative) = self.base.coordinates([x, y, z]);
        let fudge = compute_fudge_y(y, relative[1], self.fudge_y_scale);
        self.base.sample(
            cell,
            [
                relative[0] as f32,
                (relative[1] - fudge) as f32,
                relative[2] as f32,
            ],
            relative[1] as f32,
        )
    }
    // This inherited method samples the unsmeared field, just as vanilla does.
    pub fn noise_with_derivative(&self, x: f64, y: f64, z: f64, derivative: &mut [f32; 3]) -> f32 {
        self.base.noise_with_derivative(x, y, z, derivative)
    }
    pub fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) -> Result<(), DensityError> {
        self.base.add_volume::<true>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            Some(self.fudge_y_scale),
        )
    }
    // Only the fixed terrain blend can discard a fully unselected group.
    pub(crate) fn add_limit(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        alpha: &[f32],
        ignored: f32,
    ) -> Result<(), DensityError> {
        self.base.add_selected::<true>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            Some(self.fudge_y_scale),
            |i, n| {
                // Test every lane without a short-circuit branch. A NaN
                // requires both limits. Either sign of zero selects the first.
                alpha[i..i + n]
                    .iter()
                    .fold(true, |all, &a| all & (a == ignored))
            },
        )
    }
}

fn compute_fudge_y(input_y: f64, relative_y: f64, scale: f64) -> f64 {
    let limited_y = if input_y >= 0.0 && input_y < relative_y {
        input_y
    } else {
        relative_y
    };
    f64::from(floor_i32(limited_y / scale + f64::from(1e-7_f32))) * scale
}

/// Adds four Y samples of one cell, laid out lane by lane so LLVM vectorizes them (no intrinsics,
/// no target feature). Each lane does the one-at-a-time loop's operations in the same order.
// Both selected and ordinary volumes use this small vector kernel. Keep it in
// the loop even when there are several callers so the lanes stay in registers.
#[inline(always)]
fn add_four(
    out: &mut [f32],
    ys: &[YSample],
    dots: [f32; 8],
    gradients: [f32; 8],
    fade_x: f32,
    fade_z: f32,
    amplitude: f32,
) {
    let dy: [f32; 4] = std::array::from_fn(|lane| ys[lane].offset);
    let fy: [f32; 4] = std::array::from_fn(|lane| ys[lane].fade);
    let values: [[f32; 4]; 8] = std::array::from_fn(|i| {
        std::array::from_fn(|lane| dots[i] + gradients[i] * (dy[lane] - ((i >> 1) & 1) as f32))
    });
    for lane in 0..4 {
        out[lane] += amplitude * lerp3([fade_x, fy[lane], fade_z], values.map(|v| v[lane]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::LegacyRandom;

    #[test]
    fn only_discard_an_entirely_unused_group() {
        let noise = SmearedPerlinNoise::new(&mut LegacyRandom::new(29), 0.125);
        let volume = DensityVolume::new([2, 8, 2], [-37, 0, -19], [1, 1, 1]).unwrap();
        // Include negative zero, an adjacent nonzero float and a NaN selector.
        let groups = [
            [-0.0, 0.0, 0.0, -0.0],
            [1.0; 4],
            [0.0, 0.0, 0.0, f32::from_bits(1)],
            [1.0, 1.0, f32::NAN, 1.0],
        ];
        let alpha = groups.repeat(2).concat();
        for y_scale in [0.0, 1.25] {
            let mut all = vec![0.0; volume.size()];
            noise
                .add_to_volume(&mut all, volume, 0.375, y_scale, 1.0)
                .unwrap();
            for ignored in [0.0, 1.0] {
                let mut selected = vec![0.0; volume.size()];
                noise
                    .add_limit(&mut selected, volume, 0.375, y_scale, 1.0, &alpha, ignored)
                    .unwrap();
                let mut changed = false;
                for (i, (&a, &b)) in all.iter().zip(&selected).enumerate() {
                    if groups[(i / 4) % 4].iter().all(|&x| x == ignored) {
                        assert_eq!(b.to_bits(), 0);
                        changed |= a != 0.0;
                    } else {
                        assert_eq!(a.to_bits(), b.to_bits());
                    }
                }
                assert!(changed);
            }
        }
    }

    #[test]
    fn strips_preserve_the_four_sample_groups_at_cell_boundaries() {
        let groups = |points: &[YSample]| {
            let mut sizes = Vec::new();
            let mut i = 0;
            while i < points.len() {
                let size = if i + 4 <= points.len()
                    && (1..4).all(|j| points[i + j].cell == points[i].cell)
                {
                    4
                } else {
                    1
                };
                sizes.push(size);
                i += size;
            }
            sizes
        };
        // All possible starts of a shared cell that continues beyond a full strip.
        let mut points = [YSample::default(); STACK_Y + 3];
        for split in 0..STACK_Y {
            for (i, s) in points.iter_mut().enumerate() {
                s.cell = if i < split { -7 } else { 41 };
            }
            let first = &points[..STACK_Y];
            assert_eq!(strip_len(first, STACK_Y), STACK_Y);
            let end = strip_len(first, points.len());
            assert!((STACK_Y - 3..=STACK_Y).contains(&end));
            let mut chunked = groups(&points[..end]);
            chunked.extend(groups(&points[end..]));
            assert_eq!(groups(&points), chunked);
        }
    }

    #[test]
    fn distinct_height_batches_match_point_sampling() {
        // Unaligned lengths exercise full strips, four-lane groups and both tails.
        for seed in [0, -3387] {
            let plain = PerlinNoise::new(&mut LegacyRandom::new(seed));
            let smeared = SmearedPerlinNoise::new(&mut LegacyRandom::new(seed), 0.125);
            for ny in [
                1, 2, 3, 4, 5, 7, 8, 13, 48, 49, 50, 51, 52, 63, 64, 65, 97, 98, 99, 127, 128, 129,
                257,
            ] {
                let volume =
                    DensityVolume::new([3, ny, 4], [i32::MAX - 2, -77, i32::MIN + 13], [7, 9, 13])
                        .unwrap();
                let mut original: Vec<_> = (0..volume.size() + 5)
                    .map(|i| [1.5, -0.0, -0.75, f32::from_bits(1)][i % 4])
                    .collect();
                let mut values = original.clone();
                for (xz, dy, amp) in [
                    (0.25, -0.375, 0.75),
                    (-0.5, 1.25, -0.25),
                    (0.125, 0.00390625, 0.5),
                ] {
                    plain
                        .add_to_volume(&mut values, volume, xz, dy, amp)
                        .unwrap();
                    smeared
                        .add_to_volume(&mut values, volume, xz, dy, -amp)
                        .unwrap();
                    // Use the scalar API and independent strides, including wrapped coordinates.
                    for (i, expected) in original[..volume.size()].iter_mut().enumerate() {
                        let i = i as i32;
                        let x = f64::from((i32::MAX - 2).wrapping_add(i / ny % 3 * 7)) * xz;
                        let y = f64::from(-77 + i % ny * 9) * dy;
                        let z = f64::from(i32::MIN + 13 + i / (ny * 3) * 13) * xz;
                        *expected += amp * plain.get3(x, y, z);
                        *expected += (-amp) * smeared.get3(x, y, z);
                    }
                    for (index, (&a, &b)) in original.iter().zip(&values).enumerate() {
                        assert_eq!(
                            a.to_bits(),
                            b.to_bits(),
                            "seed={seed} height={ny} index={index}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn batched_volume_is_bit_identical() {
        let scales = [
            0.0,
            -0.0,
            0.001,
            -0.001,
            0.125,
            -0.5,
            1.0,
            4.0,
            1e100,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        let amplitudes = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            f32::from_bits(1),
        ];
        for seed in [0, -1, 1234, i64::MIN] {
            let noise = PerlinNoise::new(&mut LegacyRandom::new(seed));
            for height in [1, 2, 3, 4, 5, 7, 8, 9, 31, 64, 65, 97] {
                for (case, &scale) in scales.iter().enumerate() {
                    let minimum = [
                        [-17, -64, 49],
                        [i32::MAX, i32::MIN, -16777216],
                        [16777216, 33554431, -33554432],
                    ][case % 3];
                    let volume = DensityVolume::new(
                        [2, height, 2],
                        minimum,
                        [4, if case % 3 == 0 { i32::MAX } else { 1 }, 16],
                    )
                    .unwrap();
                    for fudge in [None, Some(0.125), Some(-0.25), Some(0.0), Some(f64::NAN)] {
                        let initial = [0.0, -0.0, 1.5, f32::from_bits(1)];
                        let mut a: Vec<_> =
                            (0..volume.size() + 3).map(|i| initial[i % 4]).collect();
                        let mut b = a.clone();
                        let amplitude = amplitudes[case % amplitudes.len()];
                        noise
                            .add_volume::<false>(&mut a, volume, scale, scale, amplitude, fudge)
                            .unwrap();
                        noise
                            .add_volume::<true>(&mut b, volume, scale, scale, amplitude, fudge)
                            .unwrap();
                        for (i, (a, b)) in a.iter().zip(&b).enumerate() {
                            assert_eq!(
                                a.to_bits(),
                                b.to_bits(),
                                "seed={seed} height={height} scale={scale} fudge={fudge:?} index={i}"
                            );
                        }
                    }
                }
            }
        }
    }
}
