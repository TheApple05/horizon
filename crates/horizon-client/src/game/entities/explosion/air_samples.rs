//! An air-only ray can pass through the same cell many times. The first
//! insertion still determines Java traversal and the level random stream.
//! Certify redundant samples over a small *interval* of origins. Compute
//! the exact cell, including the double fallback, for every unknown.
use super::{BOUND, DELTAS, Key, RAY_STEPS, UNIT, cell_index, cell_key};
use std::sync::{
    LazyLock, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

const BINS: usize = 8;
const COUNT: usize = BINS * BINS * BINS;
const WIDTH: i64 = UNIT / BINS as i64;
const START: usize = 0x777;
const DECAY: f32 = 0.225_000_01;
const LAST_CERTAIN: usize = 12;

fn index(offset: [f64; 3]) -> usize {
    // A centre immediately below an integer can round up when translated
    // into this cube. The last bin includes its right boundary.
    let [x, y, z] = offset.map(|v| (((v - 7.0) * BINS as f64) as usize).min(BINS - 1));
    (z * BINS + y) * BINS + x
}

/// Only hot bins acquire a table. Ordinary blasts use the direct walk.
/// 512 independent entries of 1,352 u32s at saturation, independent of
/// the world and of worker count. Racing initializations return the same
/// plan. The counter is only a cost heuristic.
pub(super) fn warm(offset: [f64; 3]) -> Option<&'static [u32]> {
    static PLANS: [OnceLock<Vec<u32>>; COUNT] = [const { OnceLock::new() }; COUNT];
    static USES: [AtomicUsize; COUNT] = [const { AtomicUsize::new(0) }; COUNT];
    let key = index(offset);
    let slot = &PLANS[key];
    if let Some(plan) = slot.get() {
        return Some(plan);
    }
    if USES[key].fetch_add(1, Ordering::Relaxed) < 32 {
        return None;
    }
    Some(slot.get_or_init(|| plan(key)))
}

fn plan(key: usize) -> Vec<u32> {
    let bins = [key % BINS, key / BINS % BINS, key / (BINS * BINS)];
    let origin = bins.map(|i| 7 * UNIT + WIDTH * i as i64);
    let mut known = [false; 4096];
    known[START] = true;
    let mut masks = Vec::with_capacity(RAY_STEPS.len());
    for step in RAY_STEPS.iter() {
        let delta = step.map(|v| (v * UNIT as f64) as i64);
        let mut at = origin;
        let mut previous = START;
        let mut mask = 0;
        for n in 1..24 {
            at = std::array::from_fn(|k| at[k] + delta[k]);
            // Include both ends of the bin, expanded by the same 32
            // fixed-point units as cell_index. No rounding can move
            // either walk outside this set of possible cells.
            let low = at.map(|v| ((v - BOUND) / UNIT) as usize);
            let high = at.map(|v| ((v + WIDTH + BOUND) / UNIT) as usize);
            let [x, y, z] = low;
            if low == high {
                let i = (y << 8) | (z << 4) | x;
                // Within this ray, reaching n implies reaching n-1.
                if !known[i] && previous != i {
                    mask |= 1 << n;
                }
                // Even a zero draw reaches steps 0..=12. Later samples
                // cannot prove anything about a different ray.
                if n <= LAST_CERTAIN {
                    known[i] = true;
                }
                previous = i;
            } else {
                let [x2, y2, z2] = high;
                if (y..=y2)
                    .any(|j| (z..=z2).any(|k| (x..=x2).any(|i| !known[(j << 8) | (k << 4) | i])))
                {
                    mask |= 1 << n;
                }
                previous = usize::MAX;
            }
        }
        masks.push(mask);
    }
    masks
}

/// Minimum starting power still positive after n actual f32
/// subtractions. Positive f32 bit patterns sort in numerical order and
/// each rounded subtraction is monotone.
static MINIMUM: LazyLock<[f32; 24]> = LazyLock::new(|| {
    std::array::from_fn(|n| {
        let (mut a, mut b) = (0, 8.0f32.to_bits());
        while a < b {
            let mid = a + (b - a) / 2;
            let mut test = f32::from_bits(mid);
            for _ in 0..n {
                test -= DECAY;
            }
            if test > 0.0 {
                b = mid;
            } else {
                a = mid + 1;
            }
        }
        f32::from_bits(a)
    })
});

