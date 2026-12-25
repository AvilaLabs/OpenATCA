//! The witness of a session served from two machines (shell, row w5-04): a program on a third machine
//! that says which of the two engines may serve the controllers' displays, so that two never both serve
//! when the link between them is cut. The rule is `rule`, and that of an engine is `seat`; neither reads
//! a clock or a file. `chair` is an engine's seat in the program of that engine.

#![forbid(unsafe_code)]

pub mod chair;
pub mod folder;
pub mod rule;
pub mod seat;
pub mod serve;
pub mod wire;
