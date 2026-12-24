//! The silence rule (`docs/interface/PRESENTATION_FRAME.md`, section 8): a display notices, by its
//! own monotonic clock, that no new frame has arrived for the silence limit, and says so.
//!
//! The engine states "picture frozen" in a frame, and a frame needs the engine to publish. When the
//! engine stops (a hung step, a killed process, a dead link or bridge) no frame and no status come, so
//! the display itself must see the silence. This module is the rule as plain data and free functions:
//! the caller passes its monotonic time in nanoseconds, from any origin, and the sequence of each frame
//! it decoded; nothing here reads a clock, so a test, a replay and the conformance kit give it the time.
//!
//! A frame is new when it was decoded and its sequence is not the one of the newest frame taken.
//! A repeated sequence is not new, and a frame that could not be decoded is never given to
//! [`silence_take`], so neither clears a silence. A sequence below the newest is new: an engine that
//! restarted numbers its frames again, and a display that held that silent would be wrong.

use crate::frame::PresentationFrame;
use alloc::string::String;

/// The longest silence limit, and the limit when the last frame gave none (or gave a limit that is
/// not positive): 5 s, the engine's default picture-frozen limit (`DEFAULT_FROZEN_LIMIT_NS`). A
/// frame can make the limit tighter than this and never looser, because the engine publishes
/// every second whatever its sensors do.
pub const SILENCE_LIMIT_MAX_NS: u64 = 5_000_000_000;
/// How soon after the state turns silent (or clear) the screen must say so: the response limit of
/// the report, 250 ms.
pub const SILENCE_SHOW_WITHIN_NS: u64 = 250_000_000;

/// Message number of the notice that the picture is not being updated (with the age).
pub const SILENCE_MSG: u16 = 740;
/// Message number of the notice that no frame has arrived at all.
pub const SILENCE_NO_FRAME_MSG: u16 = 741;
/// Message number of the notice an entry made during silence carries.
pub const SILENCE_ENTRY_MSG: u16 = 742;

/// The words after the age of [`SILENCE_MSG`], which are `PICTURE NOT UPDATING - NO FRAME FOR`, the
/// age in seconds to a tenth and these.
const SILENCE_END: &str = " S - REPORT TO TECHNICIAN";
/// The words of [`SILENCE_NO_FRAME_MSG`].
pub const SILENCE_NO_FRAME_WORDS: &str = "NO PICTURE - NO FRAME RECEIVED - REPORT TO TECHNICIAN";
/// The words of [`SILENCE_ENTRY_MSG`]: the entry went out, and nothing says the engine took it.
pub const SILENCE_ENTRY_WORDS: &str =
    "ENTRY NOT CONFIRMED - NO ANSWER FROM THE ENGINE - CHECK THE RESULT WHEN THE PICTURE RETURNS";

/// What a display holds of the frames it has taken: plain data, all zero before the first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SilenceWatch {
    /// Whether any frame has been taken.
    pub seen: bool,
    /// The sequence of the newest frame taken.
    pub sequence: u64,
    /// The display's monotonic time when that frame arrived.
    pub arrived_ns: u64,
    /// How long before that the engine had made it: 0 for a frame that came as it was made.
    pub late_ns: u64,
    /// The limit that frame gave, in nanoseconds ([`silence_limit_ns`]).
    pub limit_ns: u64,
}

/// What the display must say of the picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Silence {
    /// No frame has been taken: there is no picture to mistake for a live one.
    NoFrame,
    /// A new frame arrived within the limit.
    Live,
    /// No new frame for the limit or longer; `age_ns` is the time since the newest arrived, and what
    /// it was late by.
    Silent { age_ns: u64 },
}

/// The limit a frame gives: its `frozen_limit_ns` when it is positive and under
/// [`SILENCE_LIMIT_MAX_NS`], otherwise [`SILENCE_LIMIT_MAX_NS`]. `given` is `None` when the frame
/// has no picture facts. The frozen limit is about track updates, and a facility may set it above
/// 5 s for slow sensors; frames are published every second regardless, so a large or corrupt value
/// must not switch the silence rule off.
pub const fn silence_limit_ns(given: Option<i64>) -> u64 {
    match given {
        Some(ns) if ns > 0 && ns.unsigned_abs() < SILENCE_LIMIT_MAX_NS => ns.unsigned_abs(),
        _ => SILENCE_LIMIT_MAX_NS,
    }
}

