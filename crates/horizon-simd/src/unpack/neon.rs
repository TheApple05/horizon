//! ARM64 NEON Backend (Little-Endian, 2× Unrolled for Cortex-A53/A55).

use super::{
    apply_u4_plane_hits, copy_lut16, trigger_u4_mapped_oob_panic, unpack_u4_mapped_u32_scalar,
    unpack_u4_to_u16_scalar, unpack_u4_to_u32_scalar, unpack_u8_to_u16_scalar,
    unpack_u8_to_u32_scalar,
};
use core::arch::aarch64::*;

#[target_feature(enable = "neon")]
pub(super) unsafe fn unpack_u4_to_u16_neon(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<64>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    let mask0f = vdupq_n_u8(0x0F);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u16; 64]` (128
        // writable bytes); 2× unrolled streams hide load-use latency on in-order Cortex-A53/A55.
        unsafe {
            let src = w_chunk.as_ptr().cast::<u8>();
            let raw0 = vld1q_u8(src);
            let raw1 = vld1q_u8(src.add(16));
            let lo0 = vandq_u8(raw0, mask0f);
            let hi0 = vshrq_n_u8::<4>(raw0);
            let lo1 = vandq_u8(raw1, mask0f);
            let hi1 = vshrq_n_u8::<4>(raw1);
            let b0 = vzip1q_u8(lo0, hi0);
            let b1 = vzip2q_u8(lo0, hi0);
            let b2 = vzip1q_u8(lo1, hi1);
            let b3 = vzip2q_u8(lo1, hi1);

            let dst = o_chunk.as_mut_ptr();
            vst1q_u16(dst, vmovl_u8(vget_low_u8(b0)));
            vst1q_u16(dst.add(8), vmovl_high_u8(b0));
            vst1q_u16(dst.add(16), vmovl_u8(vget_low_u8(b1)));
            vst1q_u16(dst.add(24), vmovl_high_u8(b1));
            vst1q_u16(dst.add(32), vmovl_u8(vget_low_u8(b2)));
            vst1q_u16(dst.add(40), vmovl_high_u8(b2));
            vst1q_u16(dst.add(48), vmovl_u8(vget_low_u8(b3)));
            vst1q_u16(dst.add(56), vmovl_high_u8(b3));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u16_scalar(&words[n * 4..], out_tail);
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn unpack_u8_to_u16_neon(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u16; 32]` (64
        // writable bytes); 2× unrolled streams hide load-use latency on in-order Cortex-A53/A55.
        unsafe {
            let src = w_chunk.as_ptr().cast::<u8>();
            let raw0 = vld1q_u8(src);
            let raw1 = vld1q_u8(src.add(16));
            let dst = o_chunk.as_mut_ptr();
            vst1q_u16(dst, vmovl_u8(vget_low_u8(raw0)));
            vst1q_u16(dst.add(8), vmovl_high_u8(raw0));
            vst1q_u16(dst.add(16), vmovl_u8(vget_low_u8(raw1)));
            vst1q_u16(dst.add(24), vmovl_high_u8(raw1));
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u16_scalar(&words[n * 4..], out_tail);
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn unpack_u4_to_u32_neon(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<64>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    let mask0f = vdupq_n_u8(0x0F);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u32; 64]` (256
        // writable bytes); 2× unrolled streams hide load-use latency on in-order Cortex-A53/A55.
        unsafe {
            let src = w_chunk.as_ptr().cast::<u8>();
            let raw0 = vld1q_u8(src);
            let raw1 = vld1q_u8(src.add(16));
            let lo0 = vandq_u8(raw0, mask0f);
            let hi0 = vshrq_n_u8::<4>(raw0);
            let lo1 = vandq_u8(raw1, mask0f);
            let hi1 = vshrq_n_u8::<4>(raw1);
            let b0 = vzip1q_u8(lo0, hi0);
            let b1 = vzip2q_u8(lo0, hi0);
            let b2 = vzip1q_u8(lo1, hi1);
            let b3 = vzip2q_u8(lo1, hi1);

            let dst = o_chunk.as_mut_ptr();
            let w0 = vmovl_u8(vget_low_u8(b0));
            let w1 = vmovl_high_u8(b0);
            vst1q_u32(dst, vmovl_u16(vget_low_u16(w0)));
            vst1q_u32(dst.add(4), vmovl_high_u16(w0));
            vst1q_u32(dst.add(8), vmovl_u16(vget_low_u16(w1)));
            vst1q_u32(dst.add(12), vmovl_high_u16(w1));

            let w2 = vmovl_u8(vget_low_u8(b1));
            let w3 = vmovl_high_u8(b1);
            vst1q_u32(dst.add(16), vmovl_u16(vget_low_u16(w2)));
            vst1q_u32(dst.add(20), vmovl_high_u16(w2));
            vst1q_u32(dst.add(24), vmovl_u16(vget_low_u16(w3)));
            vst1q_u32(dst.add(28), vmovl_high_u16(w3));

            let w4 = vmovl_u8(vget_low_u8(b2));
            let w5 = vmovl_high_u8(b2);
            vst1q_u32(dst.add(32), vmovl_u16(vget_low_u16(w4)));
            vst1q_u32(dst.add(36), vmovl_high_u16(w4));
            vst1q_u32(dst.add(40), vmovl_u16(vget_low_u16(w5)));
            vst1q_u32(dst.add(44), vmovl_high_u16(w5));

            let w6 = vmovl_u8(vget_low_u8(b3));
            let w7 = vmovl_high_u8(b3);
            vst1q_u32(dst.add(48), vmovl_u16(vget_low_u16(w6)));
            vst1q_u32(dst.add(52), vmovl_high_u16(w6));
            vst1q_u32(dst.add(56), vmovl_u16(vget_low_u16(w7)));
            vst1q_u32(dst.add(60), vmovl_high_u16(w7));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u32_scalar(&words[n * 4..], out_tail);
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn unpack_u8_to_u32_neon(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); 2× unrolled streams hide load-use latency on in-order Cortex-A53/A55.
        unsafe {
            let src = w_chunk.as_ptr().cast::<u8>();
            let raw0 = vld1q_u8(src);
            let raw1 = vld1q_u8(src.add(16));
            let w0 = vmovl_u8(vget_low_u8(raw0));
            let w1 = vmovl_high_u8(raw0);
            let w2 = vmovl_u8(vget_low_u8(raw1));
            let w3 = vmovl_high_u8(raw1);

            let dst = o_chunk.as_mut_ptr();
            vst1q_u32(dst, vmovl_u16(vget_low_u16(w0)));
            vst1q_u32(dst.add(4), vmovl_high_u16(w0));
            vst1q_u32(dst.add(8), vmovl_u16(vget_low_u16(w1)));
            vst1q_u32(dst.add(12), vmovl_high_u16(w1));
            vst1q_u32(dst.add(16), vmovl_u16(vget_low_u16(w2)));
            vst1q_u32(dst.add(20), vmovl_high_u16(w2));
            vst1q_u32(dst.add(24), vmovl_u16(vget_low_u16(w3)));
            vst1q_u32(dst.add(28), vmovl_high_u16(w3));
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u32_scalar(&words[n * 4..], out_tail);
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn unpack_u4_mapped_u32_neon<const CHECKED: bool>(
    words: &[u64],
    map: &[u32],
    out: &mut [u32],
) {
    let lut = copy_lut16(map);
    let lut_bytes = lut.as_ptr().cast::<u8>();
    // SAFETY: `lut` has 16 `u32`s (64 readable bytes), so offsets 0, 16, 32, 48 are in bounds.
    let table = unsafe {
        uint8x16x4_t(
            vld1q_u8(lut_bytes),
            vld1q_u8(lut_bytes.add(16)),
            vld1q_u8(lut_bytes.add(32)),
            vld1q_u8(lut_bytes.add(48)),
        )
    };

    const DUP0: [u8; 16] = [0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3];
    const DUP1: [u8; 16] = [4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7];
    const DUP2: [u8; 16] = [8, 8, 8, 8, 9, 9, 9, 9, 10, 10, 10, 10, 11, 11, 11, 11];
    const DUP3: [u8; 16] = [
        12, 12, 12, 12, 13, 13, 13, 13, 14, 14, 14, 14, 15, 15, 15, 15,
    ];
    const RAMP: [u8; 16] = [0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3];

    // SAFETY: Each constant array is 16 bytes and `neon` is enabled.
    let (dup0, dup1, dup2, dup3, ramp) = unsafe {
        (
            vld1q_u8(DUP0.as_ptr()),
            vld1q_u8(DUP1.as_ptr()),
            vld1q_u8(DUP2.as_ptr()),
            vld1q_u8(DUP3.as_ptr()),
            vld1q_u8(RAMP.as_ptr()),
        )
    };

    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = vdupq_n_u8(0x0F);
    let mut max_nib = vdupq_n_u8(0);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let raw = vld1q_u8(w_chunk.as_ptr().cast());
            let lo = vandq_u8(raw, mask0f);
            let hi = vshrq_n_u8::<4>(raw);
            if CHECKED {
                max_nib = vmaxq_u8(max_nib, vmaxq_u8(lo, hi));
            }
            let b0_x4 = vshlq_n_u8::<2>(vzip1q_u8(lo, hi));
            let b1_x4 = vshlq_n_u8::<2>(vzip2q_u8(lo, hi));

            let dst = o_chunk.as_mut_ptr();
            vst1q_u32(
                dst,
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b0_x4, dup0), ramp))),
            );
            vst1q_u32(
                dst.add(4),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b0_x4, dup1), ramp))),
            );
            vst1q_u32(
                dst.add(8),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b0_x4, dup2), ramp))),
            );
            vst1q_u32(
                dst.add(12),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b0_x4, dup3), ramp))),
            );
            vst1q_u32(
                dst.add(16),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b1_x4, dup0), ramp))),
            );
            vst1q_u32(
                dst.add(20),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b1_x4, dup1), ramp))),
            );
            vst1q_u32(
                dst.add(24),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b1_x4, dup2), ramp))),
            );
            vst1q_u32(
                dst.add(28),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b1_x4, dup3), ramp))),
            );
        }
    }

    if CHECKED && usize::from(vmaxvq_u8(max_nib)) >= map.len() {
        trigger_u4_mapped_oob_panic(words, map, out);
    }

    if !out_tail.is_empty() {
        unpack_u4_mapped_u32_scalar(&words[n * 2..], map, out_tail);
    }
}

#[inline(always)]
unsafe fn scan_u4_plane_hits_neon_inline(
    words: &[u64; 16],
    lut128: uint8x16_t,
    weights: uint8x16_t,
    mask0f: uint8x16_t,
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    let mut out_bits = [0u64; 4];

    for (group_idx, out_word) in out_bits.iter_mut().enumerate() {
        let w_base = group_idx * 4;
        let col_base = group_idx * 64;
        // SAFETY: `group_idx < 4`, so `words[w_base..w_base + 4]` (32 bytes) and
        // `rem`/`hits_out[col_base..col_base + 64]` (64 bytes) are in bounds; all loads/stores are
        // unaligned and `neon` is enabled.
        unsafe {
            let raw0 = vld1q_u8(words.as_ptr().add(w_base).cast());
            let lo0 = vandq_u8(raw0, mask0f);
            let hi0 = vshrq_n_u8::<4>(raw0);
            let n0 = vzip1q_u8(lo0, hi0);
            let n1 = vzip2q_u8(lo0, hi0);

            let h0 = vandq_u8(vqtbl1q_u8(lut128, n0), vld1q_u8(rem.as_ptr().add(col_base)));
            let h1 = vandq_u8(
                vqtbl1q_u8(lut128, n1),
                vld1q_u8(rem.as_ptr().add(col_base + 16)),
            );
            vst1q_u8(hits_out.as_mut_ptr().add(col_base), h0);
            vst1q_u8(hits_out.as_mut_ptr().add(col_base + 16), h1);

            let raw1 = vld1q_u8(words.as_ptr().add(w_base + 2).cast());
            let lo1 = vandq_u8(raw1, mask0f);
            let hi1 = vshrq_n_u8::<4>(raw1);
            let n2 = vzip1q_u8(lo1, hi1);
            let n3 = vzip2q_u8(lo1, hi1);

            let h2 = vandq_u8(
                vqtbl1q_u8(lut128, n2),
                vld1q_u8(rem.as_ptr().add(col_base + 32)),
            );
            let h3 = vandq_u8(
                vqtbl1q_u8(lut128, n3),
                vld1q_u8(rem.as_ptr().add(col_base + 48)),
            );
            vst1q_u8(hits_out.as_mut_ptr().add(col_base + 32), h2);
            vst1q_u8(hits_out.as_mut_ptr().add(col_base + 48), h3);

            // Pack 64 non-zero byte masks into one little-endian u64 via pairwise additions.
            let w0 = vandq_u8(vmvnq_u8(vceqzq_u8(h0)), weights);
            let w1 = vandq_u8(vmvnq_u8(vceqzq_u8(h1)), weights);
            let w2 = vandq_u8(vmvnq_u8(vceqzq_u8(h2)), weights);
            let w3 = vandq_u8(vmvnq_u8(vceqzq_u8(h3)), weights);
            let p01 = vpaddq_u8(w0, w1);
            let p23 = vpaddq_u8(w2, w3);
            let q = vpaddq_u8(p01, p23);
            let packed = vpaddq_u8(q, q);
            *out_word = vgetq_lane_u64::<0>(vreinterpretq_u64_u8(packed));
        }
    }

    out_bits
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn scan_u4_plane_hits_neon(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    const BIT_WEIGHTS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
    // SAFETY: `lut` and `BIT_WEIGHTS` each have 16 readable bytes and `neon` is enabled.
    let (lut128, weights) = unsafe { (vld1q_u8(lut.as_ptr()), vld1q_u8(BIT_WEIGHTS.as_ptr())) };
    let mask0f = vdupq_n_u8(0x0F);
    // SAFETY: `neon` is enabled by this function's `#[target_feature]`.
    unsafe { scan_u4_plane_hits_neon_inline(words, lut128, weights, mask0f, rem, hits_out) }
}

#[target_feature(enable = "neon")]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn scan_u4_section_heights_neon(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    const BIT_WEIGHTS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
    // SAFETY: `lut` and `BIT_WEIGHTS` each have 16 readable bytes and `neon` is enabled.
    let (lut128, weights) = unsafe { (vld1q_u8(lut.as_ptr()), vld1q_u8(BIT_WEIGHTS.as_ptr())) };
    let mask0f = vdupq_n_u8(0x0F);
    let mut plane_hits = [0u8; 256];
    let planes = words.as_chunks::<16>().0;
    for y in (0..16usize).rev() {
        // SAFETY: `neon` is enabled by this function's `#[target_feature]`.
        let hit_bits = unsafe {
            scan_u4_plane_hits_neon_inline(
                &planes[y],
                lut128,
                weights,
                mask0f,
                rem,
                &mut plane_hits,
            )
        };
        if apply_u4_plane_hits(
            hit_bits,
            &plane_hits,
            base_rel_height + y as u16,
            map_count,
            rem,
            heights,
            remaining_per_map,
        ) {
            break;
        }
    }
}
