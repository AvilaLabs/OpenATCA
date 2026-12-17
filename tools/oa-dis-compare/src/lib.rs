//! The comparator and the takeover drill of the dissimilar thread (row w5-01, OA-DIS-013 to
//! OA-DIS-020). It reads the session's record files and the simple thread's output stream while both
//! are written. The simple thread (`dissimilar/`) is not linked: its output is read as text.
#![forbid(unsafe_code)]

pub mod args;
pub mod compare;
pub mod drill;
pub mod live;
pub mod main_tail;
pub mod simple_tail;
pub mod stream_pair;
