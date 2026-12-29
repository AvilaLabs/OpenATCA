#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-flight: the per-flight record of flight data processing (`docs/M4_DESIGN.md` sections 1 and
//! 2). Class: core (RULESET B1, B7).
//!
//! The record is built from operations a controller performs, not from one feed's messages: a
//! plan is set, departs, completes, is cancelled or dropped; an altitude is assigned, an interim
//! altitude given or cleared, one requested; a unit takes ownership; a handoff is initiated,
//! updated, accepted, retracted, fails or ends in taking control. A feed adapter (SFDPS is the
//! first, in `oa-flight-sfdps`) turns its messages into these operations, so a deployed system
//! that receives the controller entries directly feeds the same record.
//!
//! * One [`Flight`] per key: the GUFI where there is one, else the TFMS key (callsign,
//!   departure, arrival) (RULESET E7: a key part that is empty is no key). Each flight keeps one
//!   plan view per reporting centre, because each ERAM reports its own status for the national
//!   plan and the views interleave (a second centre's proposal arrives after the first one's
//!   activation).
//! * Every field the record holds is stamped with the time it last changed, the time it became
//!   available to us and the message it came from ([`Stamp`]). A value restated unchanged keeps
//!   its stamp.
//! * The lag: an operation is available at `max(seen, stamped + lag floor)` and never before an
//!   earlier operation was, so no function reads SFDPS as current before its time (UK-004). The
//!   driver feeds operations in the order they were seen.
//! * The aircraft type designator is a field of the record set by its own operation ([`OP_TYPE`]),
//!   never read from the callsign or the address; a flight with none states none.
//! * The beacon code assigned to a plan is a field of the record set by its own operation
//!   ([`OP_BEACON`]); the join of plans to tracks by code reads it (OA-FLT-083).
//! * A value the source sent malformed or unknown is not applied, and the value the record still
//!   holds is not left looking current: an [`OP_DOUBT`] sets that field's bit in
//!   [`Flight::doubt`], and the next valid value for the field clears it, or an [`OP_DOUBT`] with
//!   [`DOUBT_ENDS`] from whoever set it.
//! * An operation that does not fit the state, is out of date, or names a flight that is not
//!   there is refused, counted by operation and reason and listed ([`Refusal`]); nothing is
//!   applied quietly. A second plan for one flight, and one aircraft address or flight key claimed
//!   by two live flights, are listed as [`Conflict`]s. A flight leaves the table only through
//!   [`flights_remove`] or [`flights_sweep`], each of which writes a [`Removal`] first.
//! * A point-out between two positions is not part of the record: it never changes the owner,
//!   the handoff or a stamp. [`PointOutBook`] holds the open ones beside the table.
//! * Memory is fixed at [`flights_new`]: flights, three hash indexes and three bounded logs. A
//!   full table refuses new flights (it never evicts); a full log counts what it could not
//!   list; the counts stay exact.
//!
//! * [`flights_encode`], [`po_encode`] and [`bank_encode`] write the record as bytes, and
//!   their readers give it back.
//!
//! No function allocates after construction (the readers make the table they return and check it
//! with [`flights_check`]), none panics, and the same operations in the same
//! order give the same record bit for bit ([`flights_digest`], [`flights_check`] audits every
//! invariant).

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

extern crate alloc;

mod apply;
mod beacon;
mod feed;
mod index;
mod pointout;
mod state;
mod table;
pub mod trajectory;
mod types;