/// Takes a decoded frame of sequence `sequence`, arrived at `now_ns`, that gave `frozen_limit_ns`
/// (`None` when it has no picture facts). Returns whether the frame is new. A frame that is not new
/// changes nothing, and a display plays no sound from it: its events were already taken from the
/// frame that was new.
pub fn silence_take(
    watch: &mut SilenceWatch,
    now_ns: u64,
    sequence: u64,
    frozen_limit_ns: Option<i64>,
) -> bool {
    silence_take_late(watch, now_ns, 0, sequence, frozen_limit_ns)
}

/// Whether a frame of sequence `sequence` that arrives at `now_ns`, `late_ns` after the engine made
/// it, is new: its sequence is not the newest taken, and it was not made before that one was.
pub const fn silence_is_new(
    watch: &SilenceWatch,
    now_ns: u64,
    late_ns: u64,
    sequence: u64,
) -> bool {
    !watch.seen || (watch.sequence != sequence && late_ns <= age_of(watch, now_ns))
}

/// [`silence_take`] of a frame the engine had made `late_ns` before it arrived: its age runs from when
/// it was made.
pub fn silence_take_late(
    watch: &mut SilenceWatch,
    now_ns: u64,
    late_ns: u64,
    sequence: u64,
    frozen_limit_ns: Option<i64>,
) -> bool {
    if !silence_is_new(watch, now_ns, late_ns, sequence) {
        return false;
    }
    *watch = SilenceWatch {
        seen: true,
        sequence,
        arrived_ns: now_ns,
        late_ns,
        limit_ns: silence_limit_ns(frozen_limit_ns),
    };
    true
}

/// [`silence_take`] of a decoded frame, with the limit of its picture facts.
pub fn silence_take_frame(
    watch: &mut SilenceWatch,
    now_ns: u64,
    frame: &PresentationFrame,
) -> bool {
    silence_take(
        watch,
        now_ns,
        frame.header.sequence,
        frame.facts.map(|f| f.frozen_limit_ns),
    )
}

/// How long ago the newest frame taken was made, at `now_ns`.
const fn age_of(watch: &SilenceWatch, now_ns: u64) -> u64 {
    let since = now_ns.saturating_sub(watch.arrived_ns);
    since.saturating_add(watch.late_ns)
}

/// What the display says of the picture at `now_ns`. Silent from the instant the age reaches the
/// limit; a clock read earlier than the arrival adds nothing to it (a monotonic clock does not go back).
pub const fn silence_of(watch: &SilenceWatch, now_ns: u64) -> Silence {
    if !watch.seen {
        return Silence::NoFrame;
    }
    let age_ns = age_of(watch, now_ns);
    if age_ns >= watch.limit_ns {
        Silence::Silent { age_ns }
    } else {
        Silence::Live
    }
}

/// The notice for `state`: its message number and words, or `None` when the picture is live. The
/// age is written in seconds to a tenth, rounded down, as the engine's frozen text writes it.
pub fn silence_words(state: Silence) -> Option<(u16, String)> {
    match state {
        Silence::Live => None,
        Silence::NoFrame => Some((SILENCE_NO_FRAME_MSG, String::from(SILENCE_NO_FRAME_WORDS))),
        Silence::Silent { age_ns } => {
            let tenths = age_ns / 100_000_000;
            let mut words = String::from("PICTURE NOT UPDATING - NO FRAME FOR ");
            push_u64(&mut words, tenths / 10);
            words.push('.');
            push_u64(&mut words, tenths % 10);
            words.push_str(SILENCE_END);
            Some((SILENCE_MSG, words))
        }
    }
}

fn push_u64(out: &mut String, mut value: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at = at.saturating_sub(1);
        if let Some(slot) = digits.get_mut(at) {
            *slot = b'0' + u8::try_from(value % 10).unwrap_or(0);
        }
        value /= 10;
        if value == 0 || at == 0 {
            break;
        }
    }
    for d in digits.get(at..).unwrap_or(&[]) {
        out.push(char::from(*d));
    }
}
