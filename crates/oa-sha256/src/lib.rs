#![forbid(unsafe_code)]
//! oa-sha256: SHA-256 per FIPS 180-4, used for content identity of snapshots and raw downloads
//! (A8). Class `split` (B7): the hasher is core (`core::sha256`, pure); reading from a
//! [`std::io::Read`] (`shell::io`, which owns [`Sha256Error`]) and the `String` form of hex
//! text (`shell::hex`) are shell; core writes hex into caller storage ([`to_hex_into`]). The
//! core's own error is [`MessageTooLong`], converted by `From`.

// B10: 64-bit native targets and the audited wasm32-unknown-unknown target are supported.
#[cfg(not(any(
    target_pointer_width = "64",
    all(
        target_arch = "wasm32",
        target_pointer_width = "32",
        target_os = "unknown",
        target_vendor = "unknown"
    )
)))]
compile_error!(
    "this crate supports 64-bit targets and the audited wasm32-unknown-unknown target only"
);

pub mod core;
pub mod shell;

pub use crate::core::hex::{hex_byte, to_hex_into, Hex};
pub use crate::core::sha256::{
    sha256, BlockCompressor, Digest, MessageTooLong, Sha256, BLOCK_LEN, DIGEST_LEN,
    MAX_MESSAGE_BYTES, ROUND_CONSTANTS,
};
pub use crate::shell::hex::to_hex;
pub use crate::shell::io::{sha256_reader, Sha256Error, READ_CHUNK_LEN};
