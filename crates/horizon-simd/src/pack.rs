//! Hardware-accelerated integer bit-packing, in-place 4-bit remapping, and masked nibble counting.
//!
//! Mirrors [`crate::unpack`] for 4-bit and 8-bit `PackedStorage` / `PalettedContainer` hot paths,
//! eliminating per-entry division/read-modify-write loops while keeping engine crates at
//! `#![forbid(unsafe_code)]`.
//!
//! # Design & Safety Invariants
//! - **High-bit truncation parity:** Every `pack_*` kernel masks/truncates source elements to the
//!   target bit width (`& 0xF` for 4-bit, `& 0xFF` for 8-bit) identically across all 7 backends.
//!   Unused upper bits in a partial final word are always zeroed.
//! - **Zero `popcnt` / `lzcnt` on x86-64:** `count_u4_mask` uses `vpshufb`/`pshufb` + `vpaddb`/
//!   `paddb` + `vpsadbw`/`psadbw` (and `pcmpeqb` + `psubb` + `psadbw` or SWAR multiply-shift on
//!   SSE2/Scalar), never emitting `popcnt` or `lzcnt` anywhere in compiled x86-64 binaries.
//! - **Little-endian guard & unaligned access:** Reinterpreting `&[u64]` / `&mut [u64]` as packed
//!   byte streams is gated with `#[cfg(target_endian = "little")]`; big-endian targets fall back
//!   cleanly to the safe SWAR scalar backend.
//! - **Checked bounds:** Every entry point asserts slice lengths up front and chunks into fixed
//!   arrays (`as_chunks` / `as_chunks_mut`) before any raw pointer load/store.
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

static PACK_U32_TO_U4_WISDOM: Wisdom = Wisdom::new(calibrate_pack_u32_to_u4);
static PACK_U32_TO_U8_WISDOM: Wisdom = Wisdom::new(calibrate_pack_u32_to_u8);

fn calibrate_pack_u32_to_u4() -> CpuWisdom {
    let src: [u32; 4096] = core::array::from_fn(|i| ((i * 7 + 3) & 0xF) as u32);
    let mut words = [0u64; 256];
    crate::select_best_isa(|isa| {
        for _ in 0..32 {
            pack_u32_to_u4_with_isa(&src, &mut words, isa);
            std::hint::black_box(words[255]);
        }
    })
}

fn calibrate_pack_u32_to_u8() -> CpuWisdom {
    let src: [u32; 4096] = core::array::from_fn(|i| ((i * 13 + 5) & 0xFF) as u32);
    let mut words = [0u64; 512];
    crate::select_best_isa(|isa| {
        for _ in 0..32 {
            pack_u32_to_u8_with_isa(&src, &mut words, isa);
            std::hint::black_box(words[511]);
        }
    })
}

// ============================================================================
// Public Entry Points
// ============================================================================

/// Packs `u32` values into 4-bit nibbles in `words` (16 entries per `u64`, low nibble first,
/// truncating each input with `& 0xF` and zeroing unused upper bits of a partial final word).
///
/// Uses cached CPU wisdom (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(16)`.
#[inline]
pub fn pack_u32_to_u4(src: &[u32], words: &mut [u64]) {
    pack_u32_to_u4_with_isa(src, words, PACK_U32_TO_U4_WISDOM.isa());
}

