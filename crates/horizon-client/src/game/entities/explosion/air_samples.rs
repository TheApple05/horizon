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

// A draw below 1/32 reaches exactly 13 samples. For a larger draw,
// 20 low mantissa bits span at most 1/16. The resulting change in
// power is smaller than one decay. Resolve any bin that straddles
// a cutoff once with the same rounded operations as the walk.
const BASE: u32 = 0.03125_f32.to_bits();
const SHIFT: u32 = 20;
type Edges = [u32; 64];
static EDGES: LazyLock<Edges> = LazyLock::new(|| {
    let count = |bits| {
        let power = 4.0 * (0.7 + f32::from_bits(bits) * 0.6);
        THRESHOLDS.partition_point(|&t| t <= power) as u32
    };
    assert_eq!(count(0), count(BASE));
    std::array::from_fn(|i| {
        let mut lo = BASE + ((i as u32) << SHIFT);
        let mut hi = lo + (1 << SHIFT);
        let n = count(lo);
        assert!(count(hi - 1) <= n + 1);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if count(mid) > n {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        ((n + 1) << 24).wrapping_sub(hi)
    })
});

#[inline]
fn reach(draw: f32, edges: &Edges) -> u32 {
    debug_assert!((0.0..=1.0).contains(&draw));
    let bits = draw.to_bits().max(BASE);
    let bin = (bits.wrapping_sub(BASE) >> SHIFT) & 63;
    bits.wrapping_add(edges[bin as usize]) >> 24
}

// Even the smallest power-four draw (2.8) reaches step 12 after
// losing 0.22500001 per step in air. Certify a set of cells for a
// quarter-block bin of origins. This applies to membership only. It
// says nothing about which ray first visited a particular cell.
const LAST_CERTAIN: u32 = 12;
const PARTS: usize = 4;
const WIDTH_PER_PART: i64 = UNIT / PARTS as i64;

struct Interior {
    // Bits to retain through LAST_CERTAIN. Later visits always survive
    // this filter and still obey the exact per-ray strength.
    words: Vec<u64>,
    base: [u8; 4096],
    covers_eight: bool,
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
        let covers_eight = possible.iter().all(|m| m & 255 == 0);
        let words = group_words(|i| (possible[i] >> 8) | (!0 << (LAST_CERTAIN + 1 - 8)));
        let base = unpack(cells);
        Self {
            covers_eight,
            words,
            base,
        }
    }
}

