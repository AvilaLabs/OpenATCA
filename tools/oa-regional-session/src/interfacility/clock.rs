//! The time the bridge keeps.

use super::{ms, Interfacility};
use oa_ifc::STATE_EVERY_MS;

impl Interfacility {
    /// Takes the caller's time. A clock that steps back is held: the bridge's own time goes on
    /// from where it was, so no time-out is stretched. What was held is given back as the clock
    /// runs on, half of each advance, until the two times are one again.
    pub(super) fn clock(&mut self, now_ns: i64) {
        let given = ms(now_ns);
        let advance = given.saturating_sub(self.given_ms);
        if advance < 0 {
            self.held_back_ms = self.held_back_ms.saturating_sub(advance);
        } else {
            let back = (advance / 2).min(self.held_back_ms);
            self.held_back_ms = self.held_back_ms.saturating_sub(back);
        }
        self.given_ms = given;
        self.now_ns = now_ns;
    }

    pub(super) fn now_ms(&self) -> i64 {
        self.given_ms.saturating_add(self.held_back_ms)
    }

    /// The time in which the links were served, which the standing check counts: a tick that comes
    /// more than [`STATE_EVERY_MS`] after the one before, for a clock that stepped forward or a
    /// caller that was late, counts as that much and no more. Nobody was silent in the rest.
    pub(super) fn served(&self) -> i64 {
        let since = self.now_ms().saturating_sub(self.ticked_ms);
        self.served_ms.saturating_add(since.min(STATE_EVERY_MS))
    }

    /// A tick is taken.
    pub(super) fn serve(&mut self) {
        self.served_ms = self.served();
        self.ticked_ms = self.now_ms();
    }
}
