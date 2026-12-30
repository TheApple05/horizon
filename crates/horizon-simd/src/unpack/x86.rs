//! x86 / x86_64 Backends (Little-Endian).

use super::{
    apply_u4_plane_hits, copy_lut16, trigger_u4_mapped_oob_panic, unpack_u4_mapped_u32_scalar,
    unpack_u4_to_u16_scalar, unpack_u4_to_u32_scalar, unpack_u8_to_u16_scalar,
    unpack_u8_to_u32_scalar,
};
#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

#[target_feature(enable = "sse2")]
pub(super) unsafe fn unpack_u4_to_u16_sse2(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = _mm_set1_epi8(0x0F);
    let zero = _mm_setzero_si128();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 32]` (64
        // writable bytes); all loads/stores are unaligned and target feature `sse2` is enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            let b0 = _mm_unpacklo_epi8(lo, hi);
            let b1 = _mm_unpackhi_epi8(lo, hi);

            let dst = o_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi8(b0, zero));
            _mm_storeu_si128(dst.add(8).cast(), _mm_unpackhi_epi8(b0, zero));
            _mm_storeu_si128(dst.add(16).cast(), _mm_unpacklo_epi8(b1, zero));
            _mm_storeu_si128(dst.add(24).cast(), _mm_unpackhi_epi8(b1, zero));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u16_scalar(&words[n * 2..], out_tail);
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn unpack_u4_to_u16_avx2(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<64>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    let mask0f = _mm256_set1_epi8(0x0F);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u16; 64]` (128
        // writable bytes); all loads/stores are unaligned and target feature `avx2` is enabled.
        unsafe {
            let raw = _mm256_loadu_si256(w_chunk.as_ptr().cast());
            let lo = _mm256_and_si256(raw, mask0f);
            let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
            // In-lane unpack: p0 has word 0 in low 128 and word 2 in high 128;
            // p1 has word 1 in low 128 and word 3 in high 128.
            let p0 = _mm256_unpacklo_epi8(lo, hi);
            let p1 = _mm256_unpackhi_epi8(lo, hi);

            let b0 = _mm256_castsi256_si128(p0);
            let b1 = _mm256_castsi256_si128(p1);
            let b2 = _mm256_extracti128_si256::<1>(p0);
            let b3 = _mm256_extracti128_si256::<1>(p1);

            let dst = o_chunk.as_mut_ptr();
            _mm256_storeu_si256(dst.cast(), _mm256_cvtepu8_epi16(b0));
            _mm256_storeu_si256(dst.add(16).cast(), _mm256_cvtepu8_epi16(b1));
            _mm256_storeu_si256(dst.add(32).cast(), _mm256_cvtepu8_epi16(b2));
            _mm256_storeu_si256(dst.add(48).cast(), _mm256_cvtepu8_epi16(b3));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u16_scalar(&words[n * 4..], out_tail);
    }
}

#[target_feature(enable = "sse2")]
pub(super) unsafe fn unpack_u8_to_u16_sse2(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<16>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let zero = _mm_setzero_si128();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 16]` (32
        // writable bytes); all loads/stores are unaligned and target feature `sse2` is enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let dst = o_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi8(raw, zero));
            _mm_storeu_si128(dst.add(8).cast(), _mm_unpackhi_epi8(raw, zero));
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u16_scalar(&words[n * 2..], out_tail);
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn unpack_u8_to_u16_avx2(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u16; 32]` (64
        // writable bytes); all loads/stores are unaligned and target feature `avx2` is enabled.
        unsafe {
            let src = w_chunk.as_ptr().cast::<u8>();
            let dst = o_chunk.as_mut_ptr();
            let v0 = _mm256_cvtepu8_epi16(_mm_loadu_si128(src.cast()));
            let v1 = _mm256_cvtepu8_epi16(_mm_loadu_si128(src.add(16).cast()));
            _mm256_storeu_si256(dst.cast(), v0);
            _mm256_storeu_si256(dst.add(16).cast(), v1);
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u16_scalar(&words[n * 4..], out_tail);
    }
}

