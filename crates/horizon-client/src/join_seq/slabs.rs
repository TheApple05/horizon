//! For a run of front removals, project slots or rows onto axis intervals.
//! Intersecting the masks visits possible hits in join order. The caller
//! checks each candidate against the exact sphere.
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
        // For long runs advancing along X, a pair of Y and Z masks over
        // whole rows can replace all three masks over individual slots.
        // Short lists and tight stacks benefit less from rejecting rows.
        let layout = if positions.len() >= 49_152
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

/// Bounds over a consecutive range of slots. X is stored as x minus the
/// original slot, so the bounds give a conservative interval of slots for
/// any X range. There is no assumption of equal spacing or sorted points.
#[derive(Debug)]
struct Row {
    first: usize,
    end: usize,
    low: [f64; 3],
    high: [f64; 3],
}

#[derive(Debug)]
struct Rows {
    rows: Vec<Row>,
    masks: Vec<u64>,
    pitch: usize,
    origins: [i32; 2],
    counts: [usize; 2],
}

impl Rows {
    fn build(points: &[[f64; 3]], min: [f64; 3], max: [f64; 3]) -> Option<Self> {
        // Bound both the failed attempt on irregular data and retained
        // memory. At most one row per 24 slots and 8 MiB of masks.
        let limit = points.len() / 24;
        let mut rows = Vec::new();
        rows.try_reserve_exact(limit).ok()?;
        let mut first = 0;
        while first < points.len() {
            if rows.len() == limit {
                return None;
            }
            let mut low = points[first];
            low[0] -= first as f64;
            let mut high = low;
            let mut end = first + 1;
            while let Some(&at) = points.get(end) {
                let value = [at[0] - end as f64, at[1], at[2]];
                if (0..3).any(|k| value[k] - low[k] > 1. || high[k] - value[k] > 1.) {
                    break;
                }
                for k in 0..3 {
                    low[k] = low[k].min(value[k]);
                    high[k] = high[k].max(value[k]);
                }
                end += 1;
            }
            rows.push(Row {
                first,
                end,
                low,
                high,
            });
            first = end;
        }
        let origins = [1, 2].map(|k| (min[k] - RANGE).floor() as i32);
        let counts =
            [1, 2].map(|k| ((max[k] + RANGE).floor() as i32 - origins[k - 1] + 1) as usize);
        let pitch = rows.len().div_ceil(64);
        let cells = pitch.checked_mul(counts[0] + counts[1])?;
        if cells > (1 << 20) {
            return None;
        }
        let mut masks = Vec::new();
        masks.try_reserve_exact(cells).ok()?;
        masks.resize(cells, 0u64);
        for (index, row) in rows.iter().enumerate() {
            for k in [1, 2] {
                let offset = if k == 1 { 0 } else { counts[0] };
                let bin = |x: f64| offset + (x.floor() as i32 - origins[k - 1]) as usize;
                for j in bin(row.low[k] - RANGE)..=bin(row.high[k] + RANGE) {
                    masks[j * pitch + index / 64] |= 1u64 << (index & 63);
                }
            }
        }
        Some(Self {
            rows,
            masks,
            pitch,
            origins,
            counts,
        })
    }

    fn bucket(&self, axis: usize, x: f64) -> Option<&[u64]> {
        let j = (x.floor() as i32 - self.origins[axis]) as usize;
        if j >= self.counts[axis] {
            return None;
        }
        let at = if axis == 0 { 0 } else { self.counts[0] };
        let lo = (at + j) * self.pitch;
        Some(&self.masks[lo..lo + self.pitch])
    }

    fn query(
        &self,
        points: &[[f64; 3]],
        front: usize,
        c: [f64; 3],
        skip: impl Fn([f64; 3]) -> bool,
    ) -> Vec<usize> {
        let mut hits = Vec::new();
        let Some(y) = self.bucket(0, c[1]) else {
            return hits;
        };
        let Some(z) = self.bucket(1, c[2]) else {
            return hits;
        };
        let start = self.rows.partition_point(|row| row.end <= front);
        let mut n = 0;
        for w in start / 64..self.pitch {
            let mut mask = y[w] & z[w];
            if w == start / 64 {
                mask &= u64::MAX << (start & 63);
            }
            while mask != 0 {
                let i = w * 64 + mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let row = &self.rows[i];
                // The closest YZ point of this row bounds how far X can
                // reach. RANGE includes the same outward margin used to
                // populate the masks. Keep the original exact predicate.
                let gap = |k: usize| c[k].clamp(row.low[k], row.high[k]) - c[k];
                let dx2 = RANGE * RANGE - (gap(1).powi(2) + gap(2).powi(2));
                if dx2 < 0. {
                    continue;
                }
                let dx = dx2.sqrt();
                let lo = row
                    .first
                    .max(front)
                    .max((c[0] - dx - row.high[0]).ceil() as usize);
                let end = row.end.min((c[0] + dx - row.low[0] + 1.) as usize);
                if lo >= end {
                    continue;
                }
                // The residual X width is at most one block, so a sphere
                // overlaps at most 18 slots of a row.
                if hits.len() - n < end - lo {
                    hits.resize(hits.len() * 2 + 128, 0);
                }
                for (k, &p) in points[lo..end].iter().enumerate() {
                    hits[n] = lo - front + k;
                    n += usize::from(!skip(p));
                }
            }
        }
        hits.truncate(n);
        hits
    }
}
