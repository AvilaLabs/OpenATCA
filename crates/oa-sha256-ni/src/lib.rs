#![deny(unsafe_code)]
//! SHA-256 with the x86-64 SHA extensions (OA-SHA-005). Shell: it reads the CPU's features and
//! holds the process-wide choice of path. The hashing is `oa-sha256`'s, which offers this crate
//! its whole blocks through the `BlockCompressor` hook, so the digest is the same on either path.

// The one module that holds `unsafe` (RULESET A0); its header says what bounds it.
#[allow(unsafe_code)]
mod shani;

pub use crate::shani::{force_scalar, path, Path};
use oa_sha256::{Digest, Sha256};

/// A hasher on the fastest path the CPU has.
pub fn hasher() -> Sha256 {
    Sha256::with_compressor(shani::compress_blocks)
}

/// SHA-256 of `data` on the fastest path the CPU has.
pub fn sha256(data: &[u8]) -> Digest {
    let mut h = hasher();
    // A slice cannot exceed the message limit.
    let _ = h.update(data);
    h.finalize()
}
