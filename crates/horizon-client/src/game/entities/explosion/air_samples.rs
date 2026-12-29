//! Skip samples only when their cells are already known to be present.
//! The exact walk still resolves every candidate near a cell face.
use super::{BOUND, DELTAS, Key, RAY_STEPS, UNIT, cell_index, cell_key};
use std::sync::{LazyLock, OnceLock};

const BINS: usize = 64;
const WIDTH: i64 = UNIT / BINS as i64;
const DECAY: f32 = 0.225_000_01;
const START: usize = 0x777;

// On the faces parallel to XY, consecutive rays often point to opposite
// sides. Pick the two closest rays from the last 64, separately from
// calculating the masks. The choice affects only how much work we can skip.
const HISTORY: usize = 64;
static NEIGHBORS: LazyLock<Vec<[u8; 2]>> = LazyLock::new(|| {
    RAY_STEPS
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut best = [(f64::INFINITY, 0); 2];
            for j in i.saturating_sub(HISTORY)..i {
                let q = RAY_STEPS[j];
                let d = (p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2);
                if d < best[0].0 {
                    best[1] = best[0];
                    best[0] = (d, j);
                } else if d < best[1].0 {
                    best[1] = (d, j);
                }
            }
            best.map(|(_, j)| (j % HISTORY) as u8)
        })
        .collect()
});

// Bits 1..23 mark possible crossings. Bits 24..46 compare these samples
// with a prior nearby ray. Bits 47..63 compare the first 17 with a second.
// A mask for a single axis never assumes the other two also agreed.
fn crossings(axis: usize, offset: f64) -> &'static [u64] {
    static MASKS: [[OnceLock<Vec<u64>>; BINS]; 3] =
        [const { [const { OnceLock::new() }; BINS] }; 3];
    let bin = (((offset - 7.0) * BINS as f64) as usize).min(BINS - 1);
    MASKS[axis][bin].get_or_init(|| {
        let origin = 7 * UNIT + bin as i64 * WIDTH;
        let mut previous = [[-1_i8; 24]; HISTORY];
        RAY_STEPS
            .iter()
            .zip(NEIGHBORS.iter())
            .enumerate()
            .map(|(i, (step, &[first, second]))| {
                let delta = (step[axis] * UNIT as f64) as i64;
                let mut prior = 7;
                let mut mask = 0u64;
                for n in 1..24 {
                    let at = origin + delta * n as i64;
                    let low = (at - BOUND) / UNIT;
                    let high = (at + WIDTH + BOUND) / UNIT;
                    let cell = if low == high { low as i8 } else { -1 };
                    if cell == -1 || cell != prior {
                        mask |= 1_u64 << n;
                    }
                    if cell == -1 || cell != previous[first as usize][n] {
                        mask |= 1_u64 << (23 + n);
                    }
                    if n <= 17 && (cell == -1 || cell != previous[second as usize][n]) {
                        mask |= 1_u64 << (46 + n);
                    }
                    prior = cell;
                    previous[i % HISTORY][n] = cell;
                }
                mask
            })
            .collect()
    })
}

// Minimum power still positive after n rounded subtractions. Both the
// input and the resulting sequence are monotone in positive f32 bits.
static THRESHOLDS: LazyLock<[f32; 25]> = LazyLock::new(|| {
    std::array::from_fn(|n| {
        let (mut lo, mut hi) = (0, 8.0f32.to_bits());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let mut p = f32::from_bits(mid);
            for _ in 0..n {
                p -= DECAY;
            }
            if p > 0.0 {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        f32::from_bits(lo)
    })
});

// Between 2 and 8 the top five mantissa bits divide each exponent into
// bins at most 0.125 wide. A bin can straddle only one DECAY transition.
const BASE: u32 = 2.0_f32.to_bits();
const SHIFT: u32 = 18;
type Edges = [(u32, u32); 64];
static EDGES: LazyLock<Edges> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let lo = BASE + ((i as u32) << SHIFT);
        let n = THRESHOLDS.partition_point(|x| x.to_bits() < lo);
        assert!(
            THRESHOLDS
                .get(n + 1)
                .is_none_or(|x| x.to_bits() >= lo + (1 << SHIFT))
        );
        (
            n as u32,
            THRESHOLDS.get(n).map_or(u32::MAX, |x| x.to_bits()),
        )
    })
});

