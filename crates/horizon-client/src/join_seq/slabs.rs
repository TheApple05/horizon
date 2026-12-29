//! During a run of front removals, index rows or individual slots.
//! Both layouts return possible hits in join order. The caller still
//! checks each position against the exact sphere.
use super::Joined;

#[derive(Debug)]
pub(super) struct Slabs {
    start: usize,
    positions: Vec<[f64; 3]>,
    layout: Layout,
}

#[derive(Debug)]
enum Layout {
    Slots(Slots),
    Rows(Rows),
}

#[derive(Debug)]
struct Slots {
    width: f64,
    lo: [i32; 3],
    dims: [usize; 3],
    pitch: usize,
    high: usize,
    bits: Vec<u64>,
}

// This covers an 8-block reach plus the broad phase margin.
// At 31 million, a 0.00001 gap exceeds 2,600 double ulps.
const RANGE: f64 = 8.00002;

impl Slabs {
    pub(super) fn build<T: Joined>(items: &[T], start: usize) -> Option<Box<Self>> {
        if items.is_empty() || items.len() > 1 << 20 {
            return None;
        }
        // Reject a scrambled list before paying to project the whole thing.
        let adjacent = |a: [f64; 3], b: [f64; 3]| (0..3).all(|k| (a[k] - b[k]).abs() <= 4.);
        let mut count = 0;
        for pair in items.chunks(items.len().div_ceil(64)) {
            if let [a, b, ..] = pair
                && adjacent(a.grid_point()?, b.grid_point()?)
            {
                count += 1;
            }
        }
        if count < 24 {
            return None;
        }
        let mut positions = Vec::new();
        positions.try_reserve_exact(items.len()).ok()?;
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for item in items {
            let p = item.grid_point()?;
            for k in 0..3 {
                if !(-31_000_000.0..=31_000_000.0).contains(&p[k]) {
                    return None;
                }
                min[k] = min[k].min(p[k]);
                max[k] = max[k].max(p[k]);
            }
            positions.push(p);
        }
        // For long runs along X a YZ lookup gives ordered row ranges.
        // For short lists and tight stacks keep the per-slot masks.
        let layout = if positions.len() >= 16_384
            && max[1] - min[1] >= 16.
            && max[2] - min[2] >= 16.
            && let Some(rows) = Rows::build(&positions, min, max)
        {
            Layout::Rows(rows)
        } else {
            Layout::Slots(Slots::build(&positions, min, max)?)
        };
        Some(Box::new(Self {
            start,
            positions,
            layout,
        }))
    }

    pub(super) fn query(
        &self,
        front: usize,
        c: [f64; 3],
        skip: impl Fn([f64; 3]) -> bool,
    ) -> Vec<usize> {
        let front = front - self.start;
        match &self.layout {
            Layout::Slots(slots) => slots.query(&self.positions, front, c, skip),
            Layout::Rows(rows) => rows.query(&self.positions, front, c, skip),
        }
    }
}

impl Slots {
    fn ix(x: f64, width: f64) -> i32 {
        (x / width).floor() as i32
    }

