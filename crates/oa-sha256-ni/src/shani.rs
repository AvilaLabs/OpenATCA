//! The SHA-NI rounds of SHA-256, the only code in this crate that is `unsafe`.
//!
//! Why it exists: the console hashes every frame it draws, and at 3840x2160 that is 33 MB per
//! digest, which the scalar rounds do in about 130 ms and the SHA extensions in about a fifth of
//! that (OA-REG-089, the 4K response time). Bitcoin Core keeps hardware paths beside its scalar one
//! in the same way.
//!
//! What bounds it:
//! - The output is the same bytes as the scalar rounds. `tests/accelerated.rs` and the
//!   `sha256-paths` fuzz target compare the two on every length 0 to 1,100, random buffers up to
//!   40 MB and the NIST vectors, so a difference fails CI.
//! - The path runs only when the CPU reports `sha`, `sse2`, `ssse3` and `sse4.1` (CPUID), checked
//!   once and kept. Without them, on any other architecture, or after [`force_scalar`], the scalar
//!   rounds run.
//! - The unsafe blocks are the call into the feature-gated function and the unaligned loads and
//!   stores through pointers made from slices of exactly the length read or written. Every block
//!   has its `SAFETY` comment, and `unsafe_op_in_unsafe_fn` is denied so none is implicit.
//! - Nothing else holds unsafe: `oa-sha256` stays `forbid(unsafe_code)` and `oa-math` is untouched.

#![deny(unsafe_op_in_unsafe_fn)]

use core::sync::atomic::{AtomicU8, Ordering};

const UNDECIDED: u8 = 0;
const SCALAR: u8 = 1;
const SHA_NI: u8 = 2;

static PATH: AtomicU8 = AtomicU8::new(UNDECIDED);

/// Which rounds hash a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path {
    /// The portable rounds.
    Scalar,
    /// The x86-64 SHA extensions.
    ShaNi,
}

impl Path {
    /// The name written on a start line.
    pub const fn name(self) -> &'static str {
        match self {
            Path::Scalar => "scalar",
            Path::ShaNi => "sha-ni",
        }
    }
}