#[target_feature(enable = "sse4.1")]
pub(super) unsafe fn unpack_u4_mapped_u32_sse41<const CHECKED: bool>(
    words: &[u64],
    map: &[u32],
    out: &mut [u32],
) {
    let lut = copy_lut16(map);
    let mut b0_tbl = [0u8; 16];
    let mut b1_tbl = [0u8; 16];
    let mut b2_tbl = [0u8; 16];
    let mut b3_tbl = [0u8; 16];
    for i in 0..16 {
        let bytes = lut[i].to_le_bytes();
        b0_tbl[i] = bytes[0];
        b1_tbl[i] = bytes[1];
        b2_tbl[i] = bytes[2];
        b3_tbl[i] = bytes[3];
    }

    // SAFETY: Each `b*_tbl` is `[u8; 16]` (16 readable bytes) and `sse4.1` is enabled.
    let (plane0, plane1, plane2, plane3) = unsafe {
        (
            _mm_loadu_si128(b0_tbl.as_ptr().cast()),
            _mm_loadu_si128(b1_tbl.as_ptr().cast()),
            _mm_loadu_si128(b2_tbl.as_ptr().cast()),
            _mm_loadu_si128(b3_tbl.as_ptr().cast()),
        )
    };

    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = _mm_set1_epi8(0x0F);
    let mut max_nib = _mm_setzero_si128();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); all loads/stores are unaligned and `sse4.1` (including `ssse3`) is
        // enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            if CHECKED {
                max_nib = _mm_max_epu8(max_nib, _mm_max_epu8(lo, hi));
            }
            let b0 = _mm_unpacklo_epi8(lo, hi);
            let b1 = _mm_unpackhi_epi8(lo, hi);

            let dst = o_chunk.as_mut_ptr();
            // Word 0 (16 entries -> 64 bytes)
            {
                let p0 = _mm_shuffle_epi8(plane0, b0);
                let p1 = _mm_shuffle_epi8(plane1, b0);
                let p2 = _mm_shuffle_epi8(plane2, b0);
                let p3 = _mm_shuffle_epi8(plane3, b0);
                let lo01 = _mm_unpacklo_epi8(p0, p1);
                let hi01 = _mm_unpackhi_epi8(p0, p1);
                let lo23 = _mm_unpacklo_epi8(p2, p3);
                let hi23 = _mm_unpackhi_epi8(p2, p3);
                _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi16(lo01, lo23));
                _mm_storeu_si128(dst.add(4).cast(), _mm_unpackhi_epi16(lo01, lo23));
                _mm_storeu_si128(dst.add(8).cast(), _mm_unpacklo_epi16(hi01, hi23));
                _mm_storeu_si128(dst.add(12).cast(), _mm_unpackhi_epi16(hi01, hi23));
            }
            // Word 1 (16 entries -> 64 bytes)
            {
                let p0 = _mm_shuffle_epi8(plane0, b1);
                let p1 = _mm_shuffle_epi8(plane1, b1);
                let p2 = _mm_shuffle_epi8(plane2, b1);
                let p3 = _mm_shuffle_epi8(plane3, b1);
                let lo01 = _mm_unpacklo_epi8(p0, p1);
                let hi01 = _mm_unpackhi_epi8(p0, p1);
                let lo23 = _mm_unpacklo_epi8(p2, p3);
                let hi23 = _mm_unpackhi_epi8(p2, p3);
                _mm_storeu_si128(dst.add(16).cast(), _mm_unpacklo_epi16(lo01, lo23));
                _mm_storeu_si128(dst.add(20).cast(), _mm_unpackhi_epi16(lo01, lo23));
                _mm_storeu_si128(dst.add(24).cast(), _mm_unpacklo_epi16(hi01, hi23));
                _mm_storeu_si128(dst.add(28).cast(), _mm_unpackhi_epi16(hi01, hi23));
            }
        }
    }

    if CHECKED {
        let limit = _mm_set1_epi8((map.len() - 1) as i8);
        if _mm_movemask_epi8(_mm_cmpgt_epi8(max_nib, limit)) != 0 {
            trigger_u4_mapped_oob_panic(words, map, out);
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_mapped_u32_scalar(&words[n * 2..], map, out_tail);
    }
}