    fn build(positions: &[[f64; 3]], min: [f64; 3], max: [f64; 3]) -> Option<Self> {
        let mut lo = min.map(|v| Self::ix(v - RANGE, 1.));
        let mut hi = max.map(|v| Self::ix(v + RANGE, 1.));
        let width = if (0..3).any(|k| hi[k] - lo[k] >= 96) {
            2.
        } else {
            1.
        };
        if width == 2. {
            lo = lo.map(|x| x >> 1);
            hi = hi.map(|x| x >> 1);
        }
        let dims: [usize; 3] = std::array::from_fn(|k| (hi[k] - lo[k] + 1) as usize);
        let pitch = positions.len().div_ceil(64);
        let high = pitch.div_ceil(64);
        // Bound the extra storage on tall or very spread out worlds.
        // At most 24 MiB each for the XYZ array and the masks.
        let len = dims.iter().sum::<usize>().checked_mul(pitch + high)?;
        if len > 3 * 1024 * 1024 {
            return None;
        }
        let mut bits = Vec::new();
        bits.try_reserve_exact(len).ok()?;
        bits.resize(len, 0u64);
        let step = pitch + high;
        let mut first = 0;
        for axis in 0..3 {
            // Each slot enters one contiguous interval. Set its bit at
            // the start and immediately past the end. The prefix XOR
            // below expands all 64 intervals of each word together.
            for (i, p) in positions.iter().enumerate() {
                let a = (Self::ix(p[axis] - RANGE, width) - lo[axis]) as usize;
                let b = (Self::ix(p[axis] + RANGE, width) - lo[axis]) as usize;
                let w = first + high + (i >> 6);
                let bit = 1u64 << (i & 63);
                bits[w + a * step] |= bit;
                if b + 1 < dims[axis] {
                    bits[w + (b + 1) * step] |= bit;
                }
            }
            for bin in 0..dims[axis] {
                let (earlier, here) = bits.split_at_mut(first + bin * step);
                let (coarse, words) = here[..step].split_at_mut(high);
                if bin > 0 {
                    let prior = &earlier[earlier.len() - pitch..];
                    for (word, prev) in words.iter_mut().zip(prior) {
                        *word ^= *prev;
                    }
                }
                for (index, word) in words.iter().enumerate() {
                    if *word != 0 {
                        coarse[index >> 6] |= 1u64 << (index & 63);
                    }
                }
            }
            first += dims[axis] * step;
        }
        Some(Self {
            width,
            lo,
            dims,
            pitch,
            high,
            bits,
        })
    }
    fn bucket(&self, axis: usize, start: usize, at: f64) -> Option<&[u64]> {
        let index = Self::ix(at, self.width).checked_sub(self.lo[axis])? as usize;
        if index >= self.dims[axis] {
            return None;
        }
        let base = (start + index) * (self.pitch + self.high);
        Some(&self.bits[base..base + self.pitch + self.high])
    }
    fn query(
        &self,
        points: &[[f64; 3]],
        front: usize,
        c: [f64; 3],
        skip: impl Fn([f64; 3]) -> bool,
    ) -> Vec<usize> {
        // Each coarse bit covers 64 words, each low bit one slot.
        // Removing a prefix changes only the first live bit.
        let mut hits = Vec::new();
        let mut n = 0usize;
        let Some(x) = self.bucket(0, 0, c[0]) else {
            return hits;
        };
        let Some(y) = self.bucket(1, self.dims[0], c[1]) else {
            return hits;
        };
        let Some(z) = self.bucket(2, self.dims[0] + self.dims[1], c[2]) else {
            return hits;
        };
        for h in front >> 12..self.high {
            let mut active = x[h] & y[h] & z[h];
            if h == front >> 12 {
                active &= u64::MAX << ((front >> 6) & 63);
            }
            while active != 0 {
                let w = (h << 6) + (active.trailing_zeros() as usize);
                active &= active - 1;
                let k = w + self.high;
                let mut slots = x[k] & y[k] & z[k];
                if w == front >> 6 {
                    slots &= u64::MAX << (front & 63);
                }
                // Reserve a word at a time. Store the index tentatively,
                // then advance only if the exact distance test kept it.
                // Dense groups alternate between accepted and rejected
                // neighbours, so a branch at each slot costs more here.
                if slots == 0 {
                    continue;
                }
                if hits.len() - n < 64 {
                    hits.resize(hits.len() * 2 + 128, 0);
                }
                while slots != 0 {
                    let i = (w << 6) + (slots.trailing_zeros() as usize);
                    slots &= slots - 1;
                    hits[n] = i - front;
                    n += usize::from(!skip(points[i]));
                }
            }
        }
        hits.truncate(n);
        hits
    }
}

/// For consecutive slots, bound the block coordinates of Y, Z and
/// (X - slot). A small amount of drift across cell boundaries is fine.
/// The original positions remain available for the exact distance test.
#[derive(Debug)]
struct Row {
    low: [i32; 3],
    high: [i32; 3],
    start: i32,
    end: i32,
}

impl Row {
    fn shape(&self) -> usize {
        ((self.high[1] - self.low[1]) * 2 + (self.high[2] - self.low[2])) as usize
    }
}

#[derive(Debug)]
struct Rows {
    rows: Vec<Row>,
    origins: [i32; 2],
    dims: [usize; 2],
    offsets: Vec<u32>,
    nearby: Vec<u32>,
}

