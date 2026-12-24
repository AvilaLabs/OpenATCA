//! An engine that goes on for another, as a display sees it (`docs/interface/PRESENTATION_FRAME.md`,
//! section 8): the frame's number jumps, and for a time its frames carry what the engine before made of
//! the entries it was sent. An entry with no result by then was never taken. Plain data and free
//! functions, as the silence rule is; the times are the engine's, from the frames.

use crate::frame::{PresentationFrame, ENTRY_CHANNEL_CONSOLE};
use alloc::vec::Vec;

/// How far past the last number of the engine before the first frame of the one that goes on is, at least.
pub const SWITCH_STEP: u64 = 1 << 20;
/// How long after its first frame an engine that goes on still sends the results of the one before.
pub const SWITCH_ANSWERS_NS: i64 = 10_000_000_000;
/// Message number of the notice that an entry was not made.
pub const SWITCH_NOT_MADE_MSG: u16 = 902;
/// The words of [`SWITCH_NOT_MADE_MSG`].
pub const SWITCH_NOT_MADE_WORDS: &str =
    "NOT MADE - THE NEW ENGINE DID NOT TAKE IT - ENTER IT AGAIN IF STILL WANTED";

/// What a display holds to see a switch: plain data, all empty before the first frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SwitchWatch {
    /// The number of the last frame.
    sequence: Option<u64>,
    /// The engine's time of the first frame of an engine that went on, while its results can still come.
    since_ns: Option<i64>,
}

/// What a frame says of a switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    /// Nothing.
    None,
    /// It is the first frame of an engine that goes on for the one before.
    Began,
    /// Every result of the engine before that will come has come, this frame's included.
    Over,
}

/// Takes the number and engine time of a frame.
pub fn switch_take(watch: &mut SwitchWatch, sequence: u64, engine_time_ns: i64) -> Switch {
    let last = watch.sequence.replace(sequence);
    let step = last.and_then(|last| sequence.checked_sub(last));
    if step.is_some_and(|step| step >= SWITCH_STEP) {
        watch.since_ns = Some(engine_time_ns);
        return Switch::Began;
    }
    let over = |since| engine_time_ns.saturating_sub(since) >= SWITCH_ANSWERS_NS;
    if watch.since_ns.is_some_and(over) {
        watch.since_ns = None;
        return Switch::Over;
    }
    Switch::None
}

/// The entries of a display that have no result, by their numbers, and those that were not made.
#[derive(Clone, Debug, Default)]
pub struct SwitchEntries {
    watch: SwitchWatch,
    /// Each with whether it was made before the engine that now runs showed its first frame.
    open: Vec<(u64, bool)>,
    /// Entries no engine took, until the controller clears them.
    pub not_made: Vec<u64>,
}

impl SwitchEntries {
    /// An entry sent with the number `seq`.
    pub fn entered(&mut self, seq: u64) {
        self.open.push((seq, false));
    }

    /// Takes a frame the display has drawn.
    pub fn take(&mut self, frame: &PresentationFrame) {
        let header = &frame.header;
        let seen = switch_take(&mut self.watch, header.sequence, header.engine_time_ns);
        if seen == Switch::Began {
            self.open.iter_mut().for_each(|(_, before)| *before = true);
        }
        let results = frame.entries.iter();
        for result in results.filter(|result| result.channel == ENTRY_CHANNEL_CONSOLE) {
            self.open.retain(|(seq, _)| *seq != result.entry_seq);
        }
        if seen == Switch::Over {
            let none = self.open.extract_if(.., |(_, before)| *before);
            self.not_made.extend(none.map(|(seq, _)| seq));
        }
    }
}