#[inline]
fn reach(power: f32, edges: &Edges) -> u32 {
    let bits = power.to_bits();
    let bin = bits.wrapping_sub(BASE) >> SHIFT;
    if let Some(&(n, edge)) = edges.get(bin as usize) {
        n + u32::from(bits >= edge)
    } else {
        THRESHOLDS.partition_point(|&p| p <= power) as u32
    }
}

// Even the smallest power-four draw (2.8) reaches step 12 after
// losing 0.22500001 per step in air. Certify a set of cells for a
// quarter-block bin of origins. This applies to membership only. It
// says nothing about which ray first visited a particular cell.
const LAST_CERTAIN: u32 = 12;
const PARTS: usize = 4;
const WIDTH_PER_PART: i64 = UNIT / PARTS as i64;

struct Interior {
    cells: [u64; 64],
    // Bits to retain through LAST_CERTAIN. Later visits always survive
    // this filter and still obey the exact per-ray strength.
    possible: Vec<u16>,
}

impl Interior {
    fn for_offset(offset: [f64; 3]) -> &'static Self {
        const N: usize = PARTS * PARTS * PARTS;
        static BINS: [OnceLock<Interior>; N] = [const { OnceLock::new() }; N];
        let [x, y, z] = offset.map(|v| (((v - 7.) * PARTS as f64) as usize).min(PARTS - 1));
        BINS[x + PARTS * (y + PARTS * z)].get_or_init(|| {
            let lower = [x, y, z].map(|i| 7 * UNIT + i as i64 * WIDTH_PER_PART);
            Self::build(lower)
        })
    }

    fn build(lower: [i64; 3]) -> Self {
        let mut cells = [0_u64; 64];
        cells[START >> 6] |= 1 << (START & 63);
        let mut possible = vec![0_u16; RAY_STEPS.len()];
        // Enlarge each end by the full rounding allowance of cell_index.
        // A sample with only one possible result certifies that cell for
        // every explosion in the bin, including exact faces.
        fn ranges(lower: [i64; 3], mut handle: impl FnMut(usize, u32, [usize; 3], [usize; 3])) {
            for (ray, step) in RAY_STEPS.iter().enumerate() {
                let delta = step.map(|v| (v * UNIT as f64) as i64);
                for n in 1..=LAST_CERTAIN {
                    let p: [i64; 3] = std::array::from_fn(|k| lower[k] + delta[k] * i64::from(n));
                    let first = p.map(|v| ((v - BOUND) / UNIT) as usize);
                    let last = p.map(|v| ((v + WIDTH_PER_PART + BOUND) / UNIT) as usize);
                    handle(ray, n, first, last);
                }
            }
        }
        ranges(lower, |_, _, first, last| {
            if first == last {
                let [x, y, z] = first;
                let at = (y << 8) | (z << 4) | x;
                cells[at >> 6] |= 1 << (at & 63);
            }
        });
        // A straddling sample may be skipped only if every cell in
        // its inclusive box already has an independent witness.
        ranges(lower, |ray, n, first, last| {
            if first == last {
                return;
            }
            let [x0, y0, z0] = first;
            let [x1, y1, z1] = last;
            for y in y0..=y1 {
                for z in z0..=z1 {
                    for x in x0..=x1 {
                        let at = (y << 8) | (z << 4) | x;
                        if cells[at >> 6] & (1 << (at & 63)) == 0 {
                            possible[ray] |= 1 << n;
                            return;
                        }
                    }
                }
            }
        });
        Self { cells, possible }
    }
}

