#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-ifc: the link to a neighbouring facility, for flight plan transfer, handoff and point-out
//! (row w4-17, requirements OA-IFC-001 to OA-IFC-032). Class: core (RULESET B1, B7).
//!
//! * [`message`]: the messages and their fields, each field sourced or marked ([`fields`]).
//! * [`wire`]: the one canonical text form of a message, strict on the way in.
//! * [`link`]: the state of the link to one neighbour, the exchanges waiting for an answer with
//!   their time-outs and retries, and the counters, among them `coordination_peer_state_differs`.
//! * [`holding`]: the standing check of what each side holds of a flight.
//! * [`sim`]: a simulated neighbour that answers on a link, and the pipes between.
//! * [`notice`]: the words the controller reads when an exchange does not complete.
//!
//! The layer is built on the public parts of NAS-IC-21009205 Rev G (the NAM Common Coordination
//! ICD), whose handoff and point-out messages are the public ones closest in purpose to what an
//! ERAM or a STARS exchanges with its neighbour. No domestic message definition is public, so the
//! mnemonics, the wire form and every field marked UNSOURCED are ours, and the real definitions
//! are a hole (row x-08). Nothing here has met an ERAM or a STARS.
//!
//! A link is written as bytes and read back for a session's saved state.
//!
//! No function allocates but the writing of that state, none panics, and the same calls at the same times give the same
//! results.

// The width of `usize` is fixed by construction: no 32-bit build of the core (B10).
#[cfg(not(target_pointer_width = "64"))]
compile_error!("the core crates support 64-bit targets only, so that usize is 64 bits everywhere");

pub mod fields;
pub mod holding;
pub mod link;
pub mod message;
pub mod notice;
pub mod sim;
mod state;
pub mod wire;

pub use holding::{agree, STATE_EVERY_MS, TELL_AFTER_MS, TELL_AGAIN_MS};
pub use link::{
    frame, Answer, AnswerError, Event, FailCause, Link, LinkConfig, LinkCounters, LinkState,
    LossCause, Outbox, Reply, SendError, ALIVE_IDLE_MS, ALIVE_MISSES, ALIVE_REPLY_MS,
    DETECT_BOUND_MS, INBOUND_CAP, OPEN_RETRY_MS, OPEN_TRIES, OUT_EVENTS, OUT_MESSAGES, PENDING_CAP,
    PLAN_REPLY_MS, POINT_OUT_REPLY_MS, REOPEN_MS, RETRIES, TRANSFER_REPLY_MS,
};
pub use message::{
    generation, session_of, AckState, Body, FlightId, Generation, HandoffId, Header, Held, Holder,
    Kind, Message, Offer, Place, RejectReason, Route, Sector, Target, Unit, NO_SECTOR,
};
pub use wire::{decode, encode, peek_header, WireError, WIRE_MAX};
