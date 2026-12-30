//! Highway-audited integer bit-array and palette unpacking primitives.
//!
//! These slice-level kernels accelerate 4-bit and 8-bit `SimpleBitStorage` / `PalettedContainer`
//! unpacking without adding integer vector types to [`crate::Simd`].
//!
//! # Design & Safety Invariants
//! - **Pure integer LUTs only:** `u32` palette lookups never pass through `f32` registers or
//!   floating-point permutes, avoiding any x87/sNaN quiet-bit mutation or int↔float domain
//!   crossings:
//!   - **AVX-512F:** single `_mm512_permutexvar_epi32` (`vpermd`) over 16 `u32` entries in one
//!     ZMM register (uses only AVX-512F + AVX2 instructions; no AVX-512BW required).
//!   - **AVX2:** 256-bit 4-pass `vpshufb` (`_mm256_shuffle_epi8`) byte-plane LUT +
//!     `vpunpck*bw`/`vpunpck*wd` over 64 entries per iteration (empirically >2.2× faster than
//!     two-table `vpermd` + `vpblendvb` on Zen 3 because `vpshufb` executes at 2/cycle in-lane
//!     with zero cross-lane permute contention).
//!   - **SSE4.1:** 4-pass `pshufb` (`_mm_shuffle_epi8`) byte-plane LUT + `punpck*bw`/`punpck*wd`.
//!   - **ARM64 NEON (little-endian):** `vqtbl4q_u8` over a 4×16-byte integer table.
//!   - **SSE2 / WASM128 / Scalar:** scalar lookup fallback for mapped `u32`.
//! - **Panic-identical bounds semantics:** When `map.len() < 16`, every SIMD kernel tracks the
//!   maximum unpacked nibble across processed vector lanes using a 1-cycle unsigned byte max
//!   (`vpmaxub` / `pmaxub` / `vmaxq_u8`). If any nibble is `>= map.len()`, execution falls back to
//!   the scalar loop to trigger the exact standard Rust slice-index panic at the first offending
//!   entry.
//! - **Little-endian guard:** Reinterpreting `&[u64]` words as packed byte streams is gated with
//!   `#[cfg(target_endian = "little")]`; big-endian targets fall back cleanly to scalar.
//! - **Zero alignment assumptions & checked bounds:** Entry points assert `words.len()` covers
//!   `out.len()` and chunk into fixed-size arrays (`as_chunks` / `as_chunks_mut`) before any raw
//!   pointer cast, using unaligned vector loads/stores exclusively.
#![allow(unsafe_code)]

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod neon;
#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
mod wasm;
#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
mod x86;

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
use crate::NeonToken;

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
use crate::Wasm128Token;

use crate::swar::{Swar4x16, Swar8x8};

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
use crate::{Avx2Token, Avx512FToken, Sse2Token, Sse41Token};

use crate::{CpuWisdom, Isa, Wisdom};
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
use neon::*;
#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
use wasm::*;
#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
use x86::*;

// ============================================================================
// CPU Wisdom (selects best ISA per microarchitecture, honoring `HORIZON_SIMD`)
// ============================================================================

static UNPACK_U4_MAPPED_U32_WISDOM: Wisdom = Wisdom::new(calibrate_unpack_u4_mapped_u32);

static UNPACK_U4_TO_U32_WISDOM: Wisdom = Wisdom::new(calibrate_unpack_u4_to_u32);

static UNPACK_U8_TO_U32_WISDOM: Wisdom = Wisdom::new(calibrate_unpack_u8_to_u32);

fn calibrate_unpack_u4_mapped_u32() -> CpuWisdom {
    let words: [u64; 256] =
        core::array::from_fn(|i| 0x0123_4567_89AB_CDEFu64.rotate_left(i as u32));
    let map: [u32; 16] = core::array::from_fn(|i| 100 + i as u32 * 7);
    let mut out = [0u32; 4096];
    crate::select_best_isa(|isa| {
        for _ in 0..32 {
            unpack_u4_mapped_u32_with_isa(&words, &map, &mut out, isa);
            std::hint::black_box(out[4095]);
        }
    })
}

