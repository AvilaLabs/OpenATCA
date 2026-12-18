//! Core (pure, B1, B7): the Merkle tree, the note format and the comparison rules. No I/O, no
//! clock, no randomness.

pub mod compare;
pub mod merkle;
pub mod note;
pub mod window;