impl Rows {
    fn build(points: &[[f64; 3]], min: [f64; 3], max: [f64; 3]) -> Option<Self> {
        // Rows must cover a useful share of the available X range. A
        // fragmented or very wide list keeps the ordinary slot masks.
        let width = (max[0].floor() - min[0].floor()) as usize + 1;
        let limit = (points.len() / 16)
            .min(16_384)
            .min(points.len() * 2 / width);
        let mut rows: Vec<Row> = Vec::new();
        rows.try_reserve_exact(limit).ok()?;
        for (i, p) in points.iter().enumerate() {
            let mut cell = p.map(|v| v.floor() as i32);
            cell[0] -= i as i32;
            if let Some(row) = rows.last_mut()
                && (0..3).all(|k| cell[k] - row.low[k] <= 1 && row.high[k] - cell[k] <= 1)
            {
                for (k, &v) in cell.iter().enumerate() {
                    row.low[k] = row.low[k].min(v);
                    row.high[k] = row.high[k].max(v);
                }
                row.end += 1;
            } else {
                if rows.len() == limit {
                    return None;
                }
                rows.push(Row {
                    low: cell,
                    high: cell,
                    start: i as i32,
                    end: i as i32 + 1,
                });
            }
        }
        let origins = [1, 2].map(|k| min[k].floor() as i32 - 9);
        let dims = [1, 2].map(|k| (max[k].floor() as i32 + 10 - origins[k - 1]) as usize);
        let cells = dims[0].checked_mul(dims[1])?;
        if cells > 128 * 1024 {
            return None;
        }
        // Each row occupies one or two cells on each transverse axis.
        // A separation of d cells guarantees a gap of at least d-1.
        // Even the padded reach squared is below 65, so an integer
        // lower bound above 64 rules out the whole interval.
        let mut patterns: [Vec<(usize, u32)>; 4] = std::array::from_fn(|_| Vec::new());
        for (shape, pattern) in patterns.iter_mut().enumerate() {
            pattern.try_reserve_exact(400).ok()?;
            let y_extent = (shape >> 1) as i32;
            let z_extent = (shape & 1) as i32;
            let gap = |delta: i32, extent: i32| (-delta - 1).max(delta - extent - 1).max(0);
            for y in -9..=9 + y_extent {
                for z in -9..=9 + z_extent {
                    let left = 64 - gap(y, y_extent).pow(2) - gap(z, z_extent).pow(2);
                    if left >= 0 {
                        let key = (y + 9) as usize * dims[1] + (z + 9) as usize;
                        pattern.push((key, (left as u32).isqrt() + 1));
                    }
                }
            }
        }
        let origin = |row: &Row| {
            (row.low[1] - origins[0] - 9) as usize * dims[1]
                + (row.low[2] - origins[1] - 9) as usize
        };
        let mut offsets = Vec::new();
        offsets.try_reserve_exact(cells + 1).ok()?;
        offsets.resize(cells + 1, 0u32);
        for row in &rows {
            let start = origin(row);
            for &(j, _) in &patterns[row.shape()] {
                offsets[start + j] += 1;
            }
        }
        let mut total = 0;
        for n in &mut offsets {
            total += std::mem::replace(n, total);
        }
        // At most 20 MiB plus 512 KiB each for rows and offsets.
        if total > 5 * 1024 * 1024 {
            return None;
        }
        let mut nearby = Vec::new();
        nearby.try_reserve_exact(total as usize).ok()?;
        nearby.resize(total as usize, 0u32);
        // Append in slot order. The four low bits hold X reach in cells.
        for (i, row) in rows.iter().enumerate() {
            let start = origin(row);
            for &(j, half) in &patterns[row.shape()] {
                let cursor = &mut offsets[start + j];
                nearby[*cursor as usize] = ((i as u32) << 4) | half;
                *cursor += 1;
            }
        }
        offsets.rotate_right(1);
        offsets[0] = 0;
        Some(Self {
            rows,
            origins,
            dims,
            offsets,
            nearby,
        })
    }
    fn query(
        &self,
        points: &[[f64; 3]],
        front: usize,
        c: [f64; 3],
        skip: impl Fn([f64; 3]) -> bool,
    ) -> Vec<usize> {
        let [x, y, z] = c.map(|v| v.floor() as i32);
        let (y, z) = (
            (y - self.origins[0]) as usize,
            (z - self.origins[1]) as usize,
        );
        let mut hits = Vec::new();
        if y >= self.dims[0] || z >= self.dims[1] {
            return hits;
        }
        let key = y * self.dims[1] + z;
        let span = &self.nearby[self.offsets[key] as usize..self.offsets[key + 1] as usize];
        let first =
            span.partition_point(|&entry| self.rows[(entry >> 4) as usize].end as usize <= front);
        let mut n = 0;
        for &entry in &span[first..] {
            let row = &self.rows[(entry >> 4) as usize];
            let dx = (entry & 15) as i32;
            let lo = (x - dx - row.high[0]).max(row.start).max(front as i32);
            let hi = (x + dx + 1 - row.low[0]).min(row.end);
            if hi <= lo {
                continue;
            }
            let (lo, hi) = (lo as usize, hi as usize);
            if hits.len() - n < hi - lo {
                hits.resize(hits.len() * 2 + 128, 0);
            }
            for (j, &p) in points[lo..hi].iter().enumerate() {
                hits[n] = lo - front + j;
                n += usize::from(!skip(p));
            }
        }
        hits.truncate(n);
        hits
    }
}
