//! WebAssembly SIMD128 Backend (Little-Endian).

use super::{
    apply_u4_plane_hits, unpack_u4_to_u16_scalar, unpack_u4_to_u32_scalar, unpack_u8_to_u16_scalar,
    unpack_u8_to_u32_scalar,
};
use core::arch::wasm32::*;

pub(super) fn unpack_u4_to_u16_wasm128(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = u8x16_splat(0x0F);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 32]` (64
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let raw = v128_load(w_chunk.as_ptr().cast());
            let lo = v128_and(raw, mask0f);
            let hi = u8x16_shr(raw, 4);
            let b0 =
                u8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(lo, hi);
            let b1 = u8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
                lo, hi,
            );

            let dst = o_chunk.as_mut_ptr();
            v128_store(dst.cast(), u16x8_extend_low_u8x16(b0));
            v128_store(dst.add(8).cast(), u16x8_extend_high_u8x16(b0));
            v128_store(dst.add(16).cast(), u16x8_extend_low_u8x16(b1));
            v128_store(dst.add(24).cast(), u16x8_extend_high_u8x16(b1));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u16_scalar(&words[n * 2..], out_tail);
    }
}

pub(super) fn unpack_u8_to_u16_wasm128(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<16>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 16]` (32
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let raw = v128_load(w_chunk.as_ptr().cast());
            let dst = o_chunk.as_mut_ptr();
            v128_store(dst.cast(), u16x8_extend_low_u8x16(raw));
            v128_store(dst.add(8).cast(), u16x8_extend_high_u8x16(raw));
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u16_scalar(&words[n * 2..], out_tail);
    }
}

pub(super) fn unpack_u4_to_u32_wasm128(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = u8x16_splat(0x0F);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let raw = v128_load(w_chunk.as_ptr().cast());
            let lo = v128_and(raw, mask0f);
            let hi = u8x16_shr(raw, 4);
            let b0 =
                u8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(lo, hi);
            let b1 = u8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
                lo, hi,
            );

            let w0 = u16x8_extend_low_u8x16(b0);
            let w1 = u16x8_extend_high_u8x16(b0);
            let w2 = u16x8_extend_low_u8x16(b1);
            let w3 = u16x8_extend_high_u8x16(b1);

            let dst = o_chunk.as_mut_ptr();
            v128_store(dst.cast(), u32x4_extend_low_u16x8(w0));
            v128_store(dst.add(4).cast(), u32x4_extend_high_u16x8(w0));
            v128_store(dst.add(8).cast(), u32x4_extend_low_u16x8(w1));
            v128_store(dst.add(12).cast(), u32x4_extend_high_u16x8(w1));
            v128_store(dst.add(16).cast(), u32x4_extend_low_u16x8(w2));
            v128_store(dst.add(20).cast(), u32x4_extend_high_u16x8(w2));
            v128_store(dst.add(24).cast(), u32x4_extend_low_u16x8(w3));
            v128_store(dst.add(28).cast(), u32x4_extend_high_u16x8(w3));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u32_scalar(&words[n * 2..], out_tail);
    }
}