/// AVX2 256-bit 4-pass `vpshufb` byte-plane LUT over 64 entries (4 `u64` words) per iteration.
///
/// Pure integer domain with zero cross-lane `vpermd`/`vpmovzxbd` port contention: processes two
/// independent 16-entry words per 256-bit `vpshufb` + `vpunpck*bw`/`vpunpck*wd` pass across all
/// palette sizes `1..=16`.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn unpack_u4_mapped_u32_avx2<const CHECKED: bool>(
    words: &[u64],
    map: &[u32],
    out: &mut [u32],
) {
    let lut = copy_lut16(map);
    let mut b0_tbl = [0u8; 16];
    let mut b1_tbl = [0u8; 16];
    let mut b2_tbl = [0u8; 16];
    let mut b3_tbl = [0u8; 16];
    for i in 0..16 {
        let bytes = lut[i].to_le_bytes();
        b0_tbl[i] = bytes[0];
        b1_tbl[i] = bytes[1];
        b2_tbl[i] = bytes[2];
        b3_tbl[i] = bytes[3];
    }

    // SAFETY: Each `b*_tbl` is `[u8; 16]` (16 readable bytes) and `avx2` is enabled.
    let (plane0, plane1, plane2, plane3) = unsafe {
        (
            _mm256_broadcastsi128_si256(_mm_loadu_si128(b0_tbl.as_ptr().cast())),
            _mm256_broadcastsi128_si256(_mm_loadu_si128(b1_tbl.as_ptr().cast())),
            _mm256_broadcastsi128_si256(_mm_loadu_si128(b2_tbl.as_ptr().cast())),
            _mm256_broadcastsi128_si256(_mm_loadu_si128(b3_tbl.as_ptr().cast())),
        )
    };

    let (out_chunks, out_tail) = out.as_chunks_mut::<64>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    let mask0f = _mm256_set1_epi8(0x0F);
    let mut max_nib = _mm256_setzero_si256();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u32; 64]` (256
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let raw = _mm256_loadu_si256(w_chunk.as_ptr().cast());
            let lo = _mm256_and_si256(raw, mask0f);
            let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
            if CHECKED {
                max_nib = _mm256_max_epu8(max_nib, _mm256_max_epu8(lo, hi));
            }

            // In-lane unpack: `idx_02` holds word 0 in low 128-bit lane and word 2 in high lane;
            // `idx_13` holds word 1 in low lane and word 3 in high lane.
            let idx_02 = _mm256_unpacklo_epi8(lo, hi);
            let idx_13 = _mm256_unpackhi_epi8(lo, hi);

            let dst = o_chunk.as_mut_ptr();

            // Words 0 and 2 (dst[0..16] and dst[32..48])
            {
                let p0 = _mm256_shuffle_epi8(plane0, idx_02);
                let p1 = _mm256_shuffle_epi8(plane1, idx_02);
                let p2 = _mm256_shuffle_epi8(plane2, idx_02);
                let p3 = _mm256_shuffle_epi8(plane3, idx_02);
                let lo01 = _mm256_unpacklo_epi8(p0, p1);
                let hi01 = _mm256_unpackhi_epi8(p0, p1);
                let lo23 = _mm256_unpacklo_epi8(p2, p3);
                let hi23 = _mm256_unpackhi_epi8(p2, p3);
                let r0 = _mm256_unpacklo_epi16(lo01, lo23);
                let r1 = _mm256_unpackhi_epi16(lo01, lo23);
                let r2 = _mm256_unpacklo_epi16(hi01, hi23);
                let r3 = _mm256_unpackhi_epi16(hi01, hi23);

                _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(r0));
                _mm_storeu_si128(dst.add(4).cast(), _mm256_castsi256_si128(r1));
                _mm_storeu_si128(dst.add(8).cast(), _mm256_castsi256_si128(r2));
                _mm_storeu_si128(dst.add(12).cast(), _mm256_castsi256_si128(r3));
                _mm_storeu_si128(dst.add(32).cast(), _mm256_extracti128_si256::<1>(r0));
                _mm_storeu_si128(dst.add(36).cast(), _mm256_extracti128_si256::<1>(r1));
                _mm_storeu_si128(dst.add(40).cast(), _mm256_extracti128_si256::<1>(r2));
                _mm_storeu_si128(dst.add(44).cast(), _mm256_extracti128_si256::<1>(r3));
            }

            // Words 1 and 3 (dst[16..32] and dst[48..64])
            {
                let p0 = _mm256_shuffle_epi8(plane0, idx_13);
                let p1 = _mm256_shuffle_epi8(plane1, idx_13);
                let p2 = _mm256_shuffle_epi8(plane2, idx_13);
                let p3 = _mm256_shuffle_epi8(plane3, idx_13);
                let lo01 = _mm256_unpacklo_epi8(p0, p1);
                let hi01 = _mm256_unpackhi_epi8(p0, p1);
                let lo23 = _mm256_unpacklo_epi8(p2, p3);
                let hi23 = _mm256_unpackhi_epi8(p2, p3);
                let r0 = _mm256_unpacklo_epi16(lo01, lo23);
                let r1 = _mm256_unpackhi_epi16(lo01, lo23);
                let r2 = _mm256_unpacklo_epi16(hi01, hi23);
                let r3 = _mm256_unpackhi_epi16(hi01, hi23);

                _mm_storeu_si128(dst.add(16).cast(), _mm256_castsi256_si128(r0));
                _mm_storeu_si128(dst.add(20).cast(), _mm256_castsi256_si128(r1));
                _mm_storeu_si128(dst.add(24).cast(), _mm256_castsi256_si128(r2));
                _mm_storeu_si128(dst.add(28).cast(), _mm256_castsi256_si128(r3));
                _mm_storeu_si128(dst.add(48).cast(), _mm256_extracti128_si256::<1>(r0));
                _mm_storeu_si128(dst.add(52).cast(), _mm256_extracti128_si256::<1>(r1));
                _mm_storeu_si128(dst.add(56).cast(), _mm256_extracti128_si256::<1>(r2));
                _mm_storeu_si128(dst.add(60).cast(), _mm256_extracti128_si256::<1>(r3));
            }
        }
    }

    if CHECKED {
        let limit = _mm256_set1_epi8((map.len() - 1) as i8);
        if _mm256_movemask_epi8(_mm256_cmpgt_epi8(max_nib, limit)) != 0 {
            trigger_u4_mapped_oob_panic(words, map, out);
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_mapped_u32_scalar(&words[n * 4..], map, out_tail);
    }
}

/// AVX-512F single-register `vpermd` (`_mm512_permutexvar_epi32`) over 16 `u32` entries.
#[target_feature(enable = "avx512f,avx2")]
pub(super) unsafe fn unpack_u4_mapped_u32_avx512f<const CHECKED: bool>(
    words: &[u64],
    map: &[u32],
    out: &mut [u32],
) {
    let lut = copy_lut16(map);
    // SAFETY: `lut` has 16 `u32`s (64 readable bytes) and `avx512f` is enabled.
    let table = unsafe { _mm512_loadu_si512(lut.as_ptr().cast()) };

    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = _mm_set1_epi8(0x0F);
    let mut max_nib = _mm_setzero_si128();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); all loads/stores are unaligned and `avx512f,avx2` are enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            if CHECKED {
                max_nib = _mm_max_epu8(max_nib, _mm_max_epu8(lo, hi));
            }
            let b0 = _mm_unpacklo_epi8(lo, hi);
            let b1 = _mm_unpackhi_epi8(lo, hi);

            let idx0 = _mm512_cvtepu8_epi32(b0);
            let idx1 = _mm512_cvtepu8_epi32(b1);

            let dst = o_chunk.as_mut_ptr();
            _mm512_storeu_si512(dst.cast(), _mm512_permutexvar_epi32(idx0, table));
            _mm512_storeu_si512(dst.add(16).cast(), _mm512_permutexvar_epi32(idx1, table));
        }
    }

    if CHECKED {
        let limit = _mm_set1_epi8((map.len() - 1) as i8);
        if _mm_movemask_epi8(_mm_cmpgt_epi8(max_nib, limit)) != 0 {
            trigger_u4_mapped_oob_panic(words, map, out);
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_mapped_u32_scalar(&words[n * 2..], map, out_tail);
    }
}

#[target_feature(enable = "sse2")]
pub(super) unsafe fn unpack_u4_to_u32_sse2(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = _mm_set1_epi8(0x0F);
    let zero = _mm_setzero_si128();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); all loads/stores are unaligned and `sse2` is enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            let b0 = _mm_unpacklo_epi8(lo, hi);
            let b1 = _mm_unpackhi_epi8(lo, hi);

            let w0 = _mm_unpacklo_epi8(b0, zero);
            let w1 = _mm_unpackhi_epi8(b0, zero);
            let w2 = _mm_unpacklo_epi8(b1, zero);
            let w3 = _mm_unpackhi_epi8(b1, zero);

            let dst = o_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi16(w0, zero));
            _mm_storeu_si128(dst.add(4).cast(), _mm_unpackhi_epi16(w0, zero));
            _mm_storeu_si128(dst.add(8).cast(), _mm_unpacklo_epi16(w1, zero));
            _mm_storeu_si128(dst.add(12).cast(), _mm_unpackhi_epi16(w1, zero));
            _mm_storeu_si128(dst.add(16).cast(), _mm_unpacklo_epi16(w2, zero));
            _mm_storeu_si128(dst.add(20).cast(), _mm_unpackhi_epi16(w2, zero));
            _mm_storeu_si128(dst.add(24).cast(), _mm_unpacklo_epi16(w3, zero));
            _mm_storeu_si128(dst.add(28).cast(), _mm_unpackhi_epi16(w3, zero));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u32_scalar(&words[n * 2..], out_tail);
    }
}

#[target_feature(enable = "sse4.1")]
pub(super) unsafe fn unpack_u4_to_u32_sse41(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = _mm_set1_epi8(0x0F);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); all loads/stores are unaligned and `sse4.1` is enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            let b0 = _mm_unpacklo_epi8(lo, hi);
            let b1 = _mm_unpackhi_epi8(lo, hi);

            let dst = o_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_cvtepu8_epi32(b0));
            _mm_storeu_si128(
                dst.add(4).cast(),
                _mm_cvtepu8_epi32(_mm_srli_si128::<4>(b0)),
            );
            _mm_storeu_si128(
                dst.add(8).cast(),
                _mm_cvtepu8_epi32(_mm_srli_si128::<8>(b0)),
            );
            _mm_storeu_si128(
                dst.add(12).cast(),
                _mm_cvtepu8_epi32(_mm_srli_si128::<12>(b0)),
            );
            _mm_storeu_si128(dst.add(16).cast(), _mm_cvtepu8_epi32(b1));
            _mm_storeu_si128(
                dst.add(20).cast(),
                _mm_cvtepu8_epi32(_mm_srli_si128::<4>(b1)),
            );
            _mm_storeu_si128(
                dst.add(24).cast(),
                _mm_cvtepu8_epi32(_mm_srli_si128::<8>(b1)),
            );
            _mm_storeu_si128(
                dst.add(28).cast(),
                _mm_cvtepu8_epi32(_mm_srli_si128::<12>(b1)),
            );
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u32_scalar(&words[n * 2..], out_tail);
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn unpack_u4_to_u32_avx2(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<64>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    let mask0f = _mm256_set1_epi8(0x0F);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u32; 64]` (256
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let raw = _mm256_loadu_si256(w_chunk.as_ptr().cast());
            let lo = _mm256_and_si256(raw, mask0f);
            let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
            let p0 = _mm256_unpacklo_epi8(lo, hi);
            let p1 = _mm256_unpackhi_epi8(lo, hi);

            let b0 = _mm256_castsi256_si128(p0);
            let b1 = _mm256_castsi256_si128(p1);
            let b2 = _mm256_extracti128_si256::<1>(p0);
            let b3 = _mm256_extracti128_si256::<1>(p1);

            let dst = o_chunk.as_mut_ptr();
            _mm256_storeu_si256(dst.cast(), _mm256_cvtepu8_epi32(b0));
            _mm256_storeu_si256(
                dst.add(8).cast(),
                _mm256_cvtepu8_epi32(_mm_srli_si128::<8>(b0)),
            );
            _mm256_storeu_si256(dst.add(16).cast(), _mm256_cvtepu8_epi32(b1));
            _mm256_storeu_si256(
                dst.add(24).cast(),
                _mm256_cvtepu8_epi32(_mm_srli_si128::<8>(b1)),
            );
            _mm256_storeu_si256(dst.add(32).cast(), _mm256_cvtepu8_epi32(b2));
            _mm256_storeu_si256(
                dst.add(40).cast(),
                _mm256_cvtepu8_epi32(_mm_srli_si128::<8>(b2)),
            );
            _mm256_storeu_si256(dst.add(48).cast(), _mm256_cvtepu8_epi32(b3));
            _mm256_storeu_si256(
                dst.add(56).cast(),
                _mm256_cvtepu8_epi32(_mm_srli_si128::<8>(b3)),
            );
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u32_scalar(&words[n * 4..], out_tail);
    }
}