/// Packs `u32` values into 4-bit nibbles in `words` using the requested `isa`.
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(16)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn pack_u32_to_u4_with_isa(src: &[u32], words: &mut [u64], isa: Isa) {
    let needed = src.len().div_ceil(16);
    assert!(
        words.len() >= needed,
        "pack_u32_to_u4: words.len() ({}) < required ({needed})",
        words.len()
    );
    if src.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX-512F + AVX2 support; slice lengths are
            // asserted above.
            unsafe {
                pack_u32_to_u4_avx512f(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u4_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support; slice lengths are
            // asserted above.
            unsafe {
                pack_u32_to_u4_sse41(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u4_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u4_neon(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            pack_u32_to_u4_wasm128(src, &mut words[..needed]);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    pack_u32_to_u4_scalar(src, &mut words[..needed]);
}

/// Packs `u32` values into 8-bit bytes in `words` (8 entries per `u64`, low byte first,
/// truncating each input with `& 0xFF` and zeroing unused upper bits of a partial final word).
///
/// Uses cached CPU wisdom (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(8)`.
#[inline]
pub fn pack_u32_to_u8(src: &[u32], words: &mut [u64]) {
    pack_u32_to_u8_with_isa(src, words, PACK_U32_TO_U8_WISDOM.isa());
}

/// Packs `u32` values into 8-bit bytes in `words` using the requested `isa`.
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(8)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn pack_u32_to_u8_with_isa(src: &[u32], words: &mut [u64], isa: Isa) {
    let needed = src.len().div_ceil(8);
    assert!(
        words.len() >= needed,
        "pack_u32_to_u8: words.len() ({}) < required ({needed})",
        words.len()
    );
    if src.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX-512F + AVX2 support; slice lengths are
            // asserted above.
            unsafe {
                pack_u32_to_u8_avx512f(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u8_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSE2) support; slice lengths are
            // asserted above.
            unsafe {
                pack_u32_to_u8_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u8_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u8_neon(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            pack_u32_to_u8_wasm128(src, &mut words[..needed]);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    pack_u32_to_u8_scalar(src, &mut words[..needed]);
}

/// Packs `u16` values into 4-bit nibbles in `words` (16 entries per `u64`, low nibble first,
/// truncating each input with `& 0xF`).
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(16)`.
#[inline]
pub fn pack_u16_to_u4(src: &[u16], words: &mut [u64]) {
    pack_u16_to_u4_with_isa(src, words, Isa::detect());
}

/// Packs `u16` values into 4-bit nibbles in `words` using the requested `isa`.
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(16)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn pack_u16_to_u4_with_isa(src: &[u16], words: &mut [u64], isa: Isa) {
    let needed = src.len().div_ceil(16);
    assert!(
        words.len() >= needed,
        "pack_u16_to_u4: words.len() ({}) < required ({needed})",
        words.len()
    );
    if src.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support; slice lengths are asserted
            // above.
            unsafe {
                pack_u16_to_u4_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u4_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support; slice lengths are
            // asserted above.
            unsafe {
                pack_u16_to_u4_sse41(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u4_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u4_neon(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            pack_u16_to_u4_wasm128(src, &mut words[..needed]);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    pack_u16_to_u4_scalar(src, &mut words[..needed]);
}

/// Packs `u16` values into 8-bit bytes in `words` (8 entries per `u64`, low byte first,
/// truncating each input with `& 0xFF`).
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(8)`.
#[inline]
pub fn pack_u16_to_u8(src: &[u16], words: &mut [u64]) {
    pack_u16_to_u8_with_isa(src, words, Isa::detect());
}

/// Packs `u16` values into 8-bit bytes in `words` using the requested `isa`.
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(8)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn pack_u16_to_u8_with_isa(src: &[u16], words: &mut [u64], isa: Isa) {
    let needed = src.len().div_ceil(8);
    assert!(
        words.len() >= needed,
        "pack_u16_to_u8: words.len() ({}) < required ({needed})",
        words.len()
    );
    if src.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support; slice lengths are asserted
            // above.
            unsafe {
                pack_u16_to_u8_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u8_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSE2) support; slice lengths are
            // asserted above.
            unsafe {
                pack_u16_to_u8_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u8_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u8_neon(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            pack_u16_to_u8_wasm128(src, &mut words[..needed]);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    pack_u16_to_u8_scalar(src, &mut words[..needed]);
}

/// Remaps every 4-bit nibble `n` in `words` to `remap[n] & 0xF`, writing packed results directly
/// into `out[..words.len()]` in a single pass without unpacking to a wider buffer.
///
/// Dispatches via [`Isa::detect()`] (honoring `HORIZON_SIMD`); `Avx512F` uses the 256-bit AVX2
/// `vpshufb` kernel (since 512-bit `vpshufb` requires AVX-512BW) and `Sse2` falls back to the
/// 256-byte SWAR LUT (since `pshufb` requires SSSE3/SSE4.1).
///
/// # Panics
/// Panics if `out.len() < words.len()`.
#[inline]
pub fn remap_u4_words(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    remap_u4_words_with_isa(words, remap, out, Isa::detect());
}

/// Remaps every 4-bit nibble `n` in `words` to `remap[n] & 0xF` into `out[..words.len()]` using
/// the requested `isa` (`Sse2` falls back to the scalar SWAR LUT).
///
/// # Panics
/// Panics if `out.len() < words.len()`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn remap_u4_words_with_isa(words: &[u64], remap: &[u8; 16], out: &mut [u64], isa: Isa) {
    assert!(
        out.len() >= words.len(),
        "remap_u4_words: out.len() ({}) < words.len() ({})",
        out.len(),
        words.len()
    );
    if words.is_empty() {
        return;
    }
    let out = &mut out[..words.len()];

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support; `out.len() == words.len()`.
            unsafe {
                remap_u4_words_avx2(words, remap, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; `out.len() == words.len()`.
            unsafe {
                remap_u4_words_avx2(words, remap, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3 `pshufb`) support;
            // `out.len() == words.len()`.
            unsafe {
                remap_u4_words_sse41(words, remap, out);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; `out.len() == words.len()`.
            unsafe {
                remap_u4_words_neon(words, remap, out);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            remap_u4_words_wasm128(words, remap, out);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    remap_u4_words_scalar(words, remap, out);
}

/// Remaps every 4-bit nibble `n` in `words` in place to `remap[n] & 0xF` in a single pass without
/// allocating or unpacking (`Sse2` falls back to the scalar SWAR LUT).
#[inline]
pub fn remap_u4_words_in_place(words: &mut [u64], remap: &[u8; 16]) {
    remap_u4_words_in_place_with_isa(words, remap, Isa::detect());
}

/// Remaps every 4-bit nibble `n` in `words` in place to `remap[n] & 0xF` using the requested `isa`
/// (`Sse2` falls back to the scalar SWAR LUT).
#[inline]
#[allow(clippy::match_single_binding)]
pub fn remap_u4_words_in_place_with_isa(words: &mut [u64], remap: &[u8; 16], isa: Isa) {
    if words.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support.
            unsafe {
                remap_u4_words_in_place_avx2(words, remap);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support.
            unsafe {
                remap_u4_words_in_place_avx2(words, remap);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3 `pshufb`) support.
            unsafe {
                remap_u4_words_in_place_sse41(words, remap);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support.
            unsafe {
                remap_u4_words_in_place_neon(words, remap);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            remap_u4_words_in_place_wasm128(words, remap);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    remap_u4_words_in_place_scalar(words, remap);
}

/// Counts how many 4-bit nibbles across `words` satisfy `mask16[nibble] != 0` (saturating at
/// `u32::MAX` if `words.len() * 16 > u32::MAX`).
///
/// Uses hardware `vpshufb`+`vpsadbw` / `pshufb`+`psadbw` / NEON `vqtbl1q_u8`+`vaddlvq_u8` /
/// SWAR multiply-shift with **zero `popcnt` or `lzcnt`** instructions.
#[inline]
pub fn count_u4_mask(words: &[u64], mask16: &[u8; 16]) -> u32 {
    count_u4_mask_with_isa(words, mask16, Isa::detect())
}

/// Counts how many 4-bit nibbles across `words` satisfy `mask16[nibble] != 0` using the requested
/// `isa` (saturating at `u32::MAX` if `words.len() * 16 > u32::MAX`).
#[inline]
#[allow(clippy::match_single_binding)]
pub fn count_u4_mask_with_isa(words: &[u64], mask16: &[u8; 16], isa: Isa) -> u32 {
    if words.is_empty() {
        return 0;
    }
    // The backends count exactly in `u32`: split longer inputs and saturate the sum.
    const MAX_WORDS: usize = (u32::MAX / 16) as usize;
    if words.len() > MAX_WORDS {
        return words.chunks(MAX_WORDS).fold(0, |total: u32, chunk| {
            total.saturating_add(count_u4_mask_with_isa(chunk, mask16, isa))
        });
    }
    let mut lut = [0u8; 16];
    let mut active = 0u32;
    for i in 0..16 {
        let bit = u8::from(mask16[i] != 0);
        lut[i] = bit;
        active += u32::from(bit);
    }
    if active == 0 {
        return 0;
    }
    if active == 16 {
        return words.len().saturating_mul(16).min(u32::MAX as usize) as u32;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support.
            return unsafe { count_u4_mask_avx2(words, &lut) };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support.
            return unsafe { count_u4_mask_avx2(words, &lut) };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3 `pshufb`) support.
            return unsafe { count_u4_mask_sse41(words, &lut) };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support.
            return unsafe { count_u4_mask_sse2(words, &lut, active) };
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support.
            return unsafe { count_u4_mask_neon(words, &lut) };
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            return count_u4_mask_wasm128(words, &lut);
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    count_u4_mask_scalar(words, &lut, active)
}

// ============================================================================
// Scalar SWAR Reference Implementations
// ============================================================================

#[inline(never)]
fn pack_u32_to_u4_scalar(src: &[u32], words: &mut [u64]) {
    let (chunks, tail) = src.as_chunks::<16>();
    for (word, chunk) in words.iter_mut().zip(chunks) {
        *word = Swar4x16::pack_u32(chunk).to_raw();
    }
    if !tail.is_empty() {
        let mut w = 0u64;
        for (i, &v) in tail.iter().enumerate() {
            w |= u64::from(v & 0xF) << (i * 4);
        }
        words[chunks.len()] = w;
    }
}

#[inline(never)]
fn pack_u32_to_u8_scalar(src: &[u32], words: &mut [u64]) {
    let (chunks, tail) = src.as_chunks::<8>();
    for (word, chunk) in words.iter_mut().zip(chunks) {
        *word = Swar8x8::pack_u32(chunk).to_raw();
    }
    if !tail.is_empty() {
        let mut w = 0u64;
        for (i, &v) in tail.iter().enumerate() {
            w |= u64::from(v & 0xFF) << (i * 8);
        }
        words[chunks.len()] = w;
    }
}

#[inline(never)]
fn pack_u16_to_u4_scalar(src: &[u16], words: &mut [u64]) {
    let (chunks, tail) = src.as_chunks::<16>();
    for (word, chunk) in words.iter_mut().zip(chunks) {
        *word = Swar4x16::pack_u16(chunk).to_raw();
    }
    if !tail.is_empty() {
        let mut w = 0u64;
        for (i, &v) in tail.iter().enumerate() {
            w |= u64::from(v & 0xF) << (i * 4);
        }
        words[chunks.len()] = w;
    }
}

#[inline(never)]
fn pack_u16_to_u8_scalar(src: &[u16], words: &mut [u64]) {
    let (chunks, tail) = src.as_chunks::<8>();
    for (word, chunk) in words.iter_mut().zip(chunks) {
        *word = Swar8x8::pack_u16(chunk).to_raw();
    }
    if !tail.is_empty() {
        let mut w = 0u64;
        for (i, &v) in tail.iter().enumerate() {
            w |= u64::from(v & 0xFF) << (i * 8);
        }
        words[chunks.len()] = w;
    }
}

#[inline]
fn build_remap_lut256(remap: &[u8; 16]) -> [u8; 256] {
    let mut lut = [0u8; 256];
    for hi in 0..16 {
        let h = (remap[hi] & 0xF) << 4;
        for lo in 0..16 {
            lut[(hi << 4) | lo] = h | (remap[lo] & 0xF);
        }
    }
    lut
}

#[inline(never)]
fn remap_u4_words_scalar(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    if words.len() < 32 {
        for (&w, dst) in words.iter().zip(out.iter_mut()) {
            *dst = Swar4x16::from_raw(w).remap(remap).to_raw();
        }
        return;
    }
    let lut = build_remap_lut256(remap);
    for (&w, dst) in words.iter().zip(out.iter_mut()) {
        let b = w.to_le_bytes();
        *dst = u64::from_le_bytes([
            lut[usize::from(b[0])],
            lut[usize::from(b[1])],
            lut[usize::from(b[2])],
            lut[usize::from(b[3])],
            lut[usize::from(b[4])],
            lut[usize::from(b[5])],
            lut[usize::from(b[6])],
            lut[usize::from(b[7])],
        ]);
    }
}

#[inline(never)]
fn remap_u4_words_in_place_scalar(words: &mut [u64], remap: &[u8; 16]) {
    if words.len() < 32 {
        for w in words.iter_mut() {
            *w = Swar4x16::from_raw(*w).remap(remap).to_raw();
        }
        return;
    }
    let lut = build_remap_lut256(remap);
    for w in words.iter_mut() {
        let b = w.to_le_bytes();
        *w = u64::from_le_bytes([
            lut[usize::from(b[0])],
            lut[usize::from(b[1])],
            lut[usize::from(b[2])],
            lut[usize::from(b[3])],
            lut[usize::from(b[4])],
            lut[usize::from(b[5])],
            lut[usize::from(b[6])],
            lut[usize::from(b[7])],
        ]);
    }
}

#[inline(never)]
fn count_u4_mask_scalar_tail(words: &[u64], lut: &[u8; 16]) -> u32 {
    let mut total = 0u32;
    for &word in words {
        let mut w = word;
        for _ in 0..16 {
            total += u32::from(lut[(w & 0xF) as usize]);
            w >>= 4;
        }
    }
    total
}

#[inline]
fn count_u4_mask_scalar(words: &[u64], lut: &[u8; 16], active: u32) -> u32 {
    // Fast SWAR path for 1-active or 15-active masks (e.g. counting air or non-air blocks).
    if active == 1 || active == 15 {
        let want = u8::from(active == 1);
        let target = lut.iter().position(|&v| v == want).unwrap() as u8;
        let mut matched = 0u64;
        for &w in words {
            matched += u64::from(Swar4x16::from_raw(w).eq_nibble(target).count_set());
        }
        return if active == 1 {
            matched as u32
        } else {
            ((words.len() as u64) * 16 - matched) as u32
        };
    }
    if words.len() < 32 {
        return count_u4_mask_scalar_tail(words, lut);
    }
    let mut lut256 = [0u8; 256];
    for hi in 0..16 {
        for lo in 0..16 {
            lut256[(hi << 4) | lo] = lut[lo] + lut[hi];
        }
    }
    let mut total = 0u32;
    for &w in words {
        let b = w.to_le_bytes();
        total += u32::from(lut256[usize::from(b[0])])
            + u32::from(lut256[usize::from(b[1])])
            + u32::from(lut256[usize::from(b[2])])
            + u32::from(lut256[usize::from(b[3])])
            + u32::from(lut256[usize::from(b[4])])
            + u32::from(lut256[usize::from(b[5])])
            + u32::from(lut256[usize::from(b[6])])
            + u32::from(lut256[usize::from(b[7])]);
    }
    total
}

#[inline(always)]
#[cfg(target_endian = "little")]
#[cfg(any(
    target_arch = "x86",
    target_arch = "x86_64",
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
fn split_remap_tables(remap: &[u8; 16]) -> ([u8; 16], [u8; 16]) {
    let mut lo = [0u8; 16];
    let mut hi = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        let v = remap[i] & 0xF;
        lo[i] = v;
        hi[i] = v << 4;
        i += 1;
    }
    (lo, hi)
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_u32_src(len: usize, seed: u64, with_high_bits: bool) -> Vec<u32> {
        let mut out = Vec::with_capacity(len);
        let mut s = seed;
        for _ in 0..len {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let v = (s >> 32) as u32;
            out.push(if with_high_bits { v } else { v & 0xFF });
        }
        out
    }

    #[test]
    fn pack_u32_to_u4_all_isas_bit_exact_and_truncates_high_bits() {
        let lengths = [
            0usize, 1, 2, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 4096,
        ];
        for with_high_bits in [false, true] {
            for &len in &lengths {
                let src = make_u32_src(len, 0x1234_5678_9ABC_DEF0 ^ len as u64, with_high_bits);
                let wlen = len.div_ceil(16);
                // Pre-fill with sentinel bits + extra trailing slot to verify unused upper bits
                // in the final partial word are zeroed and extra trailing words are untouched.
                let mut expected = vec![u64::MAX; wlen + 1];
                pack_u32_to_u4_with_isa(&src, &mut expected, Isa::Scalar);
                assert_eq!(expected[wlen], u64::MAX);

                for isa in Isa::supported_list() {
                    let mut got = vec![u64::MAX; wlen + 1];
                    pack_u32_to_u4_with_isa(&src, &mut got, isa);
                    assert_eq!(
                        got, expected,
                        "pack_u32_to_u4 mismatch on {isa:?} len={len} high_bits={with_high_bits}"
                    );
                }
            }
        }
    }

    #[test]
    fn pack_u32_to_u8_all_isas_bit_exact_and_truncates_high_bits() {
        let lengths = [
            0usize, 1, 2, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 129, 4096,
        ];
        for with_high_bits in [false, true] {
            for &len in &lengths {
                let src = make_u32_src(len, 0xCAFE_BABE_1234_5678 ^ len as u64, with_high_bits);
                let wlen = len.div_ceil(8);
                let mut expected = vec![u64::MAX; wlen + 1];
                pack_u32_to_u8_with_isa(&src, &mut expected, Isa::Scalar);
                assert_eq!(expected[wlen], u64::MAX);

                for isa in Isa::supported_list() {
                    let mut got = vec![u64::MAX; wlen + 1];
                    pack_u32_to_u8_with_isa(&src, &mut got, isa);
                    assert_eq!(
                        got, expected,
                        "pack_u32_to_u8 mismatch on {isa:?} len={len} high_bits={with_high_bits}"
                    );
                }
            }
        }
    }

    #[test]
    fn pack_u16_variants_all_isas_bit_exact_and_truncates_high_bits() {
        let lengths = [0usize, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 4096];
        for &len in &lengths {
            let src: Vec<u16> = make_u32_src(len, 0xABCD_0123_4567_89EF ^ len as u64, true)
                .into_iter()
                .map(|v| v as u16)
                .collect();

            let w4 = len.div_ceil(16);
            let mut exp4 = vec![u64::MAX; w4 + 1];
            pack_u16_to_u4_with_isa(&src, &mut exp4, Isa::Scalar);
            for isa in Isa::supported_list() {
                let mut got4 = vec![u64::MAX; w4 + 1];
                pack_u16_to_u4_with_isa(&src, &mut got4, isa);
                assert_eq!(got4, exp4, "pack_u16_to_u4 mismatch on {isa:?} len={len}");
            }

            let w8 = len.div_ceil(8);
            let mut exp8 = vec![u64::MAX; w8 + 1];
            pack_u16_to_u8_with_isa(&src, &mut exp8, Isa::Scalar);
            for isa in Isa::supported_list() {
                let mut got8 = vec![u64::MAX; w8 + 1];
                pack_u16_to_u8_with_isa(&src, &mut got8, isa);
                assert_eq!(got8, exp8, "pack_u16_to_u8 mismatch on {isa:?} len={len}");
            }
        }
    }

    #[test]
    fn remap_u4_words_all_isas_bit_exact_and_truncates_remap_high_bits() {
        let word_lens = [0usize, 1, 2, 3, 4, 5, 7, 31, 32, 33, 255, 256, 257];
        // Include high bits above 0xF in remap entries to verify masking parity.
        let remap: [u8; 16] = [
            0xF3, 0x10, 0xA4, 0x0F, 0x89, 0x22, 0xC6, 0x55, 0xE0, 0x78, 0x97, 0x3B, 0x4E, 0xDA,
            0x6D, 0xBC,
        ];
        for &wlen in &word_lens {
            let mut s = 0x517C_C1B7_2722_0A95u64 ^ wlen as u64;
            let words: Vec<u64> = (0..wlen)
                .map(|_| {
                    s = s
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    s
                })
                .collect();
            let mut expected = vec![u64::MAX; wlen + 1];
            remap_u4_words_with_isa(&words, &remap, &mut expected, Isa::Scalar);
            assert_eq!(expected[wlen], u64::MAX);

            for isa in Isa::supported_list() {
                let mut got = vec![u64::MAX; wlen + 1];
                remap_u4_words_with_isa(&words, &remap, &mut got, isa);
                assert_eq!(
                    got, expected,
                    "remap_u4_words mismatch on {isa:?} wlen={wlen}"
                );

                let mut in_place = words.clone();
                remap_u4_words_in_place_with_isa(&mut in_place, &remap, isa);
                assert_eq!(
                    in_place,
                    expected[..wlen],
                    "remap_u4_words_in_place mismatch on {isa:?} wlen={wlen}"
                );
            }
        }
    }

    #[test]
    fn count_u4_mask_all_isas_bit_exact_including_multi_block_flush() {
        // Test beyond 120*4 = 480 words (600 words) to exercise multiple u8-accumulator flushes.
        let word_lens = [0usize, 1, 2, 3, 4, 5, 31, 32, 33, 256, 479, 480, 481, 600];
        let masks: [[u8; 16]; 7] = [
            [0; 16],                                             // 0 active
            [1; 16],                                             // 16 active
            [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],    // 1 active
            [0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],    // 15 active (non-air)
            [0, 0xFF, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], // 2 active (non-0/1 vals)
            [0xFF, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 2], // 14 active
            [0, 1, 0, 0xFF, 1, 0, 1, 1, 0, 2, 0, 1, 0, 0, 1, 1], // 8 active
        ];
        for &wlen in &word_lens {
            let mut s = 0x9E37_79B9_7F4A_7C15u64 ^ wlen as u64;
            let words: Vec<u64> = (0..wlen)
                .map(|_| {
                    s = s
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    s
                })
                .collect();
            for (mi, mask16) in masks.iter().enumerate() {
                let mut expected = 0u32;
                for &w in &words {
                    for slot in 0..16 {
                        if mask16[((w >> (slot * 4)) & 0xF) as usize] != 0 {
                            expected += 1;
                        }
                    }
                }
                for isa in Isa::supported_list() {
                    let got = count_u4_mask_with_isa(&words, mask16, isa);
                    assert_eq!(
                        got, expected,
                        "count_u4_mask mismatch on {isa:?} wlen={wlen} mask#{mi}"
                    );
                }
            }
        }
    }

    #[test]
    fn pack_and_remap_short_output_panics_on_every_isa() {
        for isa in Isa::supported_list() {
            assert!(
                std::panic::catch_unwind(|| {
                    let mut w = [0u64; 1];
                    pack_u32_to_u4_with_isa(&[0u32; 17], &mut w, isa);
                })
                .is_err(),
                "pack_u32_to_u4 must panic on short words ({isa:?})"
            );
            assert!(
                std::panic::catch_unwind(|| {
                    let mut w = [0u64; 1];
                    pack_u32_to_u8_with_isa(&[0u32; 9], &mut w, isa);
                })
                .is_err(),
                "pack_u32_to_u8 must panic on short words ({isa:?})"
            );
            assert!(
                std::panic::catch_unwind(|| {
                    let mut out = [0u64; 1];
                    remap_u4_words_with_isa(&[0u64; 2], &[0u8; 16], &mut out, isa);
                })
                .is_err(),
                "remap_u4_words must panic on short out ({isa:?})"
            );
        }
    }
}
