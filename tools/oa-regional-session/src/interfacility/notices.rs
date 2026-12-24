//! What the bridge has for its controller, kept till the shell takes it. Each neighbour has an equal
//! share of the room (OA-IFC-031). A telling of the standing check (OA-IFC-032) waits for room in
//! its neighbour's share. Any other notice takes the place of the neighbour's oldest: a telling
//! pushed out so is made again, and any other is counted as lost.

use super::{Interfacility, Open};
use oa_flight::FlightKey;
use oa_ifc::notice::{notice_of, NOTICES_LOST};
use oa_ifc::{FlightId, Kind, Unit};

/// The most notices kept for the controller, shared equally between the neighbours, so one
/// cannot push out another's.
pub const MAX_NOTICES: usize = 32;

/// What the controller is told, and when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerNotice {
    pub at_ns: i64,
    pub peer: Unit,
    pub text: String,
    /// The check this is a telling of, none for any other notice.
    pub(super) telling: Option<Telling>,
}

/// One telling of the standing check: the flight as the check had it, and when it was told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Telling {
    pub(super) key: Option<FlightKey>,
    pub(super) named: (u128, FlightId),
    pub(super) told_ms: i64,
}

impl Interfacility {
    /// What the controller is to be told. Taking it empties it. When notices have been lost
    /// since the last taking, the first says how many.
    pub fn take_notices(&mut self) -> Vec<ControllerNotice> {
        let mut taken = std::mem::take(&mut self.notices);
        let lost = self.counters.notices_dropped.saturating_sub(self.lost_told);
        if lost > 0 {
            self.lost_told = self.counters.notices_dropped;
            let notice = self.notice(self.local, &format!("{lost}{NOTICES_LOST}"), None);
            taken.insert(0, notice);
        }
        taken
    }

    pub fn pending_notices(&self) -> &[ControllerNotice] {
        &self.notices
    }

    fn notice(&self, peer: Unit, text: &str, telling: Option<Telling>) -> ControllerNotice {
        ControllerNotice {
            at_ns: self.now_ns,
            peer,
            text: text.to_owned(),
            telling,
        }
    }

    /// How many more notices of the neighbour there is room for.
    pub(super) fn notice_room(&self, peer: Unit) -> usize {
        let share = MAX_NOTICES / self.neighbours.len().max(1);
        let of_peer = self.notices.iter().filter(|n| n.peer == peer).count();
        share
            .saturating_sub(of_peer)
            .min(MAX_NOTICES.saturating_sub(self.notices.len()))
    }

    /// Keeps a telling of the standing check, for which there is [`Self::notice_room`].
    pub(super) fn push_telling(&mut self, peer: Unit, text: &str, telling: Telling) {
        self.notices.push(self.notice(peer, text, Some(telling)));
    }

    pub(super) fn push_notice(&mut self, peer: Unit, text: &str) {
        if self.notice_room(peer) == 0 {
            let oldest = self.notices.iter().position(|n| n.peer == peer);
            match self.notices.remove(oldest.unwrap_or(0)).telling {
                Some(telling) => self.untell(peer, &telling),
                None => {
                    self.counters.notices_dropped = self.counters.notices_dropped.saturating_add(1);
                }
            }
        }
        self.notices.push(self.notice(peer, text, None));
    }

    /// `what` is the kind of the exchange and whether the neighbour started it.
    pub(super) fn tell(&mut self, peer: Unit, what: (Kind, bool), flight: &FlightId, ending: &str) {
        let notice = notice_of(what.0, flight, &peer, what.1, ending);
        self.push_notice(peer, notice.as_str());
    }

    pub(super) fn tell_open(&mut self, peer: Unit, open: &Open, ending: &str) {
        self.tell(peer, (open.kind(), !open.ours), &open.id, ending);
    }
}
