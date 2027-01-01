//! A comparison mesh for flat, uniformly lit terrain. Keep every integer
//! sample along the four edges without adding interior vertices.
pub type Point = [u32; 2];

/// Two paths run from (0, 0) to the opposite corner. Each quad joins
/// consecutive intervals, including the two triangles at the ends.
/// For a w by d rectangle this gives 2(w+d)-2 triangles, the minimum
/// with this fixed boundary and no holes.
pub fn quads(w: u32, d: u32) -> impl Iterator<Item = [Point; 4]> {
    assert!(w > 0 && d > 0);
    let a = move |j: u32| [j.saturating_sub(d), j.min(d)];
    let b = move |j: u32| [j.min(w), j.saturating_sub(w)];
    (0..w + d - 1).map(move |i| [b(i + 1), a(i), a(i + 1), b(i + 2)])
}
