//! ARM64 NEON Backend (Little-Endian, 2× Unrolled for Cortex-A53/A55).

use super::{
    count_u4_mask_scalar_tail, pack_u16_to_u4_scalar, pack_u16_to_u8_scalar, pack_u32_to_u4_scalar,
    pack_u32_to_u8_scalar, remap_u4_words_in_place_scalar, remap_u4_words_scalar,
    split_remap_tables,
};
use core::arch::aarch64::*;

#[target_feature(enable = "neon")]
pub(super) unsafe fn pack_u32_to_u4_neon(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 64]` (256 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            // 2× unrolled streams hide load-use latency on in-order Cortex-A53/A55 pipelines.
            // `vmovn` truncates natively and `vsliq_n_u8::<4>` overwrites bits 4..7 of `ev` with
            // bits 0..3 of `od`, so zero explicit masks are needed.
            let a0 = vmovn_high_u32(vmovn_u32(vld1q_u32(p)), vld1q_u32(p.add(4)));
            let a1 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(8))), vld1q_u32(p.add(12)));
            let a2 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(16))), vld1q_u32(p.add(20)));
            let a3 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(24))), vld1q_u32(p.add(28)));

            let b0 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(32))), vld1q_u32(p.add(36)));
            let b1 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(40))), vld1q_u32(p.add(44)));
            let b2 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(48))), vld1q_u32(p.add(52)));
            let b3 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(56))), vld1q_u32(p.add(60)));

            let ba0 = vmovn_high_u16(vmovn_u16(a0), a1);
            let ba1 = vmovn_high_u16(vmovn_u16(a2), a3);
            let bb0 = vmovn_high_u16(vmovn_u16(b0), b1);
            let bb1 = vmovn_high_u16(vmovn_u16(b2), b3);

            let out0 = vsliq_n_u8::<4>(vuzp1q_u8(ba0, ba1), vuzp2q_u8(ba0, ba1));
            let out1 = vsliq_n_u8::<4>(vuzp1q_u8(bb0, bb1), vuzp2q_u8(bb0, bb1));

            let dst = w_chunk.as_mut_ptr().cast::<u8>();
            vst1q_u8(dst, out0);
            vst1q_u8(dst.add(16), out1);
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn pack_u32_to_u8_neon(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 32]` (128 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let a0 = vmovn_high_u32(vmovn_u32(vld1q_u32(p)), vld1q_u32(p.add(4)));
            let a1 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(8))), vld1q_u32(p.add(12)));
            let b0 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(16))), vld1q_u32(p.add(20)));
            let b1 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(24))), vld1q_u32(p.add(28)));

            let dst = w_chunk.as_mut_ptr().cast::<u8>();
            vst1q_u8(dst, vmovn_high_u16(vmovn_u16(a0), a1));
            vst1q_u8(dst.add(16), vmovn_high_u16(vmovn_u16(b0), b1));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u8_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn pack_u16_to_u4_neon(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 64]` (128 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let ba0 = vmovn_high_u16(vmovn_u16(vld1q_u16(p)), vld1q_u16(p.add(8)));
            let ba1 = vmovn_high_u16(vmovn_u16(vld1q_u16(p.add(16))), vld1q_u16(p.add(24)));
            let bb0 = vmovn_high_u16(vmovn_u16(vld1q_u16(p.add(32))), vld1q_u16(p.add(40)));
            let bb1 = vmovn_high_u16(vmovn_u16(vld1q_u16(p.add(48))), vld1q_u16(p.add(56)));

            let out0 = vsliq_n_u8::<4>(vuzp1q_u8(ba0, ba1), vuzp2q_u8(ba0, ba1));
            let out1 = vsliq_n_u8::<4>(vuzp1q_u8(bb0, bb1), vuzp2q_u8(bb0, bb1));

            let dst = w_chunk.as_mut_ptr().cast::<u8>();
            vst1q_u8(dst, out0);
            vst1q_u8(dst.add(16), out1);
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u4_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn pack_u16_to_u8_neon(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 32]` (64 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let b0 = vmovn_high_u16(vmovn_u16(vld1q_u16(p)), vld1q_u16(p.add(8)));
            let b1 = vmovn_high_u16(vmovn_u16(vld1q_u16(p.add(16))), vld1q_u16(p.add(24)));

            let dst = w_chunk.as_mut_ptr().cast::<u8>();
            vst1q_u8(dst, b0);
            vst1q_u8(dst.add(16), b1);
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u8_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn remap_u4_words_neon(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` and `neon` is enabled.
    let (lut_lo, lut_hi) = unsafe { (vld1q_u8(lo_tbl.as_ptr()), vld1q_u8(hi_tbl.as_ptr())) };
    let mask0f = vdupq_n_u8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks::<4>();
    let n = w_chunks.len();
    assert!(out.len() >= n * 4);
    let o_chunks = out[..n * 4].as_chunks_mut::<4>().0;

    for (w_chunk, o_chunk) in w_chunks.iter().zip(o_chunks.iter_mut()) {
        // SAFETY: `w_chunk` and `o_chunk` are `[u64; 4]` (32 bytes); unaligned loads/stores with
        // `neon` enabled.
        unsafe {
            let src = w_chunk.as_ptr().cast::<u8>();
            let dst = o_chunk.as_mut_ptr().cast::<u8>();
            let raw0 = vld1q_u8(src);
            let raw1 = vld1q_u8(src.add(16));
            let lo0 = vandq_u8(raw0, mask0f);
            let hi0 = vshrq_n_u8::<4>(raw0);
            let lo1 = vandq_u8(raw1, mask0f);
            let hi1 = vshrq_n_u8::<4>(raw1);
            let r0 = vorrq_u8(vqtbl1q_u8(lut_lo, lo0), vqtbl1q_u8(lut_hi, hi0));
            let r1 = vorrq_u8(vqtbl1q_u8(lut_lo, lo1), vqtbl1q_u8(lut_hi, hi1));
            vst1q_u8(dst, r0);
            vst1q_u8(dst.add(16), r1);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_scalar(w_tail, remap, &mut out[n * 4..]);
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn remap_u4_words_in_place_neon(words: &mut [u64], remap: &[u8; 16]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` and `neon` is enabled.
    let (lut_lo, lut_hi) = unsafe { (vld1q_u8(lo_tbl.as_ptr()), vld1q_u8(hi_tbl.as_ptr())) };
    let mask0f = vdupq_n_u8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks_mut::<4>();
    for w_chunk in w_chunks {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 bytes); unaligned loads/stores with `neon` enabled.
        unsafe {
            let ptr = w_chunk.as_mut_ptr().cast::<u8>();
            let raw0 = vld1q_u8(ptr);
            let raw1 = vld1q_u8(ptr.add(16));
            let lo0 = vandq_u8(raw0, mask0f);
            let hi0 = vshrq_n_u8::<4>(raw0);
            let lo1 = vandq_u8(raw1, mask0f);
            let hi1 = vshrq_n_u8::<4>(raw1);
            let r0 = vorrq_u8(vqtbl1q_u8(lut_lo, lo0), vqtbl1q_u8(lut_hi, hi0));
            let r1 = vorrq_u8(vqtbl1q_u8(lut_lo, lo1), vqtbl1q_u8(lut_hi, hi1));
            vst1q_u8(ptr, r0);
            vst1q_u8(ptr.add(16), r1);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_in_place_scalar(w_tail, remap);
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn count_u4_mask_neon(words: &[u64], lut: &[u8; 16]) -> u32 {
    // SAFETY: `lut` is `[u8; 16]` (16 readable bytes) and `neon` is enabled.
    let v_lut = unsafe { vld1q_u8(lut.as_ptr()) };
    let mask0f = vdupq_n_u8(0x0F);
    let zero = vdupq_n_u8(0);

    let (w_chunks, w_tail) = words.as_chunks::<4>();
    let mut total = 0u64;

    for block in w_chunks.chunks(120) {
        let mut acc0 = zero;
        let mut acc1 = zero;
        for w_chunk in block {
            // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `neon` is enabled.
            unsafe {
                let src = w_chunk.as_ptr().cast::<u8>();
                let raw0 = vld1q_u8(src);
                let raw1 = vld1q_u8(src.add(16));
                let lo0 = vandq_u8(raw0, mask0f);
                let hi0 = vshrq_n_u8::<4>(raw0);
                let lo1 = vandq_u8(raw1, mask0f);
                let hi1 = vshrq_n_u8::<4>(raw1);
                acc0 = vaddq_u8(
                    acc0,
                    vaddq_u8(vqtbl1q_u8(v_lut, lo0), vqtbl1q_u8(v_lut, hi0)),
                );
                acc1 = vaddq_u8(
                    acc1,
                    vaddq_u8(vqtbl1q_u8(v_lut, lo1), vqtbl1q_u8(v_lut, hi1)),
                );
            }
        }
        total += u64::from(vaddlvq_u8(acc0)) + u64::from(vaddlvq_u8(acc1));
    }

    total as u32 + count_u4_mask_scalar_tail(w_tail, lut)
}
