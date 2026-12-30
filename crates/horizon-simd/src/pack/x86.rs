//! x86 / x86_64 Backends (Little-Endian).

use super::{
    count_u4_mask_scalar, count_u4_mask_scalar_tail, pack_u16_to_u4_scalar, pack_u16_to_u8_scalar,
    pack_u32_to_u4_scalar, pack_u32_to_u8_scalar, remap_u4_words_in_place_scalar,
    remap_u4_words_scalar, split_remap_tables,
};
#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

#[target_feature(enable = "sse2")]
pub(super) unsafe fn pack_u32_to_u4_sse2(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = _mm_set1_epi32(0x0F);
    let mask_lo_byte = _mm_set1_epi16(0x00FF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 32]` (128 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), mask0f);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(4).cast()), mask0f);
            let m2 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), mask0f);
            let m3 = _mm_and_si128(_mm_loadu_si128(p.add(12).cast()), mask0f);
            let m4 = _mm_and_si128(_mm_loadu_si128(p.add(16).cast()), mask0f);
            let m5 = _mm_and_si128(_mm_loadu_si128(p.add(20).cast()), mask0f);
            let m6 = _mm_and_si128(_mm_loadu_si128(p.add(24).cast()), mask0f);
            let m7 = _mm_and_si128(_mm_loadu_si128(p.add(28).cast()), mask0f);

            let x0 = _mm_packus_epi16(_mm_packs_epi32(m0, m1), _mm_packs_epi32(m2, m3));
            let x1 = _mm_packus_epi16(_mm_packs_epi32(m4, m5), _mm_packs_epi32(m6, m7));

            // Each u16 lane holds `(lo_nib | (hi_nib << 8))` with `lo_nib, hi_nib <= 15`.
            // Therefore `lo_nib >> 4 == 0`, so `(x & 0x00FF) | (x >> 4)` produces
            // `0x0000 | (hi_nib << 4) | lo_nib` in every u16 lane.
            let w0 = _mm_or_si128(_mm_and_si128(x0, mask_lo_byte), _mm_srli_epi16::<4>(x0));
            let w1 = _mm_or_si128(_mm_and_si128(x1, mask_lo_byte), _mm_srli_epi16::<4>(x1));
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), _mm_packus_epi16(w0, w1));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[target_feature(enable = "sse4.1")]
pub(super) unsafe fn pack_u32_to_u4_sse41(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = _mm_set1_epi32(0x0F);
    let mul = _mm_set1_epi16(0x1001);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 32]` (128 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse4.1` (including `ssse3`) is
        // enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), mask0f);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(4).cast()), mask0f);
            let m2 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), mask0f);
            let m3 = _mm_and_si128(_mm_loadu_si128(p.add(12).cast()), mask0f);
            let m4 = _mm_and_si128(_mm_loadu_si128(p.add(16).cast()), mask0f);
            let m5 = _mm_and_si128(_mm_loadu_si128(p.add(20).cast()), mask0f);
            let m6 = _mm_and_si128(_mm_loadu_si128(p.add(24).cast()), mask0f);
            let m7 = _mm_and_si128(_mm_loadu_si128(p.add(28).cast()), mask0f);

            let x0 = _mm_packus_epi16(_mm_packs_epi32(m0, m1), _mm_packs_epi32(m2, m3));
            let x1 = _mm_packus_epi16(_mm_packs_epi32(m4, m5), _mm_packs_epi32(m6, m7));
            let w0 = _mm_maddubs_epi16(x0, mul);
            let w1 = _mm_maddubs_epi16(x1, mul);
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), _mm_packus_epi16(w0, w1));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn pack_u32_to_u4_avx2(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    let mask0f = _mm256_set1_epi32(0x0F);
    let mul = _mm256_set1_epi16(0x1001);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 64]` (256 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm256_and_si256(_mm256_loadu_si256(p.cast()), mask0f);
            let m1 = _mm256_and_si256(_mm256_loadu_si256(p.add(8).cast()), mask0f);
            let m2 = _mm256_and_si256(_mm256_loadu_si256(p.add(16).cast()), mask0f);
            let m3 = _mm256_and_si256(_mm256_loadu_si256(p.add(24).cast()), mask0f);
            let m4 = _mm256_and_si256(_mm256_loadu_si256(p.add(32).cast()), mask0f);
            let m5 = _mm256_and_si256(_mm256_loadu_si256(p.add(40).cast()), mask0f);
            let m6 = _mm256_and_si256(_mm256_loadu_si256(p.add(48).cast()), mask0f);
            let m7 = _mm256_and_si256(_mm256_loadu_si256(p.add(56).cast()), mask0f);

            let p0 = _mm256_packs_epi32(m0, m1);
            let p1 = _mm256_packs_epi32(m2, m3);
            let p2 = _mm256_packs_epi32(m4, m5);
            let p3 = _mm256_packs_epi32(m6, m7);

            let q0 = _mm256_packus_epi16(p0, p1);
            let q1 = _mm256_packus_epi16(p2, p3);

            let w0 = _mm256_maddubs_epi16(q0, mul);
            let w1 = _mm256_maddubs_epi16(q1, mul);
            // Low 128-bit lane holds even 2-byte blocks `[0, 2, 4, 6, 8, 10, 12, 14]`;
            // high 128-bit lane holds odd 2-byte blocks `[1, 3, 5, 7, 9, 11, 13, 15]`.
            let packed = _mm256_packus_epi16(w0, w1);

            let ev = _mm256_castsi256_si128(packed);
            let od = _mm256_extracti128_si256::<1>(packed);
            let dst = w_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi16(ev, od));
            _mm_storeu_si128(dst.add(2).cast(), _mm_unpackhi_epi16(ev, od));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[target_feature(enable = "avx512f,avx2")]
pub(super) unsafe fn pack_u32_to_u4_avx512f(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    let mask0f = _mm_set1_epi8(0x0F);
    let mul = _mm_set1_epi16(0x1001);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 64]` (256 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `avx512f,avx2` are enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            // `vpmovdb` truncates 16×u32 directly to 16×u8 in-order with zero cross-lane permutes.
            let b0 = _mm_and_si128(_mm512_cvtepi32_epi8(_mm512_loadu_si512(p.cast())), mask0f);
            let b1 = _mm_and_si128(
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(16).cast())),
                mask0f,
            );
            let b2 = _mm_and_si128(
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(32).cast())),
                mask0f,
            );
            let b3 = _mm_and_si128(
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(48).cast())),
                mask0f,
            );

            let w0 = _mm_maddubs_epi16(b0, mul);
            let w1 = _mm_maddubs_epi16(b1, mul);
            let w2 = _mm_maddubs_epi16(b2, mul);
            let w3 = _mm_maddubs_epi16(b3, mul);

            let dst = w_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_packus_epi16(w0, w1));
            _mm_storeu_si128(dst.add(2).cast(), _mm_packus_epi16(w2, w3));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[target_feature(enable = "sse2")]
pub(super) unsafe fn pack_u32_to_u8_sse2(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<16>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let maskff = _mm_set1_epi32(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 16]` (64 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), maskff);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(4).cast()), maskff);
            let m2 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), maskff);
            let m3 = _mm_and_si128(_mm_loadu_si128(p.add(12).cast()), maskff);
            let packed = _mm_packus_epi16(_mm_packs_epi32(m0, m1), _mm_packs_epi32(m2, m3));
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), packed);
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u8_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn pack_u32_to_u8_avx2(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    let maskff = _mm256_set1_epi32(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 32]` (128 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm256_and_si256(_mm256_loadu_si256(p.cast()), maskff);
            let m1 = _mm256_and_si256(_mm256_loadu_si256(p.add(8).cast()), maskff);
            let m2 = _mm256_and_si256(_mm256_loadu_si256(p.add(16).cast()), maskff);
            let m3 = _mm256_and_si256(_mm256_loadu_si256(p.add(24).cast()), maskff);

            let p0 = _mm256_packs_epi32(m0, m1);
            let p1 = _mm256_packs_epi32(m2, m3);
            let q = _mm256_packus_epi16(p0, p1);
            let ev = _mm256_castsi256_si128(q);
            let od = _mm256_extracti128_si256::<1>(q);
            let dst = w_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi32(ev, od));
            _mm_storeu_si128(dst.add(2).cast(), _mm_unpackhi_epi32(ev, od));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u8_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[target_feature(enable = "avx512f,avx2")]
pub(super) unsafe fn pack_u32_to_u8_avx512f(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 8);
    let word_chunks = words[..n * 8].as_chunks_mut::<8>().0;

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 64]` (256 readable bytes) and `w_chunk` is `[u64; 8]` (64
        // writable bytes); all loads/stores are unaligned and `avx512f,avx2` are enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let d = w_chunk.as_mut_ptr();
            _mm_storeu_si128(d.cast(), _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.cast())));
            _mm_storeu_si128(
                d.add(2).cast(),
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(16).cast())),
            );
            _mm_storeu_si128(
                d.add(4).cast(),
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(32).cast())),
            );
            _mm_storeu_si128(
                d.add(6).cast(),
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(48).cast())),
            );
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u8_scalar(src_tail, &mut words[n * 8..]);
    }
}

