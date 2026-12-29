//! Reject clear rows of exposure rays before walking individual cells.
use super::{RAY_SLACK, floor_i32_in_range};

pub(super) fn empty_rows(
    center: [f64; 3],
    min: [f64; 3],
    max: [f64; 3],
    step: [f64; 3],
    origin_y: i32,
    occupied: u32,
    mut empty: impl FnMut([i32; 3], [i32; 3]) -> bool,
) -> [bool; 3] {
    // Match the repeated additions in seen_percent_rays, including the
    // exact endpoint at 1.0. Other boxes keep the general sampling loop.
    // An unmarked layer is empty only inside the memo. The entire fan,
    // including the X/Z offset and endpoint slack, must fit that region.
    const { assert!(super::AIR_MEMO_REACH >= 11) }
    if !(0..3).all(|k| {
        let s = step[k];
        s + s <= 1.0
            && s + s + s > 1.0
            && center[k].abs() < 30_000_000.0
            && (min[k] - center[k]).abs() <= 9.0
            && (max[k] - center[k]).abs() <= 9.0
    }) {
        return [false; 3];
    }
    let sample = |k: usize, t: f64| {
        let offset = if k == 1 {
            0.0
        } else {
            (1.0 - (1.0 / step[k]).floor() * step[k]) / 2.0
        };
        min[k] + (max[k] - min[k]) * t + offset
    };
    let (x0, x1) = (sample(0, 0.0), sample(0, step[0] + step[0]));
    let (z0, z1) = (sample(2, 0.0), sample(2, step[2] + step[2]));
    [0.0, step[1], step[1] + step[1]].map(|t| {
        let y = sample(1, t);
        layer_clear(
            center,
            [x0, y, z0],
            [x1, y, z1],
            origin_y,
            occupied,
            &mut empty,
        )
    })
}

/// At a fixed sample height a 3x3 fan of rays shares its vertical
/// interval in every block layer. Only ask the collision cache for
/// columns inside the projected XZ rectangle in that layer. The
/// traversal nudges each end by 1e-7 of the length. The margin here
/// leaves room for both nudges and rounding near world limits.
fn layer_clear(
    center: [f64; 3],
    lo: [f64; 3],
    hi: [f64; 3],
    origin_y: i32,
    occupied: u32,
    mut empty: impl FnMut([i32; 3], [i32; 3]) -> bool,
) -> bool {
    let cy = center[1];
    let y = lo[1];
    let a = floor_i32_in_range(cy.min(y) - RAY_SLACK) - origin_y;
    let b = floor_i32_in_range(cy.max(y) + RAY_SLACK) - origin_y;
    if a < 0 || b >= 31 {
        return false;
    }
    let mut mask = occupied & ((2u32 << b) - (1u32 << a));
    while mask != 0 {
        let layer = mask.trailing_zeros() as i32 + origin_y;
        mask &= mask - 1;
        let floor = f64::from(layer) - RAY_SLACK;
        let top = f64::from(layer + 1) + RAY_SLACK;
        let (first, last) = if y > cy + 0.0001 {
            (
                ((floor - cy) / (y - cy)).max(0.0),
                ((top - cy) / (y - cy)).min(1.0),
            )
        } else if cy > y + 0.0001 {
            (
                ((top - cy) / (y - cy)).max(0.0),
                ((floor - cy) / (y - cy)).min(1.0),
            )
        } else {
            (0.0, 1.0)
        };
        if first > last {
            return false;
        }
        let bounds = |k: usize| {
            let left = lo[k] - center[k];
            let right = hi[k] - center[k];
            let min = center[k] + left * if left < 0.0 { last } else { first };
            let max = center[k] + right * if right > 0.0 { last } else { first };
            (
                floor_i32_in_range(min - RAY_SLACK),
                floor_i32_in_range(max + RAY_SLACK),
            )
        };
        let (x0, x1) = bounds(0);
        let (z0, z1) = bounds(2);
        if !empty([x0, layer, z0], [x1, layer, z1]) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::geometry::{Vec3, traverse_blocks};

    #[test]
    fn projected_boxes_include_each_real_cell_in_a_marked_layer() {
        let size = f64::from(0.98_f32);
        for origin in [-29_999_960.0, -15.0, 0.0, 184.0, 29_999_960.0] {
            for offset in [-7.1, -0.000_001, 0.0, 0.000_001, 2.5, 7.9] {
                let center = [origin + 5.2, origin + offset, origin - 2.7];
                let min = [origin - size / 2.0, origin, origin - size / 2.0];
                let max = [origin + size / 2.0, origin + size, origin + size / 2.0];
                let step = std::array::from_fn(|k| 1.0 / ((max[k] - min[k]) * 2.0 + 1.0));
                let bottom = floor_i32_in_range(center[1]) - 12;
                let mut boxes = Vec::new();
                let open = empty_rows(center, min, max, step, bottom, (1 << 25) - 1, |a, b| {
                    boxes.push((a, b));
                    true
                });
                assert_eq!(open, [true; 3]);
                let probes = |k: usize| {
                    let s = step[k];
                    let d = if k == 1 {
                        0.0
                    } else {
                        (1.0 - (1.0 / s).floor() * s) / 2.0
                    };
                    [0.0, s, s + s].map(|w| min[k] + (max[k] - min[k]) * w + d)
                };
                for x in probes(0) {
                    for (row, y) in probes(1).into_iter().enumerate() {
                        for z in probes(2) {
                            let end = Vec3::new(center[0], center[1], center[2]);
                            traverse_blocks(Vec3::new(x,y,z),end,4096,|cell|{
                                let p=[cell.x,cell.y,cell.z];
                                assert!(boxes.iter().any(|(a,b)| (0..3).all(|k| (a[k]..=b[k]).contains(&p[k]))));
                                // A cell on this ray alone must force this particular
                                // sample height back to the ordinary walk.
                                let mask = 1u32 << (cell.y - bottom);
                                let clear = empty_rows(center,min,max,step,bottom,mask,|a,b|
                                    !(0..3).all(|k| (a[k]..=b[k]).contains(&p[k])));
                                assert!(!clear[row]);
                                None::<()>
                            }).unwrap();
                        }
                    }
                }
            }
        }
    }
}
