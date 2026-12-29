//! Compressed candidate lanes for a fixed-point air walk.
use super::Avx512FToken;
use crate::ray_grid::Walk;
use core::arch::x86_64::*;
use core::mem::MaybeUninit;

const GROUPS: usize = 338;
const RAYS: usize = GROUPS * 4;
const LANES: u64 = 1 | (1 << 21) | (1 << 42);
const MARGIN: u64 = 32 * LANES;
const CELL: u64 = (1 << 17) * LANES;

#[derive(Debug)]
pub(crate) struct Table {
    _token: Avx512FToken,
    order: Vec<i32>,
    steps: Vec<u64>,
    width: Vec<usize>,
}

impl Table {
    pub(crate) fn new(
        tok: Avx512FToken,
        steps: &[u64],
        groups: impl Iterator<Item = ([u16; 4], usize)>,
    ) -> Option<Self> {
        if steps.len() != RAYS
            || !is_x86_feature_detected!("avx512vbmi2")
            || !is_x86_feature_detected!("avx512bw")
            || !is_x86_feature_detected!("avx512dq")
        {
            return None;
        }
        let mut packed = Self {
            _token: tok,
            order: Vec::with_capacity(RAYS + 8),
            steps: Vec::with_capacity(RAYS),
            width: Vec::with_capacity(GROUPS),
        };
        for (rays, w) in groups {
            if !(1..=8).contains(&w) || packed.width.len() == GROUPS {
                return None;
            }
            packed.width.push(w);
            for ray in rays {
                packed.steps.push(*steps.get(usize::from(ray))?);
                packed.order.push(i32::from(ray));
            }
        }
        if packed.width.len() != GROUPS {
            return None;
        }
        packed.order.extend([0; 8]);
        Some(packed)
    }

    pub(crate) fn mark(
        &self,
        walk: Walk<'_>,
        flags: &mut [u8; 4096],
        boundary: impl Fn(usize, u32) -> usize,
    ) {
        // SAFETY: the only constructor checks VBMI2, BW and DQ in
        // addition to the AVX-512F token's AVX2 and AVX-512F checks.
        unsafe { self.walk(walk, flags, boundary) }
    }