#[cfg(target_arch = "x86_64")]
fn detect() -> u8 {
    // `is_x86_feature_detected!` reads CPUID (leaf 7 for `sha`, leaf 1 for the others).
    if std::arch::is_x86_feature_detected!("sha")
        && std::arch::is_x86_feature_detected!("sse2")
        && std::arch::is_x86_feature_detected!("ssse3")
        && std::arch::is_x86_feature_detected!("sse4.1")
    {
        SHA_NI
    } else {
        SCALAR
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn detect() -> u8 {
    SCALAR
}

/// The path in use, deciding it from the CPU on the first call.
pub fn path() -> Path {
    let mut mode = PATH.load(Ordering::Relaxed);
    if mode == UNDECIDED {
        mode = detect();
        // A concurrent `force_scalar` wins over detection.
        let _ = PATH.compare_exchange(UNDECIDED, mode, Ordering::Relaxed, Ordering::Relaxed);
        mode = PATH.load(Ordering::Relaxed);
    }
    if mode == SHA_NI {
        Path::ShaNi
    } else {
        Path::Scalar
    }
}

/// Uses the scalar rounds from now on, for evidence runs that compare the two paths.
pub fn force_scalar() {
    PATH.store(SCALAR, Ordering::Relaxed);
}

/// Runs `blocks` (whole 64-byte blocks) through the chaining state `h` with the SHA extensions.
/// False, with `h` untouched, when the path is not in use.
#[cfg(target_arch = "x86_64")]
pub(crate) fn compress_blocks(h: &mut [u32; 8], blocks: &[[u8; 64]]) -> bool {
    if path() != Path::ShaNi {
        return false;
    }
    // SAFETY: `path()` returned `ShaNi`, which is only set after CPUID reported `sha`, `sse2`,
    // `ssse3` and `sse4.1`, the features `compress_sha_ni` is compiled for, so calling it from
    // code compiled without them is sound.
    unsafe { compress_sha_ni(h, blocks) };
    true
}

#[cfg(not(target_arch = "x86_64"))]
pub(crate) fn compress_blocks(_h: &mut [u32; 8], _blocks: &[[u8; 64]]) -> bool {
    false
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sha,sse2,ssse3,sse4.1")]
// E3: `w` is `[__m128i; 16]` and every index is below 16 by the loop bounds (`i - 4` to `i`, and
// `i` from 4 to 15).
#[allow(clippy::indexing_slicing)]
fn compress_sha_ni(h: &mut [u32; 8], blocks: &[[u8; 64]]) {
    use core::arch::x86_64::{
        __m128i, _mm_add_epi32, _mm_alignr_epi8, _mm_blend_epi16, _mm_loadu_si128, _mm_set_epi64x,
        _mm_sha256msg1_epu32, _mm_sha256msg2_epu32, _mm_sha256rnds2_epu32, _mm_shuffle_epi32,
        _mm_shuffle_epi8, _mm_storeu_si128,
    };
    use oa_sha256::ROUND_CONSTANTS as K;

    // Byte order of each message word (big endian) within a 16-byte load.
    let mask = _mm_set_epi64x(0x0c0d_0e0f_0809_0a0b, 0x0405_0607_0001_0203);
    let lo = h.as_mut_ptr().cast::<__m128i>();
    // SAFETY: `h` is eight `u32`, 32 bytes, so the pointer one 16-byte vector on (four words) is
    // inside the same array. Needs no CPU feature.
    let hi = unsafe { h.as_mut_ptr().add(4).cast::<__m128i>() };
    // SAFETY: SSE2 `loadu` (this function is compiled for it) reads 16 bytes at `lo`, the first
    // half of `h`; it needs no alignment.
    let dcba = unsafe { _mm_loadu_si128(lo) };
    // SAFETY: SSE2 `loadu` reads 16 bytes at `hi`, the second half of `h`; no alignment needed.
    let efgh = unsafe { _mm_loadu_si128(hi) };
    let cdab = _mm_shuffle_epi32(dcba, 0xB1);
    let efgh = _mm_shuffle_epi32(efgh, 0x1B);
    let mut abef = _mm_alignr_epi8(cdab, efgh, 8);
    let mut cdgh = _mm_blend_epi16(efgh, cdab, 0xF0);

    for block in blocks {
        let (abef_save, cdgh_save) = (abef, cdgh);
        let data = block.as_ptr().cast::<__m128i>();
        let mut w = [mask; 16];
        for (i, word) in w.iter_mut().take(4).enumerate() {
            // SAFETY: SSE2 `loadu` reads 16 bytes at vector `i` (below 4) of a 64-byte block, so
            // the read ends inside it; no alignment needed. `add(i)` stays in the block likewise.
            let loaded = unsafe { _mm_loadu_si128(data.add(i)) };
            *word = _mm_shuffle_epi8(loaded, mask);
        }
        for i in 4..16 {
            let (v0, v1, v2, v3) = (w[i - 4], w[i - 3], w[i - 2], w[i - 1]);
            let t = _mm_add_epi32(_mm_sha256msg1_epu32(v0, v1), _mm_alignr_epi8(v3, v2, 4));
            w[i] = _mm_sha256msg2_epu32(t, v3);
        }
        for (i, word) in w.iter().enumerate() {
            // SAFETY: SSE2 `loadu` reads 16 bytes at word 4*i of `K`, which has 64 words and `i`
            // is below 16, so the read ends inside it; no alignment needed.
            let k = unsafe { _mm_loadu_si128(K.as_ptr().add(4 * i).cast::<__m128i>()) };
            let t1 = _mm_add_epi32(*word, k);
            cdgh = _mm_sha256rnds2_epu32(cdgh, abef, t1);
            abef = _mm_sha256rnds2_epu32(abef, cdgh, _mm_shuffle_epi32(t1, 0x0E));
        }
        abef = _mm_add_epi32(abef, abef_save);
        cdgh = _mm_add_epi32(cdgh, cdgh_save);
    }

    let feba = _mm_shuffle_epi32(abef, 0x1B);
    let dchg = _mm_shuffle_epi32(cdgh, 0xB1);
    // SAFETY: SSE2 `storeu` writes 16 bytes at `lo`, the first half of `h`; no alignment needed.
    unsafe { _mm_storeu_si128(lo, _mm_blend_epi16(feba, dchg, 0xF0)) };
    // SAFETY: SSE2 `storeu` writes 16 bytes at `hi`, the second half of `h`; no alignment needed.
    unsafe { _mm_storeu_si128(hi, _mm_alignr_epi8(dchg, feba, 8)) };
}