#[target_feature(enable = "avx512f,avx2")]
pub(super) unsafe fn unpack_u4_to_u32_avx512f(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = _mm_set1_epi8(0x0F);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); all loads/stores are unaligned and `avx512f,avx2` are enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            let b0 = _mm_unpacklo_epi8(lo, hi);
            let b1 = _mm_unpackhi_epi8(lo, hi);

            let dst = o_chunk.as_mut_ptr();
            _mm512_storeu_si512(dst.cast(), _mm512_cvtepu8_epi32(b0));
            _mm512_storeu_si512(dst.add(16).cast(), _mm512_cvtepu8_epi32(b1));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u32_scalar(&words[n * 2..], out_tail);
    }
}

#[target_feature(enable = "sse2")]
pub(super) unsafe fn unpack_u8_to_u32_sse2(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<16>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let zero = _mm_setzero_si128();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 16]` (64
        // writable bytes); all loads/stores are unaligned and `sse2` is enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let w0 = _mm_unpacklo_epi8(raw, zero);
            let w1 = _mm_unpackhi_epi8(raw, zero);
            let dst = o_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi16(w0, zero));
            _mm_storeu_si128(dst.add(4).cast(), _mm_unpackhi_epi16(w0, zero));
            _mm_storeu_si128(dst.add(8).cast(), _mm_unpacklo_epi16(w1, zero));
            _mm_storeu_si128(dst.add(12).cast(), _mm_unpackhi_epi16(w1, zero));
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u32_scalar(&words[n * 2..], out_tail);
    }
}

#[target_feature(enable = "sse4.1")]
pub(super) unsafe fn unpack_u8_to_u32_sse41(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<16>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 16]` (64
        // writable bytes); all loads/stores are unaligned and `sse4.1` is enabled.
        unsafe {
            let src = w_chunk.as_ptr().cast::<i32>();
            let dst = o_chunk.as_mut_ptr();
            _mm_storeu_si128(
                dst.cast(),
                _mm_cvtepu8_epi32(_mm_cvtsi32_si128(src.read_unaligned())),
            );
            _mm_storeu_si128(
                dst.add(4).cast(),
                _mm_cvtepu8_epi32(_mm_cvtsi32_si128(src.add(1).read_unaligned())),
            );
            _mm_storeu_si128(
                dst.add(8).cast(),
                _mm_cvtepu8_epi32(_mm_cvtsi32_si128(src.add(2).read_unaligned())),
            );
            _mm_storeu_si128(
                dst.add(12).cast(),
                _mm_cvtepu8_epi32(_mm_cvtsi32_si128(src.add(3).read_unaligned())),
            );
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u32_scalar(&words[n * 2..], out_tail);
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn unpack_u8_to_u32_avx2(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let src = w_chunk.as_ptr().cast::<u8>();
            let dst = o_chunk.as_mut_ptr();
            _mm256_storeu_si256(
                dst.cast(),
                _mm256_cvtepu8_epi32(_mm_loadl_epi64(src.cast())),
            );
            _mm256_storeu_si256(
                dst.add(8).cast(),
                _mm256_cvtepu8_epi32(_mm_loadl_epi64(src.add(8).cast())),
            );
            _mm256_storeu_si256(
                dst.add(16).cast(),
                _mm256_cvtepu8_epi32(_mm_loadl_epi64(src.add(16).cast())),
            );
            _mm256_storeu_si256(
                dst.add(24).cast(),
                _mm256_cvtepu8_epi32(_mm_loadl_epi64(src.add(24).cast())),
            );
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u32_scalar(&words[n * 4..], out_tail);
    }
}

#[target_feature(enable = "avx512f,avx2")]
pub(super) unsafe fn unpack_u8_to_u32_avx512f(words: &[u64], out: &mut [u32]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); all loads/stores are unaligned and `avx512f,avx2` are enabled.
        unsafe {
            let src = w_chunk.as_ptr().cast::<u8>();
            let dst = o_chunk.as_mut_ptr();
            _mm512_storeu_si512(
                dst.cast(),
                _mm512_cvtepu8_epi32(_mm_loadu_si128(src.cast())),
            );
            _mm512_storeu_si512(
                dst.add(16).cast(),
                _mm512_cvtepu8_epi32(_mm_loadu_si128(src.add(16).cast())),
            );
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u32_scalar(&words[n * 4..], out_tail);
    }
}

