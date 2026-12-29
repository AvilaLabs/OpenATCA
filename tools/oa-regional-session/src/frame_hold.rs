//! The frame that waits for the standby (OA-REG-157). It is pure but for what it reads of [`OtherCopy`]: the
//! caller gives it the time, sends what it says to send and tells each display of a frame it missed.

use crate::other_copy::OtherCopy;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a frame waits at the most.
pub const HOLD_LIMIT: Duration = Duration::from_millis(1_500);

/// What the engine says when a frame has waited that long: it does not know whether it may serve.
pub const NO_CONFIRMATION: &str =
    "the standby has not confirmed a record for 1.5 s; no frame is sent; REPORT TO TECHNICIAN";

/// What to do with a frame just made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offered {
    /// Send it. `missed` says that the one held before it is not sent.
    Send { missed: bool },
    /// It is not sent now. `missed` says that a frame, this one or the one before, will never be.
    Kept { missed: bool },
}

/// What became of the frame held.
#[derive(Debug, PartialEq, Eq)]
pub enum Looked {
    Nothing,
    Send(Vec<u8>),
    /// It waited too long and is not sent: the line [`NO_CONFIRMATION`] is to be said, once.
    GaveUp,
}

/// The newest frame that waits, when one does.
pub struct FrameHold {
    other: Arc<OtherCopy>,
    /// The frame, and where the other has to be for it: what is written after it was made does not hold it.
    held: Option<(Vec<u8>, u64)>,
    /// Since when frames have waited.
    since: Option<Instant>,
    /// The wait passed its limit, and that was said: nothing is sent until the other has what a frame needs.
    silent: bool,
    /// Frames wait for no copy: this disk takes nothing and the engine cannot go, so the picture goes on.
    none: bool,
}

impl FrameHold {
    pub fn new(other: Arc<OtherCopy>) -> Self {
        Self {
            other,
            held: None,
            since: None,
            silent: false,
            none: false,
        }
    }

    /// Has the frames go without waiting for the other (`none`), or wait again. What the other lacks is
    /// still nowhere shown as accepted: that is decided by the entry itself.
    pub fn wait_for_none(&mut self, none: bool) {
        self.none = none;
    }

    /// The frame just made, at `now`.
    pub fn offer(&mut self, frame: &[u8], now: Instant) -> Offered {
        let needs = self.other.needed();
        if self.none || self.other.may_show(needs) {
            let missed = self.held.take().is_some();
            (self.since, self.silent) = (None, false);
            return Offered::Send { missed };
        }
        self.since.get_or_insert(now);
        let missed = self.held.replace((frame.to_vec(), needs)).is_some();
        Offered::Kept { missed }
    }

    /// The frame held, at `now`: called at each word of the other and by [`FrameHold::deadline`].
    pub fn look(&mut self, now: Instant) -> Looked {
        if self.since.is_none() {
            return Looked::Nothing;
        }
        let other = &self.other;
        let none = self.none;
        if let Some((frame, _)) = self
            .held
            .take_if(|(_, needs)| none || other.may_show(*needs))
        {
            (self.since, self.silent) = (None, false);
            return Looked::Send(frame);
        }
        if self.deadline().is_some_and(|at| now >= at) {
            self.silent = true;
            self.held = None;
            return Looked::GaveUp;
        }
        Looked::Nothing
    }

    /// When the frame held has waited its limit.
    pub fn deadline(&self) -> Option<Instant> {
        self.since
            .filter(|_| !self.silent)
            .map(|since| since + HOLD_LIMIT)
    }
}

#[cfg(test)]
#[path = "frame_hold_tests.rs"]
mod tests;
