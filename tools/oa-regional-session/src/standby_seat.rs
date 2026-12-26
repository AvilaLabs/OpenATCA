//! A standby of a session with seats (OA-REG-144): the seat alone says when the session is its own, and a
//! process that lost its seat does not mark its logs closed.

use crate::standby::{Held, Own};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

/// What says who may serve, where that is not the lock of the live log (OA-REG-144).
pub trait Seat {
    /// Told at each look while it follows: whether it is in step, so that it may ask for the session.
    fn follows(&self, in_step: bool);
    /// Whether the session is its own at this moment. An error is why this process must end.
    fn mine(&self) -> Result<bool, String>;
}

/// The most cutoffs of its feed that a standby in step is behind, for a seat.
const IN_STEP_BEHIND: usize = 2;

/// The seat of a standby that follows, and what it judges it by.
pub(crate) struct Seated<'a> {
    pub(crate) seat: &'a dyn Seat,
    pub(crate) ordered: &'a AtomicBool,
    /// Its own log has stopped.
    pub(crate) own_stopped: Cell<bool>,
}

/// What was judged of a standby's place: the last cutoff of the live log it had applied, the one judged
/// before that and the one before, and whether it was in step.
#[derive(Default)]
pub(crate) struct Judged {
    applied: [Option<i64>; 3],
    in_step: bool,
}

impl<'a> Seated<'a> {
    /// The seat of a standby that has one.
    pub(crate) fn of(own: &Own<'a>) -> Option<Self> {
        own.seat.map(|seat| Self {
            seat,
            ordered: own.ordered,
            own_stopped: Cell::new(false),
        })
    }

    /// Tells the seat whether the standby is in step. That is judged each time the live log has given a
    /// new cutoff: once the live engine is gone the log gives none, and the feed goes on. In step, the newest
    /// cutoff of its own feed is at most [`IN_STEP_BEHIND`] cutoffs before the last applied one and at most
    /// as many past it; a feed that is dead falls behind.
    pub(crate) fn tell(&self, judged: &mut Judged, applied: Option<i64>, held: Option<&Held<'_>>) {
        if judged.applied[0] != applied {
            judged.applied = [applied, judged.applied[0], judged.applied[1]];
            let oldest = judged.applied.iter().rev().find_map(|at| *at);
            judged.in_step = held.is_some_and(|held| {
                let newest = held.cutoffs.back().map(|c| c.receipt_ns);
                let past = held.cutoffs.iter();
                let past = past.filter(|c| Some(c.receipt_ns) > applied).count();
                newest.is_some() && newest >= oldest && past <= IN_STEP_BEHIND
            });
        }
        self.seat.follows(judged.in_step && !self.own_stopped.get());
    }
}

/// Set once the engine of this process has lost the right to serve.
static LEFT_UNMARKED: AtomicBool = AtomicBool::new(false);

/// From now on a log this process closes is not marked closed. An engine that lost its seat ends as one
/// that is gone, not as one that ended its session: a standby goes on from its log.
pub fn leave_unmarked() {
    LEFT_UNMARKED.store(true, Ordering::Release);
}

/// Whether a log this process closes is marked closed.
pub(crate) fn marks_closed() -> bool {
    !LEFT_UNMARKED.load(Ordering::Acquire)
}
