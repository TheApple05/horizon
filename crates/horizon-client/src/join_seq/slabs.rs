//! For a run of front removals, project each slot onto intervals on
//! each axis. A bucket records every slot within reach of *any* centre
//! in that interval. Intersecting the three masks visits possible hits
//! already in join order. The caller still checks the exact sphere.
use super::Joined;

#[derive(Debug)]
pub(super) struct Slabs {
    start: usize,
    width: f64,
    lo: [i32; 3],
    dims: [usize; 3],
    pitch: usize,
    high: usize,
    bits: Vec<u64>,
    positions: Vec<[f64; 3]>,
}

impl Slabs {
    // This covers an 8-block reach plus the broad phase margin.
    // At 31 million, a 0.00001 gap exceeds 2,600 double ulps.
    const RANGE: f64 = 8.00002;
    fn ix(x: f64, width: f64) -> i32 {
        (x / width).floor() as i32
    }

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
        let mut lo = min.map(|v| Self::ix(v - Self::RANGE, 1.));
        let mut hi = max.map(|v| Self::ix(v + Self::RANGE, 1.));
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
        let pitch = items.len().div_ceil(64);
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
                let a = (Self::ix(p[axis] - Self::RANGE, width) - lo[axis]) as usize;
                let b = (Self::ix(p[axis] + Self::RANGE, width) - lo[axis]) as usize;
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
        Some(Box::new(Self {
            start,
            width,
            lo,
            dims,
            pitch,
            high,
            bits,
            positions,
        }))
    }
    fn bucket(&self, axis: usize, start: usize, at: f64) -> Option<&[u64]> {
        let index = Self::ix(at, self.width).checked_sub(self.lo[axis])? as usize;
        if index >= self.dims[axis] {
            return None;
        }
        let base = (start + index) * (self.pitch + self.high);
        Some(&self.bits[base..base + self.pitch + self.high])
    }
    pub(super) fn query(
        &self,
        front: usize,
        c: [f64; 3],
        skip: impl Fn([f64; 3]) -> bool,
    ) -> Vec<usize> {
        // Each coarse bit covers 64 words, each low bit one slot.
        // Removing a prefix changes only the first live bit.
        let front = front - self.start;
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
                    n += usize::from(!skip(self.positions[i]));
                }
            }
        }
        hits.truncate(n);
        hits
    }
}