#[inline(always)]
unsafe fn scan_u4_plane_hits_sse41_inline(
    words: &[u64; 16],
    lut128: __m128i,
    mask0f: __m128i,
    zero: __m128i,
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    let mut out_bits = [0u64; 4];

    for (group_idx, out_word) in out_bits.iter_mut().enumerate() {
        let w_base = group_idx * 4;
        let col_base = group_idx * 64;
        // SAFETY: `group_idx < 4`, so `words[w_base..w_base + 4]` (32 bytes) and
        // `rem`/`hits_out[col_base..col_base + 64]` (64 bytes) are in bounds; all loads/stores are
        // unaligned and caller has `sse4.1` (implying SSSE3 `pshufb`) enabled.
        unsafe {
            let raw0 = _mm_loadu_si128(words.as_ptr().add(w_base).cast());
            let lo0 = _mm_and_si128(raw0, mask0f);
            let hi0 = _mm_and_si128(_mm_srli_epi16::<4>(raw0), mask0f);
            let n0 = _mm_unpacklo_epi8(lo0, hi0);
            let n1 = _mm_unpackhi_epi8(lo0, hi0);

            let h0 = _mm_and_si128(
                _mm_shuffle_epi8(lut128, n0),
                _mm_loadu_si128(rem.as_ptr().add(col_base).cast()),
            );
            let h1 = _mm_and_si128(
                _mm_shuffle_epi8(lut128, n1),
                _mm_loadu_si128(rem.as_ptr().add(col_base + 16).cast()),
            );
            _mm_storeu_si128(hits_out.as_mut_ptr().add(col_base).cast(), h0);
            _mm_storeu_si128(hits_out.as_mut_ptr().add(col_base + 16).cast(), h1);
            let m0 = !(_mm_movemask_epi8(_mm_cmpeq_epi8(h0, zero)) as u16);
            let m1 = !(_mm_movemask_epi8(_mm_cmpeq_epi8(h1, zero)) as u16);

            let raw1 = _mm_loadu_si128(words.as_ptr().add(w_base + 2).cast());
            let lo1 = _mm_and_si128(raw1, mask0f);
            let hi1 = _mm_and_si128(_mm_srli_epi16::<4>(raw1), mask0f);
            let n2 = _mm_unpacklo_epi8(lo1, hi1);
            let n3 = _mm_unpackhi_epi8(lo1, hi1);

            let h2 = _mm_and_si128(
                _mm_shuffle_epi8(lut128, n2),
                _mm_loadu_si128(rem.as_ptr().add(col_base + 32).cast()),
            );
            let h3 = _mm_and_si128(
                _mm_shuffle_epi8(lut128, n3),
                _mm_loadu_si128(rem.as_ptr().add(col_base + 48).cast()),
            );
            _mm_storeu_si128(hits_out.as_mut_ptr().add(col_base + 32).cast(), h2);
            _mm_storeu_si128(hits_out.as_mut_ptr().add(col_base + 48).cast(), h3);
            let m2 = !(_mm_movemask_epi8(_mm_cmpeq_epi8(h2, zero)) as u16);
            let m3 = !(_mm_movemask_epi8(_mm_cmpeq_epi8(h3, zero)) as u16);

            *out_word = u64::from(m0)
                | (u64::from(m1) << 16)
                | (u64::from(m2) << 32)
                | (u64::from(m3) << 48);
        }
    }

    out_bits
}

