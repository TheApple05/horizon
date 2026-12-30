//! WebAssembly SIMD128 Backend (Little-Endian).

use super::{
    count_u4_mask_scalar_tail, pack_u16_to_u4_scalar, pack_u16_to_u8_scalar, pack_u32_to_u4_scalar,
    pack_u32_to_u8_scalar, remap_u4_words_in_place_scalar, remap_u4_words_scalar,
    split_remap_tables,
};
use core::arch::wasm32::*;

pub(super) fn pack_u32_to_u4_wasm128(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = u32x4_splat(0x0F);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 32]` (128 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = v128_and(v128_load(p.cast()), mask0f);
            let m1 = v128_and(v128_load(p.add(4).cast()), mask0f);
            let m2 = v128_and(v128_load(p.add(8).cast()), mask0f);
            let m3 = v128_and(v128_load(p.add(12).cast()), mask0f);
            let m4 = v128_and(v128_load(p.add(16).cast()), mask0f);
            let m5 = v128_and(v128_load(p.add(20).cast()), mask0f);
            let m6 = v128_and(v128_load(p.add(24).cast()), mask0f);
            let m7 = v128_and(v128_load(p.add(28).cast()), mask0f);

            let b0 = u8x16_narrow_i16x8(u16x8_narrow_i32x4(m0, m1), u16x8_narrow_i32x4(m2, m3));
            let b1 = u8x16_narrow_i16x8(u16x8_narrow_i32x4(m4, m5), u16x8_narrow_i32x4(m6, m7));
            let ev =
                u8x16_shuffle::<0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30>(b0, b1);
            let od =
                u8x16_shuffle::<1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31>(b0, b1);
            v128_store(w_chunk.as_mut_ptr().cast(), v128_or(ev, u8x16_shl(od, 4)));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

pub(super) fn pack_u32_to_u8_wasm128(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<16>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let maskff = u32x4_splat(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 16]` (64 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = v128_and(v128_load(p.cast()), maskff);
            let m1 = v128_and(v128_load(p.add(4).cast()), maskff);
            let m2 = v128_and(v128_load(p.add(8).cast()), maskff);
            let m3 = v128_and(v128_load(p.add(12).cast()), maskff);
            let b = u8x16_narrow_i16x8(u16x8_narrow_i32x4(m0, m1), u16x8_narrow_i32x4(m2, m3));
            v128_store(w_chunk.as_mut_ptr().cast(), b);
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u8_scalar(src_tail, &mut words[n * 2..]);
    }
}

pub(super) fn pack_u16_to_u4_wasm128(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = u16x8_splat(0x0F);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 32]` (64 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = v128_and(v128_load(p.cast()), mask0f);
            let m1 = v128_and(v128_load(p.add(8).cast()), mask0f);
            let m2 = v128_and(v128_load(p.add(16).cast()), mask0f);
            let m3 = v128_and(v128_load(p.add(24).cast()), mask0f);
            let b0 = u8x16_narrow_i16x8(m0, m1);
            let b1 = u8x16_narrow_i16x8(m2, m3);
            let ev =
                u8x16_shuffle::<0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30>(b0, b1);
            let od =
                u8x16_shuffle::<1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31>(b0, b1);
            v128_store(w_chunk.as_mut_ptr().cast(), v128_or(ev, u8x16_shl(od, 4)));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

pub(super) fn pack_u16_to_u8_wasm128(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<16>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let maskff = u16x8_splat(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 16]` (32 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = v128_and(v128_load(p.cast()), maskff);
            let m1 = v128_and(v128_load(p.add(8).cast()), maskff);
            v128_store(w_chunk.as_mut_ptr().cast(), u8x16_narrow_i16x8(m0, m1));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u8_scalar(src_tail, &mut words[n * 2..]);
    }
}

pub(super) fn remap_u4_words_wasm128(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]`; `v128_load` is unaligned.
    let (lut_lo, lut_hi) = unsafe {
        (
            v128_load(lo_tbl.as_ptr().cast()),
            v128_load(hi_tbl.as_ptr().cast()),
        )
    };
    let mask0f = u8x16_splat(0x0F);

    let (w_chunks, w_tail) = words.as_chunks::<2>();
    let n = w_chunks.len();
    assert!(out.len() >= n * 2);
    let o_chunks = out[..n * 2].as_chunks_mut::<2>().0;

    for (w_chunk, o_chunk) in w_chunks.iter().zip(o_chunks.iter_mut()) {
        // SAFETY: `w_chunk` and `o_chunk` are `[u64; 2]` (16 bytes); unaligned load/store.
        unsafe {
            let raw = v128_load(w_chunk.as_ptr().cast());
            let lo = v128_and(raw, mask0f);
            let hi = u8x16_shr(raw, 4);
            let res = v128_or(u8x16_swizzle(lut_lo, lo), u8x16_swizzle(lut_hi, hi));
            v128_store(o_chunk.as_mut_ptr().cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_scalar(w_tail, remap, &mut out[n * 2..]);
    }
}

pub(super) fn remap_u4_words_in_place_wasm128(words: &mut [u64], remap: &[u8; 16]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]`; `v128_load` is unaligned.
    let (lut_lo, lut_hi) = unsafe {
        (
            v128_load(lo_tbl.as_ptr().cast()),
            v128_load(hi_tbl.as_ptr().cast()),
        )
    };
    let mask0f = u8x16_splat(0x0F);

    let (w_chunks, w_tail) = words.as_chunks_mut::<2>();
    for w_chunk in w_chunks {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 bytes); unaligned load/store.
        unsafe {
            let ptr = w_chunk.as_mut_ptr();
            let raw = v128_load(ptr.cast());
            let lo = v128_and(raw, mask0f);
            let hi = u8x16_shr(raw, 4);
            let res = v128_or(u8x16_swizzle(lut_lo, lo), u8x16_swizzle(lut_hi, hi));
            v128_store(ptr.cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_in_place_scalar(w_tail, remap);
    }
}

pub(super) fn count_u4_mask_wasm128(words: &[u64], lut: &[u8; 16]) -> u32 {
    // SAFETY: `lut` is `[u8; 16]`; `v128_load` is unaligned.
    let v_lut = unsafe { v128_load(lut.as_ptr().cast()) };
    let mask0f = u8x16_splat(0x0F);
    let zero = u8x16_splat(0);

    let (w_chunks, w_tail) = words.as_chunks::<2>();
    let mut total_v = u32x4_splat(0);

    for block in w_chunks.chunks(120) {
        let mut acc = zero;
        for w_chunk in block {
            // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes); unaligned load.
            unsafe {
                let raw = v128_load(w_chunk.as_ptr().cast());
                let lo = v128_and(raw, mask0f);
                let hi = u8x16_shr(raw, 4);
                acc = u8x16_add(
                    acc,
                    u8x16_add(u8x16_swizzle(v_lut, lo), u8x16_swizzle(v_lut, hi)),
                );
            }
        }
        let s16 = u16x8_extadd_pairwise_u8x16(acc);
        let s32 = u32x4_extadd_pairwise_u16x8(s16);
        total_v = u32x4_add(total_v, s32);
    }

    let sum = u32x4_extract_lane::<0>(total_v)
        + u32x4_extract_lane::<1>(total_v)
        + u32x4_extract_lane::<2>(total_v)
        + u32x4_extract_lane::<3>(total_v);
    sum + count_u4_mask_scalar_tail(w_tail, lut)
}
