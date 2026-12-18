#![forbid(unsafe_code)]
//! oa-display-kit: the conformance kit (row w2-73, step 5, OA-DIF-020 to OA-DIF-022,
//! `docs/interface/CONFORMANCE_KIT.md`). The kit plays the engine side: it hands the recorded
//! frames of `docs/interface/vectors/kit/` to a display under test, reads the reports and entry
//! requests it gives back, and checks them against the interface.
//!
//! The kit checks what the display says it did. It cannot see pixels, so a display that lies
//! defeats it, and its output says so on the first line.
//!
//! A display is anything that implements [`DisplayUnderTest`]. The trait is in process: a frame
//! goes in as bytes and a [`Reply`] of bytes comes out. A transport (the local stream of step 6)
//! is a second implementation of the same trait, one that writes the frame to a stream and reads
//! the reply from it; the checks do not change. The kit's only dependency is the interface crate.

pub mod aural;
mod check;
mod cli;
mod play;
mod scenario;

pub use check::{evaluate, Status, Verdict, VISIBLE_LIMIT_NS};
pub use cli::{main_with, render, run_dir, ExitCode, FIRST_LINE};
pub use oa_display_interface as dif;
pub use play::{play, EntryRun, FrameRun, Recording};
pub use scenario::{load, load_dir, Scenario, ScenarioError, Step};

/// What a display gives back for one frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    /// The encoded presentation report of the frame drawn; `None` when the display drew nothing
    /// (it refused the frame, or it has no report to give).
    pub report: Option<Vec<u8>>,
    /// The encoded entry requests the display sent since the last reply, oldest first.
    pub entries: Vec<Vec<u8>>,
    /// Set when the display refused the frame whole, with the words it shows for the refusal. The
    /// report has no way to say this yet, so the reply does.
    pub refused: Option<String>,
}

/// A display the kit can test.
pub trait DisplayUnderTest {
    /// Takes one encoded presentation frame, draws it as the display would for a controller, and
    /// gives back its report. The kit times the call with its own clock.
    fn present(&mut self, frame: &[u8]) -> Reply;

    /// The controller makes `entry` at the display: the display builds the request for it and
    /// gives the encoded request back. A display that cannot be driven in process returns `None`
    /// (the default); the kit then reads the requests the display sends in its replies and says
    /// what it could not check.
    fn enter(&mut self, entry: &dif::EntryRequest) -> Option<Vec<u8>> {
        let _ = entry;
        None
    }
}
