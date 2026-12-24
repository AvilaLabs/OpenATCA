#![forbid(unsafe_code)]
//! A node of the network as a program (docs/NODE_NETWORK.md section 6d). Class: shell.
//!
//! The state machine of `oa-node-check` and the regional engine run here as they run in the
//! simulator. What the simulator stands in for has a real side: the disk ([`disk`], [`folder`]), the
//! clock ([`clock`]), the feed ([`recording`]) and the program that carries out what the machine asks
//! ([`host`]), and the links to its peers ([`link`]), which are off unless the settings say on.
//!
//! Nothing here signs ([`marks`]), and the traffic is a recording: every line of its standard output says
//! both.

pub mod clock;
pub mod config;
pub mod disk;
pub mod folder;
pub mod host;
pub mod link;
pub mod marks;
pub mod recording;

/// The only network this program can be a node of. The identifier of an operational network is not in
/// the program, since nothing here can sign for one.
pub const NETWORK: &str = "openatca.test";

/// What every line of the program's standard output begins with.
pub const NOTICE: &str = "TEST NETWORK, NOTHING IS SIGNED.";