#[target_feature(enable = "sse2")]
pub(super) unsafe fn pack_u16_to_u4_sse2(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = _mm_set1_epi16(0x0F);
    let mask_lo_byte = _mm_set1_epi16(0x00FF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 32]` (64 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), mask0f);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), mask0f);
            let m2 = _mm_and_si128(_mm_loadu_si128(p.add(16).cast()), mask0f);
            let m3 = _mm_and_si128(_mm_loadu_si128(p.add(24).cast()), mask0f);
            let x0 = _mm_packus_epi16(m0, m1);
            let x1 = _mm_packus_epi16(m2, m3);
            let w0 = _mm_or_si128(_mm_and_si128(x0, mask_lo_byte), _mm_srli_epi16::<4>(x0));
            let w1 = _mm_or_si128(_mm_and_si128(x1, mask_lo_byte), _mm_srli_epi16::<4>(x1));
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), _mm_packus_epi16(w0, w1));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[target_feature(enable = "sse4.1")]
pub(super) unsafe fn pack_u16_to_u4_sse41(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = _mm_set1_epi16(0x0F);
    let mul = _mm_set1_epi16(0x1001);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 32]` (64 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse4.1` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), mask0f);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), mask0f);
            let m2 = _mm_and_si128(_mm_loadu_si128(p.add(16).cast()), mask0f);
            let m3 = _mm_and_si128(_mm_loadu_si128(p.add(24).cast()), mask0f);
            let w0 = _mm_maddubs_epi16(_mm_packus_epi16(m0, m1), mul);
            let w1 = _mm_maddubs_epi16(_mm_packus_epi16(m2, m3), mul);
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), _mm_packus_epi16(w0, w1));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn pack_u16_to_u4_avx2(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    let mask0f = _mm256_set1_epi16(0x0F);
    let mul = _mm256_set1_epi16(0x1001);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 64]` (128 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm256_and_si256(_mm256_loadu_si256(p.cast()), mask0f);
            let m1 = _mm256_and_si256(_mm256_loadu_si256(p.add(16).cast()), mask0f);
            let m2 = _mm256_and_si256(_mm256_loadu_si256(p.add(32).cast()), mask0f);
            let m3 = _mm256_and_si256(_mm256_loadu_si256(p.add(48).cast()), mask0f);

            let q0 = _mm256_packus_epi16(m0, m1);
            let q1 = _mm256_packus_epi16(m2, m3);
            let w0 = _mm256_maddubs_epi16(q0, mul);
            let w1 = _mm256_maddubs_epi16(q1, mul);
            let packed = _mm256_packus_epi16(w0, w1);

            let ev = _mm256_castsi256_si128(packed);
            let od = _mm256_extracti128_si256::<1>(packed);
            let dst = w_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi32(ev, od));
            _mm_storeu_si128(dst.add(2).cast(), _mm_unpackhi_epi32(ev, od));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u4_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[target_feature(enable = "sse2")]
pub(super) unsafe fn pack_u16_to_u8_sse2(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<16>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let maskff = _mm_set1_epi16(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 16]` (32 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), maskff);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), maskff);
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), _mm_packus_epi16(m0, m1));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u8_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn pack_u16_to_u8_avx2(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    let maskff = _mm256_set1_epi16(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 32]` (64 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm256_and_si256(_mm256_loadu_si256(p.cast()), maskff);
            let m1 = _mm256_and_si256(_mm256_loadu_si256(p.add(16).cast()), maskff);
            let packed = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi16(m0, m1));
            _mm256_storeu_si256(w_chunk.as_mut_ptr().cast(), packed);
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u8_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[target_feature(enable = "sse4.1")]
pub(super) unsafe fn remap_u4_words_sse41(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` (16 readable bytes) and `sse4.1` is enabled.
    let (lut_lo, lut_hi) = unsafe {
        (
            _mm_loadu_si128(lo_tbl.as_ptr().cast()),
            _mm_loadu_si128(hi_tbl.as_ptr().cast()),
        )
    };
    let mask0f = _mm_set1_epi8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks::<2>();
    let n = w_chunks.len();
    assert!(out.len() >= n * 2);
    let o_chunks = out[..n * 2].as_chunks_mut::<2>().0;

    for (w_chunk, o_chunk) in w_chunks.iter().zip(o_chunks.iter_mut()) {
        // SAFETY: `w_chunk` and `o_chunk` are `[u64; 2]` (16 bytes); unaligned loads/stores with
        // `sse4.1` (including `ssse3`) enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            let res = _mm_or_si128(_mm_shuffle_epi8(lut_lo, lo), _mm_shuffle_epi8(lut_hi, hi));
            _mm_storeu_si128(o_chunk.as_mut_ptr().cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_scalar(w_tail, remap, &mut out[n * 2..]);
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn remap_u4_words_avx2(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` (16 readable bytes) and `avx2` is enabled.
    let (lut_lo, lut_hi) = unsafe {
        (
            _mm256_broadcastsi128_si256(_mm_loadu_si128(lo_tbl.as_ptr().cast())),
            _mm256_broadcastsi128_si256(_mm_loadu_si128(hi_tbl.as_ptr().cast())),
        )
    };
    let mask0f = _mm256_set1_epi8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks::<4>();
    let n = w_chunks.len();
    assert!(out.len() >= n * 4);
    let o_chunks = out[..n * 4].as_chunks_mut::<4>().0;

    for (w_chunk, o_chunk) in w_chunks.iter().zip(o_chunks.iter_mut()) {
        // SAFETY: `w_chunk` and `o_chunk` are `[u64; 4]` (32 bytes); unaligned loads/stores with
        // `avx2` enabled.
        unsafe {
            let raw = _mm256_loadu_si256(w_chunk.as_ptr().cast());
            let lo = _mm256_and_si256(raw, mask0f);
            let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
            let res = _mm256_or_si256(
                _mm256_shuffle_epi8(lut_lo, lo),
                _mm256_shuffle_epi8(lut_hi, hi),
            );
            _mm256_storeu_si256(o_chunk.as_mut_ptr().cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_scalar(w_tail, remap, &mut out[n * 4..]);
    }
}

#[target_feature(enable = "sse4.1")]
pub(super) unsafe fn remap_u4_words_in_place_sse41(words: &mut [u64], remap: &[u8; 16]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` and `sse4.1` is enabled.
    let (lut_lo, lut_hi) = unsafe {
        (
            _mm_loadu_si128(lo_tbl.as_ptr().cast()),
            _mm_loadu_si128(hi_tbl.as_ptr().cast()),
        )
    };
    let mask0f = _mm_set1_epi8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks_mut::<2>();
    for w_chunk in w_chunks {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 bytes); unaligned load/store with `sse4.1` enabled.
        unsafe {
            let ptr = w_chunk.as_mut_ptr();
            let raw = _mm_loadu_si128(ptr.cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            let res = _mm_or_si128(_mm_shuffle_epi8(lut_lo, lo), _mm_shuffle_epi8(lut_hi, hi));
            _mm_storeu_si128(ptr.cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_in_place_scalar(w_tail, remap);
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn remap_u4_words_in_place_avx2(words: &mut [u64], remap: &[u8; 16]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` and `avx2` is enabled.
    let (lut_lo, lut_hi) = unsafe {
        (
            _mm256_broadcastsi128_si256(_mm_loadu_si128(lo_tbl.as_ptr().cast())),
            _mm256_broadcastsi128_si256(_mm_loadu_si128(hi_tbl.as_ptr().cast())),
        )
    };
    let mask0f = _mm256_set1_epi8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks_mut::<4>();
    for w_chunk in w_chunks {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 bytes); unaligned load/store with `avx2` enabled.
        unsafe {
            let ptr = w_chunk.as_mut_ptr();
            let raw = _mm256_loadu_si256(ptr.cast());
            let lo = _mm256_and_si256(raw, mask0f);
            let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
            let res = _mm256_or_si256(
                _mm256_shuffle_epi8(lut_lo, lo),
                _mm256_shuffle_epi8(lut_hi, hi),
            );
            _mm256_storeu_si256(ptr.cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_in_place_scalar(w_tail, remap);
    }
}

#[target_feature(enable = "sse2")]
pub(super) unsafe fn count_u4_mask_sse2(words: &[u64], lut: &[u8; 16], active: u32) -> u32 {
    // SSE2 lacks `pshufb`: use `pcmpeqb` + `psubb` + `psadbw` for 1/2/14/15-active masks (covering
    // air/non-air and 1-2-state queries) and fall back to the 256-byte SWAR LUT otherwise.
    let invert = active >= 14;
    let count_target = if invert { 16 - active } else { active };
    if count_target > 2 {
        return count_u4_mask_scalar(words, lut, active);
    }

    let want = u8::from(!invert);
    let mut targets = [0u8; 2];
    let mut found = 0usize;
    for (i, &v) in lut.iter().enumerate() {
        if v == want {
            targets[found] = i as u8;
            found += 1;
        }
    }

    let (w_chunks, w_tail) = words.as_chunks::<2>();
    let mask0f = _mm_set1_epi8(0x0F);
    let zero = _mm_setzero_si128();
    let t0 = _mm_set1_epi8(targets[0] as i8);
    let t1 = _mm_set1_epi8(targets[found - 1] as i8);
    let mut total_v = zero;

    for block in w_chunks.chunks(120) {
        let mut acc = zero;
        if count_target == 1 {
            for w_chunk in block {
                // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `sse2` is enabled.
                unsafe {
                    let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
                    let lo = _mm_and_si128(raw, mask0f);
                    let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
                    // `pcmpeqb` yields `0xFF` (-1) on match; subtracting adds 1 per matched lane.
                    acc = _mm_sub_epi8(acc, _mm_cmpeq_epi8(lo, t0));
                    acc = _mm_sub_epi8(acc, _mm_cmpeq_epi8(hi, t0));
                }
            }
        } else {
            for w_chunk in block {
                // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `sse2` is enabled.
                unsafe {
                    let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
                    let lo = _mm_and_si128(raw, mask0f);
                    let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
                    let m_lo = _mm_or_si128(_mm_cmpeq_epi8(lo, t0), _mm_cmpeq_epi8(lo, t1));
                    let m_hi = _mm_or_si128(_mm_cmpeq_epi8(hi, t0), _mm_cmpeq_epi8(hi, t1));
                    acc = _mm_sub_epi8(acc, m_lo);
                    acc = _mm_sub_epi8(acc, m_hi);
                }
            }
        }
        total_v = _mm_add_epi64(total_v, _mm_sad_epu8(acc, zero));
    }

    let mut lanes = [0u64; 2];
    // SAFETY: `lanes` is `[u64; 2]` (16 writable bytes) and `sse2` is enabled.
    unsafe {
        _mm_storeu_si128(lanes.as_mut_ptr().cast(), total_v);
    }
    let body_matched = lanes[0] + lanes[1];
    let body_count = if invert {
        (w_chunks.len() as u64) * 32 - body_matched
    } else {
        body_matched
    };
    body_count as u32 + count_u4_mask_scalar_tail(w_tail, lut)
}

#[target_feature(enable = "sse4.1")]
pub(super) unsafe fn count_u4_mask_sse41(words: &[u64], lut: &[u8; 16]) -> u32 {
    // SAFETY: `lut` is `[u8; 16]` (16 readable bytes) and `sse4.1` (including `ssse3`) is enabled.
    let v_lut = unsafe { _mm_loadu_si128(lut.as_ptr().cast()) };
    let mask0f = _mm_set1_epi8(0x0F);
    let zero = _mm_setzero_si128();

    let (w_chunks, w_tail) = words.as_chunks::<2>();
    let mut total_v = zero;

    // Each iteration adds at most 2 per byte lane, so 120 iterations <= 240 <= 255 (no u8 overflow).
    for block in w_chunks.chunks(120) {
        let mut acc = zero;
        for w_chunk in block {
            // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `sse4.1` is enabled.
            unsafe {
                let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
                let lo = _mm_and_si128(raw, mask0f);
                let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
                let pair = _mm_add_epi8(_mm_shuffle_epi8(v_lut, lo), _mm_shuffle_epi8(v_lut, hi));
                acc = _mm_add_epi8(acc, pair);
            }
        }
        total_v = _mm_add_epi64(total_v, _mm_sad_epu8(acc, zero));
    }

    let mut lanes = [0u64; 2];
    // SAFETY: `lanes` is `[u64; 2]` (16 writable bytes) and `sse4.1` is enabled.
    unsafe {
        _mm_storeu_si128(lanes.as_mut_ptr().cast(), total_v);
    }
    (lanes[0] + lanes[1]) as u32 + count_u4_mask_scalar_tail(w_tail, lut)
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn count_u4_mask_avx2(words: &[u64], lut: &[u8; 16]) -> u32 {
    // SAFETY: `lut` is `[u8; 16]` (16 readable bytes) and `avx2` is enabled.
    let v_lut = unsafe { _mm256_broadcastsi128_si256(_mm_loadu_si128(lut.as_ptr().cast())) };
    let mask0f = _mm256_set1_epi8(0x0F);
    let zero = _mm256_setzero_si256();

    let (w_chunks, w_tail) = words.as_chunks::<4>();
    let mut total_v = zero;

    // Each iteration adds at most 2 per byte lane, so 120 iterations <= 240 <= 255 (no u8 overflow).
    for block in w_chunks.chunks(120) {
        let mut acc = zero;
        for w_chunk in block {
            // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `avx2` is enabled.
            unsafe {
                let raw = _mm256_loadu_si256(w_chunk.as_ptr().cast());
                let lo = _mm256_and_si256(raw, mask0f);
                let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
                let pair = _mm256_add_epi8(
                    _mm256_shuffle_epi8(v_lut, lo),
                    _mm256_shuffle_epi8(v_lut, hi),
                );
                acc = _mm256_add_epi8(acc, pair);
            }
        }
        total_v = _mm256_add_epi64(total_v, _mm256_sad_epu8(acc, zero));
    }

    let mut lanes = [0u64; 4];
    // SAFETY: `lanes` is `[u64; 4]` (32 writable bytes) and `avx2` is enabled.
    unsafe {
        _mm256_storeu_si256(lanes.as_mut_ptr().cast(), total_v);
    }
    (lanes[0] + lanes[1] + lanes[2] + lanes[3]) as u32 + count_u4_mask_scalar_tail(w_tail, lut)
}
