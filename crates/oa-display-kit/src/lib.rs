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

pub use check::{evaluate, Status, Verdict, SILENCE_AGE_TOLERANCE_NS, VISIBLE_LIMIT_NS};
pub use cli::{main_with, render, run_dir, ExitCode, FIRST_LINE};
pub use oa_display_interface as dif;
pub use play::{play, EntryRun, FrameRun, Recording, SilenceRun};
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

/// What a display says it shows of its picture when asked at a clock reading
/// (`PRESENTATION_FRAME.md`, section 8): the kit cannot see the screen, so it reads this.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SilenceShown {
    /// The screen states that the picture is not being updated, in a place and form no other layer
    /// covers.
    pub shown: bool,
    /// The age of the last frame, nanoseconds, as the notice states it; 0 when nothing is shown.
    pub age_ns: u64,
    /// The last picture is still drawn (the display did not blank it).
    pub picture_kept: bool,
    /// How many entries made while the notice stands the display shows as not confirmed (and not
    /// as recording or accepted).
    pub entries_unanswered: u32,
    /// How many entries the display shows as not made, after an engine went on for another and did
    /// not answer for them; `None` when it does not say.
    pub entries_not_made: Option<u32>,
}

/// A display the kit can test.
pub trait DisplayUnderTest {
    /// Takes the count of the frames the engine did not send this display before the next one given to
    /// [`DisplayUnderTest::present`], to be shown to the controller. The default shows nothing.
    fn skipped(&mut self, _frames: u32) {}

    /// Says whether two engines serve in one term, which the display states to the controller
    /// (OA-DIF-065). Called at each change. The default states nothing.
    fn two_engines(&mut self, _serving: bool) {}

    /// Says that an entry given in a reply has no result and may get none. `sent` false: it went to no
    /// engine and is to be made again. True: it went to an engine that was then lost, or that another has
    /// gone on for, before a frame the display took gave its result. The default shows nothing.
    fn entry_without_result(&mut self, request: &[u8], sent: bool) {
        let _ = (request, sent);
    }

    /// Takes one encoded presentation frame, draws it as the display would for a controller, and
    /// gives back its report. The kit times the call with its own clock.
    fn present(&mut self, frame: &[u8]) -> Reply;

    /// Takes a frame that is not the engine's next but its newest, made `late_ns` ago, which a display is
    /// given as it connects. `None` when the display draws nothing for it: it has shown that frame or a
    /// later one, or (the default) it does not count a frame's age from when it was made and waits for
    /// the next.
    fn present_late(&mut self, frame: &[u8], late_ns: u64) -> Option<Reply> {
        let _ = (frame, late_ns);
        None
    }

    /// The controller makes `entry` at the display: the display builds the request for it and
    /// gives the encoded request back. A display that cannot be driven in process returns `None`
    /// (the default); the kit then reads the requests the display sends in its replies and says
    /// what it could not check.
    fn enter(&mut self, entry: &dif::EntryRequest) -> Option<Vec<u8>> {
        let _ = entry;
        None
    }

    /// The display's monotonic clock reads `mono_ns` from now on, until the next call: nanoseconds
    /// from any origin, never less than the last. The kit calls it before every frame and every
    /// question, so a display that reads its clock through one function it can be given a time for
    /// is tested without waiting. The default does nothing, as a display that does not watch for
    /// silence has no use for it.
    fn at(&mut self, mono_ns: u64) {
        let _ = mono_ns;
    }

    /// What the display shows of the silence rule at the clock the last [`DisplayUnderTest::at`]
    /// gave, as the kit would read it from the screen. `None` (the default) says the display states
    /// nothing; the checks of the silence then fail where they ask.
    fn silence(&mut self) -> Option<SilenceShown> {
        None
    }
}
