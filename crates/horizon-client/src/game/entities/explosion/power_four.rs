//! Exact bounded walk for ordinary power-four explosions.
use super::{Key, RAY_STEPS, floor_i32_in_range};
use std::sync::LazyLock;

#[path = "air_samples.rs"]
mod air;

// A power-four ray can test at most 24 positions. Its last is at most
// 23 * f64::from(0.3f32) < 6.901 from the centre, so its entire walk
// fits a cube of 15 cells around the centre cell. Fold the three
// coordinates into one u64, with 4 cell bits and 17 fractional bits per
// axis. The integer walk only decides a floor when both bounds agree.
// A step close to a cell face replays the exact floating point adds.
const UNIT: i64 = 1 << 17;
const LANES: u64 = 1 | (1 << 21) | (1 << 42);
const BOUND: i64 = 32;
const MARGIN: u64 = BOUND as u64 * LANES;
const CELL_BIT: u64 = (UNIT as u64) * LANES;

fn packed(p: [f64; 3]) -> u64 {
    let [x, y, z] = p.map(|a| (a * UNIT as f64) as i64);
    (x + (z << 21) + (y << 42)) as u64
}

static DELTAS: LazyLock<Vec<u64>> =
    LazyLock::new(|| RAY_STEPS.iter().copied().map(packed).collect());

#[cold]
fn boundary_cell(center: [f64; 3], lo: [i32; 3], ray: usize, n: u32) -> usize {
    let step = RAY_STEPS[ray];
    let mut at = center;
    for _ in 0..n {
        at = [at[0] + step[0], at[1] + step[1], at[2] + step[2]];
    }
    let [x, y, z] = std::array::from_fn(|k| (floor_i32_in_range(at[k]) - lo[k]) as usize);
    (y << 8) | (z << 4) | x
}

#[inline]
fn cell_index(center: [f64; 3], lo: [i32; 3], ray: usize, n: u32, at: u64) -> usize {
    // The origin and each of <=23 steps lose <1 fixed-point unit on
    // truncation. Below 1e9 a double add contributes at most
    // 2^-24 blocks (1/128 unit). Thus 32 units cover both walks.
    // Components stay in (0.09,14.91), including this margin. There is
    // no carry between lanes, even with a negative step. Crossing one
    // face flips the low cell bit; the interval cannot cross two.
    if ((at + MARGIN) ^ (at - MARGIN)) & CELL_BIT != 0 {
        return boundary_cell(center, lo, ray, n);
    }
    // High cell nibbles begin at 17, 38 and 59. Shift them by
    // 35, 18 and 1 into bits 52..63. All other products end before
    // bit 43 (non-overlapping) or shift entirely out of the word.
    let digits = at & (CELL_BIT * 15);
    (digits.wrapping_mul((1 << 35) | (1 << 18) | 2) >> 52) as usize
}

#[inline]
fn cell_key(lo: [i32; 3], i: usize) -> Key {
    Key([
        lo[0] + (i & 15) as i32,
        lo[1] + (i >> 8) as i32,
        lo[2] + ((i >> 4) & 15) as i32,
    ])
}

/// Same draws, per-step subtractions and insertion order as the general
/// walk. Only used inside the border with no calculator, overrides or
/// resistance callbacks and ordinary (nonnegative) cell resistance.
pub(super) fn walk<const AIR: bool, C>(
    ctx: &mut C,
    center: [f64; 3],
    lo: [i32; 3],
    draw: impl Fn(&mut C) -> f32,
    cost: impl Fn(&mut C, [i32; 3]) -> f32,
) -> Vec<Key> {
    air::collect::<AIR, _>(ctx, center, lo, draw, cost)
}

/// Count the selected cells without allocating keys. Keep the original
/// draws in the caller for observers that need first-visit order.
pub(super) fn air_count(center: [f64; 3], lo: [i32; 3], draws: &[f32]) -> usize {
    let bits = air::batch(center, lo, draws);
    bits.chunks_exact(1024)
        .map(|part| {
            // Each byte sums no more than 128 flags. First combine alternate
            // bytes into 16-bit fields. Their combined sum is bounded by 1024.
            let packed: u64 = part
                .chunks_exact(8)
                .map(|v| u64::from_ne_bytes(v.try_into().unwrap()))
                .sum();
            let mask = 0x00ff_00ff_00ff_00ff;
            let pairs = (packed & mask) + ((packed >> 8) & mask);
            (pairs.wrapping_mul(0x0001_0001_0001_0001) >> 48) as usize
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_cells_match_the_floating_walk_including_faces_and_negative_coordinates() {
        let mut origins = vec![
            [0., 192., 0.],
            [0.5, 200.0625, -0.5],
            [-1.0e-14, 0., -0.0],
            [29999992.99999999, 312., -29999993.],
            [-29999992.9999, -57., 29999992.],
        ];
        for k in [1, 7, 13, 23] {
            let step = RAY_STEPS[k * 37];
            let face: [f64; 3] = std::array::from_fn(|i| [1., 190., -1.][i] - step[i] * k as f64);
            origins.extend([face.map(f64::next_down), face, face.map(f64::next_up)]);
        }
        for center in origins {
            let lo = center.map(|v| v.floor() as i32 - 7);
            let origin = packed(std::array::from_fn(|k| center[k] - f64::from(lo[k])));
            for (ray, step) in RAY_STEPS.iter().enumerate() {
                let mut at = center;
                let mut pos = origin;
                for n in 0..24 {
                    let index = if n == 0 {
                        0x777
                    } else {
                        cell_index(center, lo, ray, n, pos)
                    };
                    assert_eq!(cell_key(lo, index).0, at.map(|v| v.floor() as i32));
                    for axis in 0..3 {
                        at[axis] += step[axis];
                    }
                    pos = pos.wrapping_add(DELTAS[ray]);
                }
            }
        }
    }
}