pub(super) fn unpack_u8_to_u32_wasm128(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<16>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 16]` (64
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let raw = v128_load(w_chunk.as_ptr().cast());
            let w0 = u16x8_extend_low_u8x16(raw);
            let w1 = u16x8_extend_high_u8x16(raw);
            let dst = o_chunk.as_mut_ptr();
            v128_store(dst.cast(), u32x4_extend_low_u16x8(w0));
            v128_store(dst.add(4).cast(), u32x4_extend_high_u16x8(w0));
            v128_store(dst.add(8).cast(), u32x4_extend_low_u16x8(w1));
            v128_store(dst.add(12).cast(), u32x4_extend_high_u16x8(w1));
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u32_scalar(&words[n * 2..], out_tail);
    }
}

#[inline(always)]
fn scan_u4_plane_hits_wasm128_inline(
    words: &[u64; 16],
    lut128: v128,
    mask0f: v128,
    zero: v128,
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    let mut out_bits = [0u64; 4];

    for (group_idx, out_word) in out_bits.iter_mut().enumerate() {
        let w_base = group_idx * 4;
        let col_base = group_idx * 64;
        // SAFETY: `group_idx < 4`, so `words[w_base..w_base + 4]` (32 bytes) and
        // `rem`/`hits_out[col_base..col_base + 64]` (64 bytes) are in bounds; `v128_load` and
        // `v128_store` are unaligned.
        unsafe {
            let raw0 = v128_load(words.as_ptr().add(w_base).cast());
            let lo0 = v128_and(raw0, mask0f);
            let hi0 = u8x16_shr(raw0, 4);
            let n0 =
                u8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(lo0, hi0);
            let n1 = u8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
                lo0, hi0,
            );

            let h0 = v128_and(
                u8x16_swizzle(lut128, n0),
                v128_load(rem.as_ptr().add(col_base).cast()),
            );
            let h1 = v128_and(
                u8x16_swizzle(lut128, n1),
                v128_load(rem.as_ptr().add(col_base + 16).cast()),
            );
            v128_store(hits_out.as_mut_ptr().add(col_base).cast(), h0);
            v128_store(hits_out.as_mut_ptr().add(col_base + 16).cast(), h1);
            let m0 = !(u8x16_bitmask(u8x16_eq(h0, zero)) as u16);
            let m1 = !(u8x16_bitmask(u8x16_eq(h1, zero)) as u16);

            let raw1 = v128_load(words.as_ptr().add(w_base + 2).cast());
            let lo1 = v128_and(raw1, mask0f);
            let hi1 = u8x16_shr(raw1, 4);
            let n2 =
                u8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(lo1, hi1);
            let n3 = u8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
                lo1, hi1,
            );

            let h2 = v128_and(
                u8x16_swizzle(lut128, n2),
                v128_load(rem.as_ptr().add(col_base + 32).cast()),
            );
            let h3 = v128_and(
                u8x16_swizzle(lut128, n3),
                v128_load(rem.as_ptr().add(col_base + 48).cast()),
            );
            v128_store(hits_out.as_mut_ptr().add(col_base + 32).cast(), h2);
            v128_store(hits_out.as_mut_ptr().add(col_base + 48).cast(), h3);
            let m2 = !(u8x16_bitmask(u8x16_eq(h2, zero)) as u16);
            let m3 = !(u8x16_bitmask(u8x16_eq(h3, zero)) as u16);

            *out_word = u64::from(m0)
                | (u64::from(m1) << 16)
                | (u64::from(m2) << 32)
                | (u64::from(m3) << 48);
        }
    }

    out_bits
}

pub(super) fn scan_u4_plane_hits_wasm128(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    // SAFETY: `lut` has 16 readable bytes and `v128_load` is unaligned.
    let lut128 = unsafe { v128_load(lut.as_ptr().cast()) };
    let mask0f = u8x16_splat(0x0F);
    let zero = u8x16_splat(0);
    scan_u4_plane_hits_wasm128_inline(words, lut128, mask0f, zero, rem, hits_out)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn scan_u4_section_heights_wasm128(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    // SAFETY: `lut` has 16 readable bytes and `v128_load` is unaligned.
    let lut128 = unsafe { v128_load(lut.as_ptr().cast()) };
    let mask0f = u8x16_splat(0x0F);
    let zero = u8x16_splat(0);
    let mut plane_hits = [0u8; 256];
    let planes = words.as_chunks::<16>().0;
    for y in (0..16usize).rev() {
        let hit_bits = scan_u4_plane_hits_wasm128_inline(
            &planes[y],
            lut128,
            mask0f,
            zero,
            rem,
            &mut plane_hits,
        );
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
