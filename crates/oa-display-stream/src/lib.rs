#![forbid(unsafe_code)]
//! oa-display-stream: the local stream transport of the display interface (row w2-73, step 6,
//! OA-DIF-023 to OA-DIF-027, `docs/interface/STREAM.md`). The engine serves presentation frames
//! to one or more displays over a Unix socket; frames go one way, and entry requests and
//! presentation reports come back. Each message is length prefixed, so a reader never guesses
//! where one ends.
//!
//! The engine never waits for a display. [`Server::publish`] puts the frame in a short queue for
//! each display that is connected and returns; a thread of its own for each display writes the
//! queue to the socket. A display that falls behind has its oldest queued frame dropped and
//! counted, and is told how many it missed with the next frame it receives. A display that
//! stops reading altogether is disconnected after the write timeout. Only that display is
//! affected.
//!
//! This crate uses std alone. A Unix socket is local to the machine and is protected by the
//! permissions of its path, and needs no port; the web demo's bridge (`bridge`) is the one place a
//! loopback TCP socket is used, because a browser can speak nothing else.

pub mod choose;
mod claim;
mod codec;
mod display;
mod polled;
mod server;
pub mod websocket;

pub use codec::{
    decode_silence, encode_silence, read_message, write_message, Kind, ReadError,
    DEFAULT_MAX_MESSAGE, HELLO_MAGIC, HELLO_VERSION,
};
pub use display::{serve_display, Client, FromEngine, Paths, StreamDisplay, CONNECT_EVERY};
pub use polled::{Came, Polled};
pub use server::{Config, DisplayStats, Incoming, IncomingKind, Look, Server};
