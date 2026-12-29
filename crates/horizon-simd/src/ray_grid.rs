//! Packed rays for the exact 15³ air grid. A caller supplies groups of
//! four ray indices and conservative per-axis crossing masks. If a fast
//! backend is unavailable the caller keeps its ordinary cell walk.

/// Reuse validated indices and packet-local steps across queries.
#[derive(Debug)]
pub struct Packets {
    #[cfg(target_arch = "x86_64")]
    fast: crate::x86::ray_grid::Table,
    #[cfg(not(target_arch = "x86_64"))]
    never: std::convert::Infallible,
}

/// Immutable inputs to one membership walk. The lower 17 bits per
/// coordinate are fractional. Each of the four rays in a word has
/// sixteen possible steps, numbered 8 through 23.
pub struct Walk<'a> {
    pub start: u64,
    pub draws: &'a [f32],
    pub edges: &'a [u32; 64],
    pub possible: &'a [u64],
    pub crossings: [&'a [[u64; 3]]; 3],
}

impl Packets {
    /// Build once. Other platforms, disabled ISA overrides and layouts
    /// not matching the packed kernel decline the optimization.
    pub fn try_new(steps: &[u64], groups: impl Iterator<Item = ([u16; 4], usize)>) -> Option<Self> {
        #[cfg(target_arch = "x86_64")]
        {
            if crate::Isa::detect() != crate::Isa::Avx512F {
                return None;
            }
            let tok = crate::Avx512FToken::try_new()?;
            crate::x86::ray_grid::Table::new(tok, steps, groups).map(|fast| Self { fast })
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            let _ = (steps, groups);
            None
        }
    }

    /// Mark reachable cells in `flags` without clearing the caller's
    /// certified interior cells. At a rounding boundary the caller
    /// resolves a ray and step with the exact floating-point walk.
    pub fn mark(
        &self,
        walk: Walk<'_>,
        flags: &mut [u8; 4096],
        boundary: impl Fn(usize, u32) -> usize,
    ) {
        #[cfg(target_arch = "x86_64")]
        self.fast.mark(walk, flags, boundary);
        #[cfg(not(target_arch = "x86_64"))]
        {
            let _ = (walk, flags, boundary);
            match self.never {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn groups() -> impl Iterator<Item = ([u16; 4], usize)> {
        (0..338).map(|i| ([4 * i, 4 * i + 1, 4 * i + 2, 4 * i + 3], 8))
    }

    #[test]
    fn packet_indices_and_row_widths_are_checked() {
        assert!(Packets::try_new(&[0; 1352], groups().take(337)).is_none());
        assert!(
            Packets::try_new(&[0; 1352], groups().map(|(_, w)| ([0, 1, 2, 1352], w))).is_none()
        );
        assert!(Packets::try_new(&[0; 1352], groups().map(|(r, _)| (r, 9))).is_none());
    }

    #[test]
    fn full_masks_and_uncertain_faces_preserve_the_original_rays() {
        let Some(packets) = Packets::try_new(&[0; 1352], groups()) else {
            return;
        };
        let lanes = 1 | (1u64 << 21) | (1u64 << 42);
        let edges = [(24u32 << 24).wrapping_sub(0.03125f32.to_bits()); 64];
        let crossings = [[u64::MAX; 3]; 338];
        let query = |start| Walk {
            start,
            draws: &[0.; 1352],
            edges: &edges,
            possible: &[u64::MAX; 338],
            crossings: [&crossings; 3],
        };
        let mut flags = [0; 4096];
        flags[4095] = 1;
        packets.mark(query((15 << 16) * lanes), &mut flags, |_, _| unreachable!());
        assert_eq!(flags[0x777], 1);
        assert_eq!(flags[4095], 1);
        assert_eq!(flags.iter().filter(|&&b| b != 0).count(), 2);
        let visits = std::cell::Cell::new(0);
        packets.mark(query((7 << 17) * lanes), &mut flags, |r, n| {
            let i = visits.get();
            assert_eq!((r, n), (i / 16, 8 + (i % 16) as u32));
            visits.set(i + 1);
            r
        });
        assert_eq!(visits.get(), 1352 * 16);
        assert!(flags[..1352].iter().all(|&b| b == 1));
    }

    #[test]
    fn sparse_tails_keep_both_witnesses_across_the_split() {
        let Some(packets) = Packets::try_new(&[0; 1352], groups()) else {
            return;
        };
        // Every ray reaches its end. Step 8 of the first ray in group
        // 169 was seen to its left, step 9 one row up. Step 10 is new.
        // A witness does not need to have emitted a tag itself.
        let mut possible = [0; 338];
        possible[168] = 1 << 63;
        possible[169] = 7;
        let mut crossings = [[u64::MAX; 3]; 338];
        crossings[169][1] = !1;
        crossings[169][2] = !2;
        let edges = [(24u32 << 24).wrapping_sub(0.03125f32.to_bits()); 64];
        let walk = Walk {
            start: 0,
            draws: &[0.; 1352],
            edges: &edges,
            possible: &possible,
            crossings: [&crossings; 3],
        };
        let mut flags = [0; 4096];
        let visits = std::cell::Cell::new(0);
        packets.mark(walk, &mut flags, |r, n| {
            let i = visits.get();
            assert_eq!((r, n), [(675, 23), (676, 10)][i]);
            visits.set(i + 1);
            r
        });
        assert_eq!(visits.get(), 2);
        assert_eq!(&flags[675..677], &[1, 1]);
    }
}
