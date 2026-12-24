//! The end of a point-out in the book, and the requests that were cancelled before they came.

use super::{Bound, Interfacility, MAX_OPEN};
use crate::flight::{flight_pointouts, flight_pointouts_set, FlightDriver};
use oa_flight::{po_approve, po_cancel, po_open, po_refuse};
use oa_ifc::notice::NOT_ENTERED;
use oa_ifc::{Kind, Unit, POINT_OUT_REPLY_MS, RETRIES};

/// How long a request may still come after its cancel: all its sends, each with its wait. The number
/// is another request's after that.
const LATE_REQUEST_MS: i64 = POINT_OUT_REPLY_MS * (RETRIES as i64 + 1);

#[derive(Clone, Copy)]
pub(super) enum End {
    Approve,
    Refuse,
    Cancel,
}

impl Interfacility {
    /// Ends the point-out of a bound flight to the receiving position `to` in the book. The
    /// requesting one is the book's: the owner may have been written in other bytes since.
    pub(super) fn point_out_end(
        &mut self,
        flights: &mut FlightDriver,
        bound: Bound,
        to: [u8; 8],
        end: End,
    ) -> bool {
        let mut book = flight_pointouts(flights).clone();
        let now = self.now_ms();
        let done = match end {
            End::Approve => po_approve(&mut book, &bound.subject, &to, now),
            End::Refuse => po_refuse(&mut book, &bound.subject, &to, now),
            End::Cancel => {
                let from = po_open(&book)
                    .find(|p| p.subject == bound.subject && p.to == to)
                    .map_or([0; 8], |p| p.from);
                po_cancel(&mut book, &bound.subject, &from, &to, now)
            }
        };
        if done.is_ok() {
            flight_pointouts_set(flights, book);
            true
        } else {
            self.counters.refused_by_table = self.counters.refused_by_table.saturating_add(1);
            false
        }
    }

    /// The same, and what the book refuses is told to our controller. `what` is as in
    /// [`Self::tell`].
    pub(super) fn point_out_over(
        &mut self,
        flights: &mut FlightDriver,
        bound: Bound,
        to: [u8; 8],
        end: End,
        (peer, what): (Unit, (Kind, bool)),
    ) {
        if !self.point_out_end(flights, bound, to, end) {
            self.tell(peer, what, &bound.id, NOT_ENTERED);
        }
    }

    /// Keeps the number of a request cancelled before it arrived, so it is not opened when it
    /// does.
    pub(super) fn withdraw(&mut self, neighbour: usize, request: Option<u16>) {
        let now = self.served();
        let (Some(n), Some(request)) = (self.neighbours.get_mut(neighbour), request) else {
            return;
        };
        if n.withdrawn.len() >= MAX_OPEN {
            n.withdrawn.remove(0);
        }
        n.withdrawn.push((request, now));
    }

    pub(super) fn withdrawn(&self, neighbour: usize, request: u16) -> bool {
        let since = self.served().saturating_sub(LATE_REQUEST_MS);
        self.neighbours
            .get(neighbour)
            .is_some_and(|n| n.withdrawn.iter().any(|w| w.0 == request && w.1 > since))
    }
}