pub use apply::{flights_apply, flights_op_avail, op_new, type_designator_valid};
pub use beacon::{
    bank_assign, bank_check, bank_code_of, bank_held, bank_parse, bank_release, bank_size,
    bank_sync, bank_synthetic, code_is_discrete, code_is_reserved, BankError, BankRefusal,
    BankStats, CodeBank, CODE_MAX, MAX_RANGES, RESERVED_RANGES, SYNTHETIC_BANK,
};
pub use pointout::{
    po_approve, po_cancel, po_check, po_due, po_len, po_new, po_next_expired,
    po_next_expired_except, po_next_stale, po_next_stale_except, po_open, po_refuse, po_request,
    po_request_during, po_stale_reason, PoBasis, PoEnd, PoEvent, PoGround, PoRefusal, PoState,
    PoSubject, PoTransition, PointOut, PointOutBook, PO_CAPACITY, PO_TIMEOUT_MS,
};
pub use state::{
    bank_decode, bank_encode, cursor_decode, cursor_encode, evidence_decode, evidence_encode,
    flight_key_decode, flight_key_encode, flights_decode, flights_encode, po_decode, po_encode,
    route_key_decode, route_key_encode,
};
pub use table::{
    flight_get, flight_index_cells, flight_is_flying, flight_is_live, flight_key_index_cells,
    flights_check, flights_claiming_address, flights_digest, flights_len, flights_log_clear,
    flights_make_room, flights_new, flights_remove, flights_sharing_tfms, flights_sweep, view_of,
    Claimants,
};
pub use types::{
    key_gufi, key_tfms, Alt, Conflict, Flight, FlightConfig, FlightError, FlightKey, FlightStats,
    FlightTable, Op, Outcome, Refusal, Removal, Stamp, View, ALT_AT_FIX, ALT_BLOCK, ALT_MAX_FT,
    ALT_MIN_FT, ALT_NIL, ALT_NONE, ALT_SIMPLE, ALT_VFR, ALT_VFR_ON_TOP_PLUS, C_ADDRESS_TWICE,
    C_COUNT, C_PLAN_CHANGED, C_PLAN_REFILED, C_TFMS_KEY_TWICE, DOUBT_ALL, DOUBT_ASSIGNED,
    DOUBT_ENDS, DOUBT_HANDOFF, DOUBT_INTERIM, DOUBT_OWNER, DOUBT_REQUESTED, DOUBT_STATUS,
    FLIGHT_FREE, F_ADDRESS, F_ASSIGNED, F_BEACON, F_COUNT, F_HANDOFF, F_IDENTITY, F_INTERIM,
    F_LIVE, F_OWNER, F_REQUESTED, F_TYPE, HO_ACCEPTED, HO_NONE, HO_OFFERED, KEY_FREE, KEY_GUFI,
    KEY_TFMS, LIVE_STEP_MS, MAX_VIEWS, OP_ADDRESS, OP_ASSIGN, OP_BEACON, OP_CANCEL, OP_COMPLETE,
    OP_COUNT, OP_DEPART, OP_DOUBT, OP_DROP, OP_HO_ACCEPT, OP_HO_FAIL, OP_HO_FEED, OP_HO_INITIATE,
    OP_HO_RETRACT, OP_HO_TAKE, OP_HO_UPDATE, OP_IDENTITY, OP_INTERIM, OP_LIVE, OP_NAMES, OP_OWNER,
    OP_REQUEST, OP_SET_PLAN, OP_TYPE, REM_COUNT, REM_EXPLICIT, REM_RETIRED, REM_ROOM, REM_SILENT,
    RVSM_APPROVED, RVSM_NOT_APPROVED, RVSM_NOT_STATED, RVSM_UNKNOWN, R_BAD_KEY, R_BAD_TIME,
    R_BAD_TRANSITION, R_BAD_VALUE, R_COUNT, R_HANDOFF_PENDING, R_NAMES, R_NO_HANDOFF, R_NO_VIEW,
    R_SAME_STAMP_DIFFERENT, R_STALE, R_TABLE_FULL, R_TERMINAL, R_UNKNOWN_FLIGHT, R_VIEWS_FULL,
    ST_ACTIVE, ST_CANCELLED, ST_COMPLETED, ST_COUNT, ST_DEPARTED, ST_DROPPED, ST_NONE, ST_PROPOSED,
};