// A normal air ray starts at 2.8..=5.2. In [2, 8), five
// mantissa bits give buckets at most 1/8 wide. Each crosses at
// most one power threshold. Only the final comparison is numeric,
// with the same exact f32 transition as the full walk.
const BASE: u32 = 2.0f32.to_bits();
const SHIFT: u32 = 18;
type Cutoffs = [(u32, f32); 64];
static CUTOFFS: LazyLock<Cutoffs> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let lo = BASE + ((i as u32) << SHIFT);
        let n = MINIMUM.partition_point(|&v| v.to_bits() < lo);
        assert!(
            MINIMUM
                .get(n + 1)
                .is_none_or(|v| v.to_bits() >= lo + (1 << SHIFT))
        );
        (n as u32, MINIMUM.get(n).copied().unwrap_or(f32::INFINITY))
    })
});

#[inline]
fn steps(power: f32, cutoff: &Cutoffs) -> u32 {
    let key = power.to_bits().wrapping_sub(BASE) >> SHIFT;
    if let Some(&(n, edge)) = cutoff.get(key as usize) {
        n + u32::from(power >= edge)
    } else {
        MINIMUM.partition_point(|&p| p <= power) as u32
    }
}

pub(super) fn gather<C>(
    ctx: &mut C,
    center: [f64; 3],
    lo: [i32; 3],
    draw: impl Fn(&mut C) -> f32,
    start: u64,
    masks: &[u32],
) -> Vec<Key> {
    debug_assert_eq!(masks.len(), DELTAS.len());
    let mut fresh = [1u8; 4096];
    let mut order = [0u16; 4097];
    fresh[START] = 0;
    order[0] = START as u16;
    let mut count = 1;
    let cutoff = &*CUTOFFS;
    for (ray, (&delta, &mask)) in DELTAS.iter().zip(masks).enumerate() {
        let power = 4.0 * (0.7 + draw(ctx) * 0.6);
        let mut live = ((1u32 << steps(power, cutoff)) - 1) & mask;
        while live != 0 {
            let n = live.trailing_zeros();
            live &= live - 1;
            let at = start.wrapping_add(delta.wrapping_mul(u64::from(n)));
            let i = cell_index(center, lo, ray, n, at);
            order[count] = i as u16;
            count += usize::from(fresh[i]);
            fresh[i] = 0;
        }
    }
    order[..count]
        .iter()
        .map(|&i| cell_key(lo, usize::from(i)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_transitions_and_required_prefix() {
        // Check both sides of every bucket boundary, including the
        // transitions into and out of the lookup range.
        for i in 0..=64 {
            let lo = f32::from_bits(BASE + (i << SHIFT));
            for power in [lo.next_down(), lo, lo.next_up()] {
                let expected = MINIMUM.partition_point(|&p| p <= power);
                assert_eq!(steps(power, &CUTOFFS) as usize, expected);
            }
        }
        // Include the two neighbours of every exact strength transition.
        for &edge in MINIMUM.iter().skip(1) {
            for power in [edge.next_down(), edge, edge.next_up()] {
                let mut p = power;
                let mut n = 0;
                while p > 0.0 {
                    p -= DECAY;
                    n += 1;
                }
                assert_eq!(steps(power, &CUTOFFS), n);
            }
        }
        assert!(steps(4.0 * 0.7, &CUTOFFS) as usize > LAST_CERTAIN);
        assert_eq!(steps(4.0 * (0.7 + 0.6), &CUTOFFS), 24);
    }

    #[test]
    fn first_visits_and_draws_match_the_full_walk() {
        for i in 0..=BINS {
            let t = i as f64 / BINS as f64;
            let face = [t - 1., 170. + t, 29_999_980. + t];
            for center in [face.map(f64::next_down), face, face.map(f64::next_up)] {
                let lo = center.map(|v| v.floor() as i32 - 7);
                let offset = std::array::from_fn(|k| center[k] - f64::from(lo[k]));
                let samples = plan(index(offset));
                for strengths in [[0.; 3], [1f32.next_down(); 3], [0., 0.5, 1f32.next_down()]] {
                    let draw = |s: &mut usize| {
                        let r = strengths[*s % strengths.len()];
                        *s += 1;
                        r
                    };
                    let (mut a, mut b) = (0, 0);
                    let full = super::super::walk::<false, _>(&mut a, center, lo, draw, |_, _| 0.);
                    let short = gather(
                        &mut b,
                        center,
                        lo,
                        draw,
                        super::super::packed(offset),
                        &samples,
                    );
                    assert_eq!(a, b);
                    assert_eq!(b, RAY_STEPS.len());
                    assert!(full == short, "first insertion order at {center:?}");
                }
            }
        }
    }
}