    #[target_feature(enable = "avx512f,avx512vbmi2,avx512bw,avx512dq,avx2")]
    fn walk(&self, walk: Walk<'_>, flags: &mut [u8; 4096], boundary: impl Fn(usize, u32) -> usize) {
        let Walk {
            start,
            draws,
            edges,
            possible,
            crossings,
        } = walk;
        assert_eq!(draws.len(), RAYS);
        assert_eq!(possible.len(), GROUPS);
        let [x, y, z] = crossings.map(|s| <&[[u64; 3]; GROUPS]>::try_from(s).unwrap());
        let mut masks = [0_u64; GROUPS + 2];
        let [e0, e1, e2, e3] = [0, 16, 32, 48].map(|i| {
            let part = &edges[i..i + 16];
            assert!(part.len() >= 16);
            // SAFETY: a complete group of 16 u32 in each slice.
            unsafe { _mm512_loadu_si512(part.as_ptr().cast()) }
        });
        // The same draw-to-step table as the scalar path. Four packets
        // fit a vector. Two padded packets at the end are never visited.
        for (packed, lanes) in masks
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.order.as_chunks::<16>().0)
        {
            assert!(lanes.len() >= 16 && draws.len() >= RAYS);
            // SAFETY: the order slice has 16 lanes. Table::new checked
            // every index against RAYS. Padding references the first draw.
            let draw = unsafe {
                let idx = _mm512_loadu_si512(lanes.as_ptr().cast());
                _mm512_i32gather_epi32::<4>(idx, draws.as_ptr().cast())
            };
            let base = _mm512_set1_epi32(0.03125f32.to_bits() as i32);
            let bits = _mm512_max_epu32(draw, base);
            let bin = _mm512_and_si512(
                _mm512_srli_epi32::<20>(_mm512_sub_epi32(bits, base)),
                _mm512_set1_epi32(63),
            );
            let low = _mm512_permutex2var_epi32(e0, bin, e1);
            let high = _mm512_permutex2var_epi32(e2, bin, e3);
            let bias = _mm512_mask_blend_epi32(
                _mm512_test_epi32_mask(bin, _mm512_set1_epi32(32)),
                low,
                high,
            );
            let count = _mm512_srli_epi32::<24>(_mm512_add_epi32(bits, bias));
            let mask = _mm512_srlv_epi32(
                _mm512_set1_epi32(65535),
                _mm512_sub_epi32(_mm512_set1_epi32(24), count),
            );
            assert!(packed.len() >= 4);
            // SAFETY: the destination has four u64, exactly 256 bits.
            unsafe { _mm256_storeu_si256(packed.as_mut_ptr().cast(), _mm512_cvtepi32_epi16(mask)) }
        }
        // The 21,632 possible hits use 42 KiB in one pass. Reuse half
        // that space. Keep the witnesses, next tag and flags live across
        // the split, even when it falls partway through a row.
        const TILE: usize = GROUPS / 2;
        const { assert!(TILE * 2 == GROUPS && GROUPS * 64 <= u16::MAX as usize) }
        let mut selected = [MaybeUninit::<u16>::uninit(); TILE * 64];
        let mut out = flags.map(i32::from);
        let mut history = [0u64; 8];
        let lanes = std::array::from_fn::<i16, 32, _>(|i| i as i16);
        assert!(lanes.len() >= 32);
        // SAFETY: read all 32 initialized lanes as an unaligned vector.
        let mut next = unsafe { _mm512_loadu_si512(lanes.as_ptr().cast()) };
        for group in 0..2 {
            let mut len = 0usize;
            for i in group * TILE..(group + 1) * TILE {
                let full = masks[i];
                let crossing = |k: usize| x[i][k] | y[i][k] | z[i][k];
                let pending = full
                    & possible[i]
                    & crossing(0)
                    & (crossing(1) | !history[(i + 7) & 7])
                    & (crossing(2) | !history[(i + 8 - self.width[i]) & 7]);
                history[i & 7] = full;
                for mask in [pending as u32, (pending >> 32) as u32] {
                    let out = &mut selected[len..len + 32];
                    assert!(out.len() >= 32);
                    let values = _mm512_maskz_compress_epi16(mask, next);
                    // SAFETY: 32 writable slots. The following store can
                    // reuse exactly the unused suffix of this vector.
                    unsafe { _mm512_storeu_si512(out.as_mut_ptr().cast(), values) }
                    next = _mm512_add_epi16(next, _mm512_set1_epi16(32));
                    len += mask.count_ones() as usize;
                }
            }

            let scalar = |tag: u16| {
                let i = usize::from(tag) >> 4;
                let n = 8 + u32::from(tag & 15);
                let p = start.wrapping_add(self.steps[i].wrapping_mul(u64::from(n)));
                if (p.wrapping_add(MARGIN) ^ p.wrapping_sub(MARGIN)) & CELL != 0 {
                    boundary(self.order[i] as usize, n)
                } else {
                    let digits = p & (CELL * 15);
                    (digits.wrapping_mul((1 << 35) | (1 << 18) | 2) >> 52) as usize
                }
            };
            // SAFETY: each unaligned store writes 32 consecutive u16 from the
            // end of the initialized prefix. The prefix grows by popcount,
            // at most 32. The two stores per group cannot pass 64 tags.
            let valid = unsafe { selected[..len].assume_init_ref() };
            let (chunks, tail) = valid.as_chunks::<8>();
            for batch in chunks {
                assert!(batch.len() >= 8);
                // SAFETY: the slice has eight initialized u16 tags.
                let idx = _mm256_cvtepu16_epi32(unsafe { _mm_loadu_si128(batch.as_ptr().cast()) });
                let number = _mm256_srli_epi32::<4>(idx);
                let step = _mm256_add_epi32(
                    _mm256_and_si256(idx, _mm256_set1_epi32(15)),
                    _mm256_set1_epi32(8),
                );
                assert!(self.steps.len() >= RAYS);
                // SAFETY: tags are a compressed subsequence of 0..(GROUPS * 64).
                // Shifting by four bounds each index to 0..RAYS.
                let delta =
                    unsafe { _mm512_i32gather_epi64::<8>(number, self.steps.as_ptr().cast()) };
                let at = _mm512_add_epi64(
                    _mm512_mullo_epi64(delta, _mm512_cvtepu32_epi64(step)),
                    _mm512_set1_epi64(start as i64),
                );
                let margin = _mm512_set1_epi64(MARGIN as i64);
                let ambiguous = _mm512_test_epi64_mask(
                    _mm512_xor_si512(_mm512_add_epi64(at, margin), _mm512_sub_epi64(at, margin)),
                    _mm512_set1_epi64(CELL as i64),
                );
                if ambiguous == 0 {
                    let digits = _mm512_and_si512(at, _mm512_set1_epi64((CELL * 15) as i64));
                    let cell = _mm512_srli_epi64::<52>(_mm512_mullo_epi64(
                        digits,
                        _mm512_set1_epi64((1 << 35) | (1 << 18) | 2),
                    ));
                    assert!(out.len() >= 4096);
                    // SAFETY: a logical shift by 52 leaves at most twelve
                    // bits. Duplicate stores set the same initialized flag.
                    unsafe {
                        _mm512_i64scatter_epi32::<4>(out.as_mut_ptr(), cell, _mm256_set1_epi32(1))
                    }
                } else {
                    for &tag in batch {
                        out[scalar(tag)] = 1;
                    }
                }
            }
            for &tag in tail {
                out[scalar(tag)] = 1;
            }
        }
        *flags = out.map(|v| v as u8);
    }
}