#[inline]
fn visit<const AIR: bool, C>(
    ctx: &mut C,
    center: [f64; 3],
    lo: [i32; 3],
    draw: impl Fn(&mut C) -> f32,
    cost: impl Fn(&mut C, [i32; 3]) -> f32,
    interior: Option<&Interior>,
    mut visit: impl FnMut(usize),
) {
    let offset = std::array::from_fn(|k| center[k] - f64::from(lo[k]));
    let start = super::packed(offset);
    let [x, y, z] = std::array::from_fn(|axis| crossings(axis, offset[axis]));
    let mut reaches = [0u32; HISTORY];
    let mut costs = if AIR { Vec::new() } else { vec![-1.0f32; 4096] };
    let edges = &*EDGES;
    let neighbors = &*NEIGHBORS;
    for (ray, ((&delta, &a), (&b, &c))) in DELTAS.iter().zip(x).zip(y.iter().zip(z)).enumerate() {
        let mut power = 4.0 * (0.7 + draw(ctx) * 0.6);
        let mask = a | b | c;
        let mut clear = (1u32 << reach(power, edges)) - 1;
        let changed = (mask as u32) | 1;
        let [first, second] = neighbors[ray];
        // All rays start in the same cell. Bit 23 describes a possible
        // change at the far end, not the origin. Trust bit zero only when
        // the prior ray actually crossed the origin without resistance.
        let same_a = (!((mask >> 23) as u32) | 1) & reaches[first as usize];
        let same_b = !((mask >> 46) as u32) & reaches[second as usize] & ((1 << 18) - 2);
        let mut live = changed & !(same_a | same_b) & clear;
        if let Some(interior) = interior {
            let upper = u32::MAX << (LAST_CERTAIN + 1);

            live &= upper | u32::from(interior.possible[ray]);
        }
        while live != 0 {
            let mut n = live.trailing_zeros();
            live &= live - 1;
            let mut at = start.wrapping_add(delta.wrapping_mul(u64::from(n)));
            let mut i = if n == 0 {
                START
            } else {
                cell_index(center, lo, ray, n, at)
            };
            if !AIR {
                let take = &mut costs[i];
                if *take < 0.0 {
                    *take = cost(ctx, cell_key(lo, i).0);
                    debug_assert!(*take >= 0.0);
                }
                if *take > 0.0 {
                    // No earlier sample had resistance. Replay the exact
                    // rounded subtractions up to this point. From here on
                    // even repeated visits to a cell can absorb power.
                    clear = (1 << n) - 1;
                    for _ in 0..n {
                        power -= DECAY;
                    }
                    loop {
                        if costs[i] < 0.0 {
                            costs[i] = cost(ctx, cell_key(lo, i).0);
                            debug_assert!(costs[i] >= 0.0);
                        }
                        power -= costs[i];
                        if power <= 0.0 {
                            break;
                        }
                        visit(i);
                        power -= DECAY;
                        if power <= 0.0 {
                            break;
                        }
                        n += 1;
                        at = at.wrapping_add(delta);
                        i = cell_index(center, lo, ray, n, at);
                    }
                    break;
                }
            }
            visit(i);
        }
        reaches[ray % HISTORY] = clear;
    }
}

pub(super) fn membership<C>(
    ctx: &mut C,
    center: [f64; 3],
    lo: [i32; 3],
    draw: impl Fn(&mut C) -> f32,
) -> [u64; 64] {
    let interior = Interior::for_offset(std::array::from_fn(|i| center[i] - f64::from(lo[i])));
    let mut bits = interior.cells;
    visit::<true, _>(
        ctx,
        center,
        lo,
        draw,
        |_, _| 0.0,
        Some(interior),
        |i| bits[i >> 6] |= 1u64 << (i & 63),
    );
    bits
}