fn calibrate_unpack_u4_to_u32() -> CpuWisdom {
    let words: [u64; 256] =
        core::array::from_fn(|i| 0x0123_4567_89AB_CDEFu64.rotate_left(i as u32));
    let mut out = [0u32; 4096];
    crate::select_best_isa(|isa| {
        for _ in 0..32 {
            unpack_u4_to_u32_with_isa(&words, &mut out, isa);
            std::hint::black_box(out[4095]);
        }
    })
}

fn calibrate_unpack_u8_to_u32() -> CpuWisdom {
    let words: [u64; 512] =
        core::array::from_fn(|i| 0x0123_4567_89AB_CDEFu64.rotate_left(i as u32));
    let mut out = [0u32; 4096];
    crate::select_best_isa(|isa| {
        for _ in 0..32 {
            unpack_u8_to_u32_with_isa(&words, &mut out, isa);
            std::hint::black_box(out[4095]);
        }
    })
}

// ============================================================================
// Public Entry Points
// ============================================================================

/// Unpacks 4-bit nibbles from `words` (16 entries per `u64`, low nibble first) into `out` as `u16`
/// using the cached runtime-detected ISA (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)`.
#[inline]
pub fn unpack_u4_to_u16(words: &[u64], out: &mut [u16]) {
    unpack_u4_to_u16_with_isa(words, out, Isa::detect());
}

