//! The witness of a session served from two machines (shell, row w5-04): a program on a third machine
//! that says which of the two engines may serve the controllers' displays, so that two never both serve
//! when the link between them is cut. The rule is `rule`, and that of an engine is `seat`; neither reads
//! a clock or a file.

#![forbid(unsafe_code)]

pub mod folder;
pub mod rule;
pub mod seat;
pub mod serve;
pub mod wire;
