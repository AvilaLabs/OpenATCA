#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-display-interface: the presentation frame the engine publishes once per update, its encoder
//! and its decoder (row w2-73, `docs/design/DISPLAY_INTERFACE.md`). Class: shell (it names oa-sha256, a split crate, which a core crate may not).
//!
//! The frame is a versioned binary format written here and nowhere else: little-endian, a header
//! with a magic, the interface version and a digest of the whole frame, then length-prefixed
//! sections, each with a tag and a required flag. [`decode`] refuses a malformed frame by a named
//! reason ([`DecodeError::reason`]); skips a section of an unknown tag that is not required; and
//! answers [`DecodeError::InterfaceVersionNotSupported`] for one that is. The format, byte by
//! byte, is in `docs/interface/PRESENTATION_FRAME.md`, which an outside display is built from.
//!
//! The engine decides order, grade, marks and status ranking; this crate carries the answer and
//! decides nothing. Nothing here reads a file, a clock or a socket, and nothing panics on input.

extern crate alloc;

mod decode;
mod encode;
mod entry;
mod frame;
mod text;
mod wire;

pub use decode::{
    decode, decode_into, decode_into_encoded, DecodeError, DecodeInfo, VersionReason,
};
pub use encode::{encode, frame_digest, EncodeError};
pub use entry::{
    check as check_request, decode_request, encode_request, kind as request_kind, previewable,
    schema as request_schema, Arg, ArgKind, EntryDecodeError, EntryEncodeError, EntryRequest,
    Schema, FLAG_PREVIEW, REQUEST_HEADER_LEN, REQUEST_MAGIC, REQUEST_MAJOR, REQUEST_MAX_ARGS,
    REQUEST_MAX_LEN, REQUEST_MINOR, REQUEST_TEXT_MAX,
};
pub use frame::*;
pub use text::{Text, TEXT_MAX};
pub use wire::{HEADER_LEN, MAGIC, SECTION_HEADER_LEN};