/// Unpacks 4-bit nibbles from `words` into `out` as `u16` using the requested `isa` (falling back
/// to scalar if `isa` is unsupported on this CPU or on big-endian targets).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn unpack_u4_to_u16_with_isa(words: &[u64], out: &mut [u16], isa: Isa) {
    assert!(
        words.len() >= out.len().div_ceil(16),
        "unpack_u4_to_u16: words.len() ({}) < required ({})",
        words.len(),
        out.len().div_ceil(16)
    );
    if out.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support (AVX-512F implies AVX2 in
            // `Avx512FToken`); `words.len() >= out.len().div_ceil(16)` is asserted above.
            unsafe {
                unpack_u4_to_u16_avx2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                unpack_u4_to_u16_avx2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSE2) support; slice lengths are
            // asserted above.
            unsafe {
                unpack_u4_to_u16_sse2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                unpack_u4_to_u16_sse2(words, out);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                unpack_u4_to_u16_neon(words, out);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            unpack_u4_to_u16_wasm128(words, out);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    unpack_u4_to_u16_scalar(words, out);
}

/// Unpacks 4-bit nibbles from `words` (16 entries per `u64`, low nibble first) and maps each
/// nibble `id` through `map[id]` into `out` using cached CPU wisdom (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)` or if any unpacked nibble `>= map.len()`.
#[inline]
pub fn unpack_u4_mapped_u32(words: &[u64], map: &[u32], out: &mut [u32]) {
    unpack_u4_mapped_u32_with_isa(words, map, out, UNPACK_U4_MAPPED_U32_WISDOM.isa());
}

/// Unpacks 4-bit nibbles from `words` and maps each nibble `id` through `map[id]` into `out`
/// using the requested `isa` (falling back to scalar if `isa` is unsupported, on SSE2/WASM128, or
/// on big-endian targets).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)` or if any unpacked nibble `>= map.len()`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn unpack_u4_mapped_u32_with_isa(words: &[u64], map: &[u32], out: &mut [u32], isa: Isa) {
    assert!(
        words.len() >= out.len().div_ceil(16),
        "unpack_u4_mapped_u32: words.len() ({}) < required ({})",
        words.len(),
        out.len().div_ceil(16)
    );
    if out.is_empty() {
        return;
    }
    if map.is_empty() {
        // Trigger the exact scalar slice bounds panic on the first nibble.
        unpack_u4_mapped_u32_scalar(words, map, out);
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            if map.len() >= 16 {
                // SAFETY: `Avx512FToken::try_new()` proves AVX-512F support; `map.len() >= 16`
                // guarantees every 4-bit nibble is in bounds.
                unsafe {
                    unpack_u4_mapped_u32_avx512f::<false>(words, map, out);
                }
            } else {
                // SAFETY: `Avx512FToken::try_new()` proves AVX-512F support; `CHECKED = true`
                // verifies every SIMD-processed nibble `< map.len()` and falls back to scalar on
                // out-of-range nibbles.
                unsafe {
                    unpack_u4_mapped_u32_avx512f::<true>(words, map, out);
                }
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            if map.len() >= 16 {
                // SAFETY: `Avx2Token::try_new()` proves AVX2 support; `map.len() >= 16` guarantees
                // every 4-bit nibble is in bounds.
                unsafe {
                    unpack_u4_mapped_u32_avx2::<false>(words, map, out);
                }
            } else {
                // SAFETY: `Avx2Token::try_new()` proves AVX2 support; `CHECKED = true` tracks
                // `max_nib` and falls back to scalar if any nibble `>= map.len()`.
                unsafe {
                    unpack_u4_mapped_u32_avx2::<true>(words, map, out);
                }
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            if map.len() >= 16 {
                // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support;
                // `map.len() >= 16` guarantees every 4-bit nibble is in bounds.
                unsafe {
                    unpack_u4_mapped_u32_sse41::<false>(words, map, out);
                }
            } else {
                // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support;
                // `CHECKED = true` tracks `max_nib` and falls back to scalar on OOB.
                unsafe {
                    unpack_u4_mapped_u32_sse41::<true>(words, map, out);
                }
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            if map.len() >= 16 {
                // SAFETY: `NeonToken::try_new()` proves NEON support; `map.len() >= 16` guarantees
                // every 4-bit nibble is in bounds.
                unsafe {
                    unpack_u4_mapped_u32_neon::<false>(words, map, out);
                }
            } else {
                // SAFETY: `NeonToken::try_new()` proves NEON support; `CHECKED = true` tracks
                // `max_nib` and falls back to scalar on OOB.
                unsafe {
                    unpack_u4_mapped_u32_neon::<true>(words, map, out);
                }
            }
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    unpack_u4_mapped_u32_scalar(words, map, out);
}

/// Unpacks 8-bit bytes from `words` (8 entries per `u64`, low byte first) into `out` as `u16`
/// using the cached runtime-detected ISA (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(8)`.
#[inline]
pub fn unpack_u8_to_u16(words: &[u64], out: &mut [u16]) {
    unpack_u8_to_u16_with_isa(words, out, Isa::detect());
}

/// Unpacks 8-bit bytes from `words` into `out` as `u16` using the requested `isa` (falling back
/// to scalar if `isa` is unsupported on this CPU or on big-endian targets).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(8)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn unpack_u8_to_u16_with_isa(words: &[u64], out: &mut [u16], isa: Isa) {
    assert!(
        words.len() >= out.len().div_ceil(8),
        "unpack_u8_to_u16: words.len() ({}) < required ({})",
        words.len(),
        out.len().div_ceil(8)
    );
    if out.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support; slice lengths are asserted
            // above.
            unsafe {
                unpack_u8_to_u16_avx2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                unpack_u8_to_u16_avx2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSE2) support; slice lengths are
            // asserted above.
            unsafe {
                unpack_u8_to_u16_sse2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                unpack_u8_to_u16_sse2(words, out);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                unpack_u8_to_u16_neon(words, out);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            unpack_u8_to_u16_wasm128(words, out);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    unpack_u8_to_u16_scalar(words, out);
}

/// Unpacks 4-bit nibbles from `words` (16 entries per `u64`, low nibble first) into `out` as `u32`
/// using cached CPU wisdom (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)`.
#[inline]
pub fn unpack_u4_to_u32(words: &[u64], out: &mut [u32]) {
    unpack_u4_to_u32_with_isa(words, out, UNPACK_U4_TO_U32_WISDOM.isa());
}

/// Unpacks 4-bit nibbles from `words` into `out` as `u32` using the requested `isa`.
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn unpack_u4_to_u32_with_isa(words: &[u64], out: &mut [u32], isa: Isa) {
    assert!(
        words.len() >= out.len().div_ceil(16),
        "unpack_u4_to_u32: words.len() ({}) < required ({})",
        words.len(),
        out.len().div_ceil(16)
    );
    if out.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX-512F + AVX2 support; slice lengths are
            // asserted above.
            unsafe {
                unpack_u4_to_u32_avx512f(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                unpack_u4_to_u32_avx2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 support; slice lengths are asserted
            // above.
            unsafe {
                unpack_u4_to_u32_sse41(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                unpack_u4_to_u32_sse2(words, out);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                unpack_u4_to_u32_neon(words, out);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            unpack_u4_to_u32_wasm128(words, out);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    unpack_u4_to_u32_scalar(words, out);
}

/// Unpacks 8-bit bytes from `words` (8 entries per `u64`, low byte first) into `out` as `u32`
/// using cached CPU wisdom (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(8)`.
#[inline]
pub fn unpack_u8_to_u32(words: &[u64], out: &mut [u32]) {
    unpack_u8_to_u32_with_isa(words, out, UNPACK_U8_TO_U32_WISDOM.isa());
}

/// Unpacks 8-bit bytes from `words` into `out` as `u32` using the requested `isa`.
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(8)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn unpack_u8_to_u32_with_isa(words: &[u64], out: &mut [u32], isa: Isa) {
    assert!(
        words.len() >= out.len().div_ceil(8),
        "unpack_u8_to_u32: words.len() ({}) < required ({})",
        words.len(),
        out.len().div_ceil(8)
    );
    if out.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX-512F + AVX2 support; slice lengths are
            // asserted above.
            unsafe {
                unpack_u8_to_u32_avx512f(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                unpack_u8_to_u32_avx2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 support; slice lengths are asserted
            // above.
            unsafe {
                unpack_u8_to_u32_sse41(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                unpack_u8_to_u32_sse2(words, out);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                unpack_u8_to_u32_neon(words, out);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            unpack_u8_to_u32_wasm128(words, out);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    unpack_u8_to_u32_scalar(words, out);
}

/// Scans one 256-entry 4-bit packed plane (`16` `u64` words = `256` nibbles, low nibble first),
/// maps each nibble through `lut`, ANDs with `rem[col]`, stores `hits_out[col] = lut[nib] & rem[col]`,
/// and returns a 256-bit bitmask (`[u64; 4]`) of columns where `hits_out[col] != 0`, using the
/// cached runtime-detected ISA (honoring `HORIZON_SIMD`).
///
/// Bit `col & 63` of `return[col >> 6]` is `1` iff `(lut[nib(col)] & rem[col]) != 0`.
#[inline]
pub fn scan_u4_plane_hits(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    scan_u4_plane_hits_with_isa(words, lut, rem, hits_out, Isa::detect())
}

/// Scans one 256-entry 4-bit packed plane through `lut`, ANDs with `rem`, stores `hits_out`, and
/// returns the 256-bit non-zero hit bitmask (`[u64; 4]`) using the requested `isa` (falling back
/// to scalar if `isa` is unsupported on this CPU or on big-endian targets).
#[inline]
#[allow(clippy::match_single_binding)]
pub fn scan_u4_plane_hits_with_isa(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
    isa: Isa,
) -> [u64; 4] {
    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support (AVX-512F implies AVX2 in
            // `Avx512FToken`); fixed-size array references guarantee exact buffer bounds.
            return unsafe { scan_u4_plane_hits_avx2(words, lut, rem, hits_out) };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; fixed-size array references
            // guarantee exact buffer bounds.
            return unsafe { scan_u4_plane_hits_avx2(words, lut, rem, hits_out) };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support; fixed-size array
            // references guarantee exact buffer bounds.
            return unsafe { scan_u4_plane_hits_sse41(words, lut, rem, hits_out) };
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; fixed-size array references
            // guarantee exact buffer bounds.
            return unsafe { scan_u4_plane_hits_neon(words, lut, rem, hits_out) };
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            return scan_u4_plane_hits_wasm128(words, lut, rem, hits_out);
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    scan_u4_plane_hits_scalar(words, lut, rem, hits_out)
}

/// Scans descending Y-planes (`y = 15..0`) of a 4-bit packed 16×16×16 section (`256` `u64` words
/// in `(y << 8) | (z << 4) | x` order) inside a single SIMD dispatch, mapping nibbles through
/// `lut`, updating `rem`, `heights`, and `remaining_per_map`, and stopping early once all
/// `map_count` maps have `remaining_per_map[m] == 0`.
///
/// Uses the cached runtime-detected ISA (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `map_count > 7`.
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn scan_u4_section_heights(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    scan_u4_section_heights_with_isa(
        words,
        lut,
        base_rel_height,
        map_count,
        rem,
        heights,
        remaining_per_map,
        Isa::detect(),
    );
}

/// Same as [`scan_u4_section_heights`], using the requested `isa` (falling back to scalar if
/// unsupported on this CPU or on big-endian targets).
///
/// Dispatches once per section so `lut` stays in SIMD registers across all 16 Y-planes with zero
/// per-plane feature checks and zero inter-plane `vzeroupper` transitions.
///
/// # Panics
/// Panics if `map_count > 7`.
#[inline]
#[allow(clippy::match_single_binding, clippy::too_many_arguments)]
pub fn scan_u4_section_heights_with_isa(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
    isa: Isa,
) {
    assert!(
        map_count <= 7,
        "scan_u4_section_heights: map_count ({map_count}) > 7"
    );
    if map_count == 0 {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support; fixed-size array references
            // guarantee exact buffer bounds and `map_count <= 7` is asserted above.
            unsafe {
                scan_u4_section_heights_avx2(
                    words,
                    lut,
                    base_rel_height,
                    map_count,
                    rem,
                    heights,
                    remaining_per_map,
                );
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; fixed-size array references
            // guarantee exact buffer bounds and `map_count <= 7` is asserted above.
            unsafe {
                scan_u4_section_heights_avx2(
                    words,
                    lut,
                    base_rel_height,
                    map_count,
                    rem,
                    heights,
                    remaining_per_map,
                );
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support; fixed-size array
            // references guarantee exact buffer bounds and `map_count <= 7` is asserted above.
            unsafe {
                scan_u4_section_heights_sse41(
                    words,
                    lut,
                    base_rel_height,
                    map_count,
                    rem,
                    heights,
                    remaining_per_map,
                );
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; fixed-size array references
            // guarantee exact buffer bounds and `map_count <= 7` is asserted above.
            unsafe {
                scan_u4_section_heights_neon(
                    words,
                    lut,
                    base_rel_height,
                    map_count,
                    rem,
                    heights,
                    remaining_per_map,
                );
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            scan_u4_section_heights_wasm128(
                words,
                lut,
                base_rel_height,
                map_count,
                rem,
                heights,
                remaining_per_map,
            );
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    scan_u4_section_heights_scalar(
        words,
        lut,
        base_rel_height,
        map_count,
        rem,
        heights,
        remaining_per_map,
    );
}

// ============================================================================
// Scalar Reference Implementations
// ============================================================================

#[inline]
fn unpack_u4_to_u16_scalar(words: &[u64], out: &mut [u16]) {
    let (chunks, tail) = out.as_chunks_mut::<16>();
    for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
        *chunk = Swar4x16::from_raw(word).unpack_u16();
    }
    if !tail.is_empty() {
        let mut w = words[chunks.len()];
        for cell in tail {
            *cell = (w & 0xF) as u16;
            w >>= 4;
        }
    }
}

#[inline]
fn unpack_u4_to_u32_scalar(words: &[u64], out: &mut [u32]) {
    let (chunks, tail) = out.as_chunks_mut::<16>();
    for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
        *chunk = Swar4x16::from_raw(word).unpack_u32();
    }
    if !tail.is_empty() {
        let mut w = words[chunks.len()];
        for cell in tail {
            *cell = (w & 0xF) as u32;
            w >>= 4;
        }
    }
}

#[inline]
fn unpack_u4_mapped_u32_scalar(words: &[u64], map: &[u32], out: &mut [u32]) {
    let (chunks, tail) = out.as_chunks_mut::<16>();
    for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
        let mut w = word;
        for cell in chunk {
            *cell = map[(w & 0xF) as usize];
            w >>= 4;
        }
    }
    if !tail.is_empty() {
        let mut w = words[chunks.len()];
        for cell in tail {
            *cell = map[(w & 0xF) as usize];
            w >>= 4;
        }
    }
}

#[cold]
#[inline(never)]
#[cfg(target_endian = "little")]
#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64"))]
fn trigger_u4_mapped_oob_panic(words: &[u64], map: &[u32], out: &mut [u32]) -> ! {
    unpack_u4_mapped_u32_scalar(words, map, out);
    unreachable!("SIMD out-of-range check detected nibble >= map.len()")
}

#[inline]
fn unpack_u8_to_u16_scalar(words: &[u64], out: &mut [u16]) {
    let (chunks, tail) = out.as_chunks_mut::<8>();
    for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
        *chunk = Swar8x8::from_raw(word).unpack_u16();
    }
    if !tail.is_empty() {
        let mut w = words[chunks.len()];
        for cell in tail {
            *cell = (w & 0xFF) as u16;
            w >>= 8;
        }
    }
}

#[inline]
fn unpack_u8_to_u32_scalar(words: &[u64], out: &mut [u32]) {
    let (chunks, tail) = out.as_chunks_mut::<8>();
    for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
        *chunk = Swar8x8::from_raw(word).unpack_u32();
    }
    if !tail.is_empty() {
        let mut w = words[chunks.len()];
        for cell in tail {
            *cell = (w & 0xFF) as u32;
            w >>= 8;
        }
    }
}

#[inline(always)]
fn apply_u4_plane_hits(
    hit_bits: [u64; 4],
    hits: &[u8; 256],
    rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) -> bool {
    let mut any_resolved = false;
    for (word_idx, mut bits) in hit_bits.into_iter().enumerate() {
        while bits != 0 {
            let bit = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let col = (word_idx << 6) | bit;
            let mut h = hits[col];
            rem[col] &= !h;
            while h != 0 {
                let m = h.trailing_zeros() as usize;
                h &= h - 1;
                if m < map_count {
                    heights[m][col] = rel_height;
                    remaining_per_map[m] -= 1;
                }
            }
            any_resolved = true;
        }
    }
    if !any_resolved {
        return false;
    }
    for &left in &remaining_per_map[..map_count] {
        if left > 0 {
            return false;
        }
    }
    true
}

#[inline]
fn scan_u4_plane_hits_scalar(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    let mut out_bits = [0u64; 4];
    for (group_idx, out_word) in out_bits.iter_mut().enumerate() {
        let mut mask = 0u64;
        for w_off in 0..4 {
            let mut w = words[group_idx * 4 + w_off];
            let base = group_idx * 64 + w_off * 16;
            // Accumulate a 16-bit mask with constant lane shifts (zero stack spills).
            let mut word_mask = 0u16;
            for lane in 0..16 {
                let col = base + lane;
                let h = lut[(w & 0xF) as usize] & rem[col];
                hits_out[col] = h;
                if h != 0 {
                    word_mask |= 1u16 << lane;
                }
                w >>= 4;
            }
            mask |= u64::from(word_mask) << (w_off * 16);
        }
        *out_word = mask;
    }
    out_bits
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn scan_u4_section_heights_scalar(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    let mut plane_hits = [0u8; 256];
    let planes = words.as_chunks::<16>().0;
    for y in (0..16usize).rev() {
        let hit_bits = scan_u4_plane_hits_scalar(&planes[y], lut, rem, &mut plane_hits);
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
#[cfg(target_endian = "little")]
#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64"))]
fn copy_lut16(map: &[u32]) -> [u32; 16] {
    let mut lut = [0u32; 16];
    let n = map.len().min(16);
    let mut i = 0;
    while i < n {
        lut[i] = map[i];
        i += 1;
    }
    lut
}

// ============================================================================
// Unit Tests & Cross-ISA Benchmarks
// ============================================================================

mod u16_map;

pub use u16_map::{unpack_u4_mapped_u16, unpack_u4_mapped_u16_with_isa};

#[cfg(test)]
mod tests;