pub(super) fn collect<const AIR: bool, C>(
    ctx: &mut C,
    center: [f64; 3],
    lo: [i32; 3],
    draw: impl Fn(&mut C) -> f32,
    cost: impl Fn(&mut C, [i32; 3]) -> f32,
) -> Vec<Key> {
    let mut fresh = [1u8; 4096];
    // At most 4096 unique cells plus a scratch slot for a repeated visit.
    let mut order = [0u16; 4097];
    let mut count = 0;
    visit::<AIR, _>(ctx, center, lo, draw, cost, None, |i| {
        order[count] = i as u16;
        count += usize::from(fresh[i]);
        fresh[i] = 0;
    });
    order[..count]
        .iter()
        .map(|&i| cell_key(lo, usize::from(i)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certified_air_membership_matches_every_sample_on_faces_and_extreme_draws() {
        for k in 0..64 {
            let p: [f64; 3] = std::array::from_fn(|a| {
                [-29_999_980., 243., -1.][a] + f64::from((k >> (a * 2)) & 3) * 0.25
            });
            for center in [p, p.map(f64::next_down), p.map(f64::next_up)] {
                let lo = center.map(|v| v.floor() as i32 - 7);
                for draw in [0.0, 1.0_f32.next_down()] {
                    let mut expected = [0u64; 64];
                    for step in RAY_STEPS.iter() {
                        let mut at = center;
                        let mut power = 4. * (0.7 + draw * 0.6);
                        while power > 0. {
                            let [x, y, z]: [usize; 3] =
                                std::array::from_fn(|a| (at[a].floor() as i32 - lo[a]) as usize);
                            let bit = (y << 8) | (z << 4) | x;
                            expected[bit >> 6] |= 1 << (bit & 63);
                            for a in 0..3 {
                                at[a] += step[a];
                            }
                            power -= DECAY;
                        }
                    }
                    assert_eq!(
                        membership(&mut (), center, lo, |_| draw),
                        expected,
                        "{center:?} {draw}"
                    );
                }
            }
        }
    }

    #[test]
    fn exact_transitions_and_required_prefix() {
        // Check both sides of every bucket boundary, including the
        // transitions into and out of the lookup range.
        for i in 0..=64 {
            let lo = f32::from_bits(BASE + (i << SHIFT));
            for power in [lo.next_down(), lo, lo.next_up()] {
                let expected = THRESHOLDS.partition_point(|&p| p <= power);
                assert_eq!(reach(power, &EDGES) as usize, expected);
            }
        }
        // Include the two neighbours of every exact strength transition.
        for &edge in THRESHOLDS.iter().skip(1) {
            for power in [edge.next_down(), edge, edge.next_up()] {
                let mut p = power;
                let mut n = 0;
                while p > 0.0 {
                    p -= DECAY;
                    n += 1;
                }
                assert_eq!(reach(power, &EDGES), n);
            }
        }
        assert!(reach(4.0 * 0.7, &EDGES) > LAST_CERTAIN);
        assert_eq!(reach(4.0 * (0.7 + 0.6), &EDGES), 24);
    }

    #[test]
    fn first_visits_and_draws_match_the_full_walk() {
        for i in 0..=8 {
            let t = i as f64 / 8.0;
            let face = [t - 1., 170. + t, 29_999_980. + t];
            for center in [face.map(f64::next_down), face, face.map(f64::next_up)] {
                let lo = center.map(|v| v.floor() as i32 - 7);
                for strengths in [[0.; 3], [1f32.next_down(); 3], [0., 0.5, 1f32.next_down()]] {
                    let draw = |s: &mut usize| {
                        let r = strengths[*s % strengths.len()];
                        *s += 1;
                        r
                    };
                    let (mut a, mut b) = (0, 0);
                    let mut full = Vec::new();
                    let mut used = [false; 4096];
                    for step in RAY_STEPS.iter() {
                        let mut at = center;
                        let mut power = 4.0 * (0.7 + draw(&mut a) * 0.6);
                        while power > 0.0 {
                            let [x, y, z]: [usize; 3] =
                                std::array::from_fn(|i| (at[i].floor() as i32 - lo[i]) as usize);
                            let index = (y << 8) | (z << 4) | x;
                            if !std::mem::replace(&mut used[index], true) {
                                full.push(cell_key(lo, index));
                            }
                            for i in 0..3 {
                                at[i] += step[i];
                            }
                            power -= DECAY;
                        }
                    }
                    let short = collect::<true, _>(&mut b, center, lo, draw, |_, _| 0.0);
                    assert_eq!(a, b);
                    assert_eq!(b, RAY_STEPS.len());
                    assert!(full == short, "first insertion order at {center:?}");
                }
            }
        }
    }
}