#[target_feature(enable = "sse4.1")]
pub(super) unsafe fn scan_u4_plane_hits_sse41(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    // SAFETY: `lut` has 16 bytes; `_mm_loadu_si128` is unaligned and `sse4.1` is enabled.
    let lut128 = unsafe { _mm_loadu_si128(lut.as_ptr().cast()) };
    let mask0f = _mm_set1_epi8(0x0F);
    let zero = _mm_setzero_si128();
    // SAFETY: `sse4.1` is enabled by this function's `#[target_feature]`.
    unsafe { scan_u4_plane_hits_sse41_inline(words, lut128, mask0f, zero, rem, hits_out) }
}

#[target_feature(enable = "sse4.1")]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn scan_u4_section_heights_sse41(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    // SAFETY: `lut` has 16 bytes; `_mm_loadu_si128` is unaligned and `sse4.1` is enabled.
    let lut128 = unsafe { _mm_loadu_si128(lut.as_ptr().cast()) };
    let mask0f = _mm_set1_epi8(0x0F);
    let zero = _mm_setzero_si128();
    let mut plane_hits = [0u8; 256];
    let planes = words.as_chunks::<16>().0;
    for y in (0..16usize).rev() {
        // SAFETY: `sse4.1` is enabled by this function's `#[target_feature]`.
        let hit_bits = unsafe {
            scan_u4_plane_hits_sse41_inline(&planes[y], lut128, mask0f, zero, rem, &mut plane_hits)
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

#[inline(always)]
unsafe fn scan_u4_plane_hits_avx2_inline(
    words: &[u64; 16],
    lut256: __m256i,
    mask0f: __m256i,
    zero: __m256i,
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    let mut out_bits = [0u64; 4];

    for (group_idx, out_word) in out_bits.iter_mut().enumerate() {
        let w_base = group_idx * 4;
        let col_base = group_idx * 64;
        // SAFETY: `group_idx < 4`, so `words[w_base..w_base + 4]` (32 bytes) and
        // `rem`/`hits_out[col_base..col_base + 64]` (64 bytes) are in bounds; all loads/stores are
        // unaligned and `avx2` is enabled.
        unsafe {
            let raw = _mm256_loadu_si256(words.as_ptr().add(w_base).cast());
            let even = _mm256_and_si256(raw, mask0f);
            let odd = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
            // In-lane unpack: `lo_nibs` holds [0..16 | 32..48], `hi_nibs` holds [16..32 | 48..64].
            // `lut256` is duplicated across both 128-bit lanes, so `vpshufb` runs before permuting.
            let lo_masks = _mm256_shuffle_epi8(lut256, _mm256_unpacklo_epi8(even, odd));
            let hi_masks = _mm256_shuffle_epi8(lut256, _mm256_unpackhi_epi8(even, odd));

            let masks0 = _mm256_permute2x128_si256::<0x20>(lo_masks, hi_masks);
            let masks1 = _mm256_permute2x128_si256::<0x31>(lo_masks, hi_masks);

            let h0 = _mm256_and_si256(
                masks0,
                _mm256_loadu_si256(rem.as_ptr().add(col_base).cast()),
            );
            let h1 = _mm256_and_si256(
                masks1,
                _mm256_loadu_si256(rem.as_ptr().add(col_base + 32).cast()),
            );
            _mm256_storeu_si256(hits_out.as_mut_ptr().add(col_base).cast(), h0);
            _mm256_storeu_si256(hits_out.as_mut_ptr().add(col_base + 32).cast(), h1);

            let m0 = !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(h0, zero)) as u32);
            let m1 = !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(h1, zero)) as u32);
            *out_word = u64::from(m0) | (u64::from(m1) << 32);
        }
    }

    out_bits
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn scan_u4_plane_hits_avx2(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    // SAFETY: `lut` has 16 bytes; `_mm_loadu_si128` is unaligned and `avx2` is enabled.
    let lut256 = unsafe { _mm256_broadcastsi128_si256(_mm_loadu_si128(lut.as_ptr().cast())) };
    let mask0f = _mm256_set1_epi8(0x0F);
    let zero = _mm256_setzero_si256();
    // SAFETY: `avx2` is enabled by this function's `#[target_feature]`.
    unsafe { scan_u4_plane_hits_avx2_inline(words, lut256, mask0f, zero, rem, hits_out) }
}

#[target_feature(enable = "avx2")]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn scan_u4_section_heights_avx2(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    // SAFETY: `lut` has 16 bytes; `_mm_loadu_si128` is unaligned and `avx2` is enabled.
    let lut256 = unsafe { _mm256_broadcastsi128_si256(_mm_loadu_si128(lut.as_ptr().cast())) };
    let mask0f = _mm256_set1_epi8(0x0F);
    let zero = _mm256_setzero_si256();
    let mut plane_hits = [0u8; 256];
    let planes = words.as_chunks::<16>().0;
    for y in (0..16usize).rev() {
        // SAFETY: `avx2` is enabled by this function's `#[target_feature]`.
        let hit_bits = unsafe {
            scan_u4_plane_hits_avx2_inline(&planes[y], lut256, mask0f, zero, rem, &mut plane_hits)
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
