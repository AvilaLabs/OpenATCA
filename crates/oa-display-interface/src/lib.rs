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
mod report;
mod silence;
mod switch;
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
pub use report::{
    check_report, decode_report, decode_report_into, encode_report, PresentationReport,
    ReportAural, ReportError, ReportItem, ReportLeftOut, ReportOrder, ReportRow, ReportText,
    AURAL_NOT_SHOWN, AURAL_SHOWN, ITEM_ALERT, ITEM_STATUS, LEFT_OUT_AURAL, OUTCOME_NOT_PRESENTED,
    OUTCOME_PRESENTED, REASONS, REASON_HIDDEN_ALLOWED, REASON_LIST_FULL, REASON_NONE,
    REASON_NOT_DRAWN, REASON_OFF_AREA, REPORT_AURAL_LEN, REPORT_AURAL_MAX, REPORT_HEADER_LEN,
    REPORT_ITEMS_MAX, REPORT_ITEM_LEN, REPORT_LEFT_OUT_LEN, REPORT_LEFT_OUT_MAX, REPORT_MAGIC,
    REPORT_MAJOR, REPORT_MAX_LEN, REPORT_MINOR, REPORT_MINOR_AURAL, REPORT_MINOR_LEFT_OUT,
    REPORT_MINOR_STRIP_ONLY, REPORT_MINOR_TEXT, REPORT_ROWS_MAX, REPORT_ROW_LEN,
    REPORT_SINGLE_AIRCRAFT_FIRST, REPORT_STRIP_ONLY_LEN, REPORT_TEXT_LEN, ROW_LIST_CONFLICT,
    ROW_LIST_TERRAIN, TEXT_FLOOR_OTHER_TENTHS, TEXT_FLOOR_QUICK_TENTHS, URGENCIES, URGENCY_STATUS,
};
pub use silence::{
    silence_is_new, silence_limit_ns, silence_of, silence_take, silence_take_frame,
    silence_take_late, silence_words, Silence, SilenceWatch, SILENCE_ENTRY_MSG,
    SILENCE_ENTRY_WORDS, SILENCE_LIMIT_MAX_NS, SILENCE_MSG, SILENCE_NO_FRAME_MSG,
    SILENCE_NO_FRAME_WORDS, SILENCE_SHOW_WITHIN_NS,
};
pub use switch::{
    switch_take, Switch, SwitchEntries, SwitchWatch, SWITCH_ANSWERS_NS, SWITCH_NOT_MADE_MSG,
    SWITCH_NOT_MADE_WORDS, SWITCH_STEP,
};
pub use text::{Text, TEXT_MAX};
pub use wire::{HEADER_LEN, MAGIC, MAX_FRAME_BYTES, SECTION_HEADER_LEN};