#[inline]
fn visit<const AIR: bool, C>(
    ctx: &mut C,
    center: [f64; 3],
    lo: [i32; 3],
    draw: impl Fn(&mut C) -> f32,
    cost: impl Fn(&mut C, [i32; 3]) -> f32,
    mut visit: impl FnMut(usize),
) {
    let offset = std::array::from_fn(|k| center[k] - f64::from(lo[k]));
    let start = super::packed(offset);
    let [x, y, z] = std::array::from_fn(|axis| crossings(axis, offset[axis]));
    let mut reaches = [0u32; HISTORY];
    let mut costs = if AIR { Vec::new() } else { vec![-1.0f32; 4096] };
    let edges = &*EDGES;
    let neighbors = &*NEIGHBORS;
    let deltas = &*DELTAS;
    for (ray, ((&delta, &a), (&b, &c))) in deltas.iter().zip(x).zip(y.iter().zip(z)).enumerate() {
        let draw = draw(ctx);
        let mut power = 4.0 * (0.7 + draw * 0.6);
        let mask = a | b | c;
        let mut clear = (1u32 << reach(draw, edges)) - 1;
        let changed = (mask as u32) | 1;
        let [first, second] = neighbors[ray];
        // All rays start in the same cell. Bit 23 describes a possible
        // change at the far end, not the origin. Trust bit zero only when
        // the prior ray actually crossed the origin without resistance.
        let same_a = (!((mask >> 23) as u32) | 1) & reaches[first as usize];
        let same_b = !((mask >> 46) as u32) & reaches[second as usize] & ((1 << 18) - 2);
        let mut live = changed & !(same_a | same_b) & clear;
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

fn membership<C>(
    ctx: &mut C,
    center: [f64; 3],
    lo: [i32; 3],
    draw: impl Fn(&mut C) -> f32,
) -> [u64; 64] {
    let mut bits = [0u64; 64];
    visit::<true, _>(
        ctx,
        center,
        lo,
        draw,
        |_, _| 0.0,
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
    visit::<AIR, _>(ctx, center, lo, draw, cost, |i| {
        order[count] = i as u16;
        count += usize::from(fresh[i]);
        fresh[i] = 0;
    });
    order[..count]
        .iter()
        .map(|&i| cell_key(lo, usize::from(i)))
        .collect()
}

// Each ray still consumes its original draw. Air membership is independent
// of order. Put the four quadrants of a face in 16-bit fields in one word.
// Within each quadrant, two neighbours are one column and one row back.
const PACKETS: usize = 1_352 / 4;
#[derive(Clone, Copy)]
struct Packet {
    rays: [u16; 4],
    row: usize,
}
static PACK: LazyLock<Vec<Packet>> = LazyLock::new(|| {
    let mut keys = [u16::MAX; 4096];
    let mut n = 0u16;
    for x in 0..16 {
        for y in 0..16 {
            for z in 0..16 {
                if x == 0 || x == 15 || y == 0 || y == 15 || z == 0 || z == 15 {
                    keys[x * 256 + y * 16 + z] = n;
                    n += 1;
                }
            }
        }
    }
    let mut groups = Vec::with_capacity(PACKETS);
    let mut used = [false; 1_352];
    for axis in 0..3 {
        let width = if axis == 2 { 7 } else { 8 };
        let height = if axis == 0 { 8 } else { 7 };
        for side in [0, 15] {
            for r in 0..height {
                for c in 0..width {
                    let rays = std::array::from_fn(|k| {
                        let h = r + (k >> 1) * height + (8 - height);
                        let w = c + (k & 1) * width + (8 - width);
                        let [x, y, z] = match axis {
                            0 => [side, h, w],
                            1 => [h, side, w],
                            _ => [h, w, side],
                        };
                        let id = keys[x * 256 + y * 16 + z];
                        assert!(!used[id as usize]);
                        used[id as usize] = true;
                        id
                    });
                    groups.push(Packet { rays, row: width });
                }
            }
        }
    }
    assert!(used.into_iter().all(|x| x));
    groups
});

fn group_words(mut f: impl FnMut(usize) -> u16) -> Vec<u64> {
    PACK.iter()
        .map(|g| {
            let [a, b, c, d] = g.rays.map(|i| u64::from(f(i as usize)));
            a | (b << 16) | (c << 32) | (d << 48)
        })
        .collect()
}

// Each mask compares this component with the previous step, previous
// packet or previous row, respectively. Uncertain floors always survive.
// At the edge of a face the prior packet can belong to another face.
// It is still an earlier witness if it reached this identical cell.
fn faces(axis: usize, offset: f64) -> &'static [[u64; 3]] {
    static MASKS: [[OnceLock<Vec<[u64; 3]>>; BINS]; 3] =
        [const { [const { OnceLock::new() }; BINS] }; 3];
    let bin = (((offset - 7.0) * BINS as f64) as usize).min(BINS - 1);
    MASKS[axis][bin].get_or_init(|| {
        let origin = 7 * UNIT + bin as i64 * WIDTH;
        let mut prev = [[[-1_i8; 16]; 4]; 8];
        PACK.iter()
            .enumerate()
            .map(|(g, p)| {
                let mut word = [0u64; 3];
                for (k, &j) in p.rays.iter().enumerate() {
                    let delta = (RAY_STEPS[j as usize][axis] * UNIT as f64) as i64;
                    let mut prior = -1_i8;
                    for t in 0..16 {
                        let n = t + 8;
                        let at = origin + delta * n as i64;
                        let lo = (at - BOUND) / UNIT;
                        let hi = (at + WIDTH + BOUND) / UNIT;
                        let cell = if lo == hi { lo as i8 } else { -1 };
                        let flag = 1_u64 << (16 * k + t);
                        if cell < 0 || cell != prior {
                            word[0] |= flag;
                        }
                        if cell < 0 || cell != prev[(g + 7) & 7][k][t] {
                            word[1] |= flag;
                        }
                        if cell < 0 || cell != prev[(g + 8 - p.row) & 7][k][t] {
                            word[2] |= flag;
                        }
                        prior = cell;
                        prev[g & 7][k][t] = cell;
                    }
                }
                word
            })
            .collect()
    })
}

fn unpack(words: [u64; 64]) -> [u8; 4096] {
    std::array::from_fn(|i| ((words[i >> 6] >> (i & 63)) & 1) as u8)
}
pub(super) fn batch(center: [f64; 3], lo: [i32; 3], draws: &[f32]) -> [u8; 4096] {
    let offset = std::array::from_fn(|k| center[k] - f64::from(lo[k]));
    let interior = Interior::for_offset(offset);
    assert_eq!(draws.len(), RAY_STEPS.len());
    if !interior.covers_eight {
        return unpack(membership(&mut draws.iter(), center, lo, |it| {
            *it.next().unwrap()
        }));
    }
    let mut bits = interior.base;
    let start = super::packed(offset);
    let [x, y, z] = std::array::from_fn(|k| {
        let a: &[[u64; 3]; PACKETS] = faces(k, offset[k]).try_into().unwrap();
        a
    });
    let ix: &[u64; PACKETS] = (&interior.words[..]).try_into().unwrap();
    let delta = &*DELTAS;
    let groups: &[Packet; PACKETS] = (&PACK[..]).try_into().unwrap();
    let edges = &*EDGES;
    use horizon_client::ray_grid::{Packets, Walk};
    static PACKED: LazyLock<Option<Packets>> = LazyLock::new(|| {
        Packets::try_new(&DELTAS, PACK.iter().map(|group| (group.rays, group.row)))
    });
    if let Some(packets) = &*PACKED {
        let walk = Walk {
            start,
            draws,
            edges,
            possible: ix,
            crossings: [x, y, z],
        };
        packets.mark(walk, &mut bits, |ray, n| {
            super::boundary_cell(center, lo, ray, n)
        });
        return bits;
    }
    let mut history = [0_u64; 8];
    let mut lengths = [0u16; 1_352];
    let high = |v| u16::MAX >> (24 - reach(v, edges));
    {
        for (m, &v) in lengths.iter_mut().zip(draws) {
            *m = high(v);
        }
    }
    for i in 0..PACKETS {
        let p = groups[i];
        let [a, b, c, d] = p.rays.map(|j| u64::from(lengths[j as usize]));
        let full = a | (b << 16) | (c << 32) | (d << 48);
        let mask = |k: usize| x[i][k] | y[i][k] | z[i][k];
        let mut pending = mask(0)
            & full
            & ix[i]
            & (mask(1) | !history[(i + 7) & 7])
            & (mask(2) | !history[(i + 8 - p.row) & 7]);
        // A previous ray is a witness even if its own visit was
        // redundant. Compare its whole reach before the next packet.
        history[i & 7] = full;
        while pending != 0 {
            let flag = pending.trailing_zeros();
            pending &= pending - 1;
            let ray = p.rays[(flag >> 4) as usize] as usize;
            let n = 8 + (flag & 15);
            let at = start.wrapping_add(delta[ray].wrapping_mul(u64::from(n)));
            let cell = cell_index(center, lo, ray, n, at);
            bits[cell] = 1;
        }
    }
    bits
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
                // Adjacent rays can stop at very different distances. A
                // neighbour that ran out of power is never a witness.
                let varied = std::array::from_fn(|i| {
                    let bits = (i as u32 ^ k as u32).wrapping_mul(0x9e37_79b9);
                    (bits >> 8) as f32 / 16_777_216.0
                });
                for draws in [[0.0; 1_352], [1.0_f32.next_down(); 1_352], varied] {
                    let mut expected = [0u64; 64];
                    for (step, draw) in RAY_STEPS.iter().zip(draws) {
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
                        batch(center, lo, &draws),
                        unpack(expected),
                        "{center:?} draws begin with {:?}",
                        &draws[..3]
                    );
                }
            }
        }
    }

    #[test]
    fn last_sample_follows_rounded_subtraction_at_every_boundary() {
        // Select the first 24-bit draw reaching each extra sample by
        // replaying the rounded walk, independently of the edge table.
        let float = |draw: u32| draw as f32 * (1.0 / 16_777_216.);
        let count = |draw| {
            let mut p = 4.0 * (0.7 + float(draw) * 0.6);
            let mut n = 0;
            while p > 0.0 {
                n += 1;
                p -= DECAY;
            }
            n
        };
        for change in 14..=24 {
            let (mut lo, mut hi) = (0, (1 << 24) - 1);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if count(mid) < change {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            assert_eq!(count(lo - 1), change - 1);
            assert_eq!(count(lo), change);
            for draw in [lo - 1, lo, lo + 1] {
                assert_eq!(reach(float(draw), &EDGES), count(draw));
            }
        }
    }

    #[test]
    fn exact_transitions_and_required_prefix() {
        for i in 0..=40 {
            let lo = f32::from_bits(BASE + (i << SHIFT));
            for draw in [lo.next_down(), lo, lo.next_up()] {
                if draw > 1.0 {
                    continue;
                }
                let power = 4.0 * (0.7 + draw * 0.6);
                let expected = THRESHOLDS.partition_point(|&p| p <= power);
                assert_eq!(reach(draw, &EDGES) as usize, expected);
            }
        }
        for &edge in THRESHOLDS.iter().skip(1) {
            for power in [edge.next_down(), edge, edge.next_up()] {
                let mut p = power;
                let mut n = 0;
                while p > 0.0 {
                    p -= DECAY;
                    n += 1;
                }
                assert_eq!(THRESHOLDS.partition_point(|&p| p <= power), n);
            }
        }
        assert!(reach(0.0, &EDGES) > LAST_CERTAIN);
        assert_eq!(reach(1.0, &EDGES), 24);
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
