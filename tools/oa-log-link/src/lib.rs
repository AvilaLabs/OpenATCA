//! The log of a session served from two machines, over a link (OA-REG-151): the sender ([`send`]) beside
//! the live session and the keeper ([`keep`]) beside the standby. Shell.
#![forbid(unsafe_code)]

pub mod keep;
pub mod names;
pub mod send;
pub mod wire;
