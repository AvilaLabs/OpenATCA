//! The words the controller reads when an exchange with a neighbour does not complete, and the
//! words of the plan, handoff and point-out themselves (OA-IFC-021, messages MSG-767 to MSG-778 and
//! MSG-820 to MSG-824).
//! Every notice ends by sending the controller to voice coordination, which is what JO 7110.65BB
//! 5-4-5 and 5-4-7 have the controllers do when the automated coordination does not stand
//! ("revert to verbal procedures").

use crate::link::{FailCause, Reply};
use crate::message::{padded_len, FlightId, Held, Holder, Kind, RejectReason, Unit};

/// A notice ends here when the link was lost while the exchange waited (MSG-767).
pub const NOT_COMPLETED_LINK_LOST: &str = " NOT COMPLETED, LINK LOST - COORDINATE BY VOICE";
/// A notice ends here when the neighbour never answered (MSG-768).
pub const NOT_COMPLETED_NO_ANSWER: &str = " NOT COMPLETED, NO ANSWER - COORDINATE BY VOICE";
/// A notice has this before the reason when the neighbour refused (MSG-769).
pub const REFUSED_BY_NEIGHBOUR: &str = " REFUSED: ";
/// A notice ends here when the neighbour's answer states another picture than ours (MSG-770).
pub const PICTURE_DIFFERS: &str = ": NEIGHBOUR HOLDS A DIFFERENT PICTURE - COORDINATE BY VOICE";
const VOICE: &str = " - COORDINATE BY VOICE";

/// A notice ends here when the neighbour took back a handoff our controller had accepted
/// (MSG-771).
pub const RETRACTED_BY_NEIGHBOUR: &str = " RETRACTED BY NEIGHBOUR - COORDINATE BY VOICE";
/// A notice ends here when the flight table or the point-out book refused what the exchange would
/// write (MSG-772).
pub const NOT_ENTERED: &str = " NOT ENTERED IN THE TABLE - COORDINATE BY VOICE";
/// A notice ends here when a table of the exchange had no room (MSG-773).
pub const NO_ROOM: &str = " NOT TAKEN, TABLE FULL - COORDINATE BY VOICE";
/// A notice ends here when the flight ended with the exchange open (MSG-774).
pub const FLIGHT_ENDED: &str = " NOT COMPLETED, FLIGHT ENDED - COORDINATE BY VOICE";
/// A notice ends here when the neighbour said it does not know what became of the exchange
/// (MSG-775).
pub const FAILED_BY_NEIGHBOUR: &str = " FAILED AT NEIGHBOUR - COORDINATE BY VOICE";
/// A notice ends here when a point-out was given no answer in the book's time (MSG-776).
pub const TIMED_OUT: &str = " NOT ANSWERED IN TIME - COORDINATE BY VOICE";
/// A notice ends here when a session that has just started finds a handoff in its table that its
/// exchange knows nothing of (MSG-777).
pub const NOT_KNOWN: &str = " NOT KNOWN AFTER RESTART - COORDINATE BY VOICE";
/// A notice ends here when the table no longer shows the handoff an exchange had open (MSG-820).
pub const CHANGED_HERE: &str = " ENDED, FLIGHT DATA CHANGED - COORDINATE BY VOICE";
/// The first notice handed out after some were dropped is their count and this (MSG-821).
pub const NOTICES_LOST: &str = " EARLIER NOTICES LOST - CHECK HANDOFFS AND POINT OUTS";
/// A notice ends here when a neighbour sent the plan of a flight we do not hold (MSG-822).
pub const PLAN_NOT_TAKEN: &str = " NOT TAKEN, FLIGHT NOT HELD HERE - COORDINATE BY VOICE";

/// A notice of the standing check has this between the neighbour and what it states (MSG-823).
pub const NEIGHBOUR_SAYS: &str = " SAYS ";
/// A notice of the standing check has this before a neighbour that has stated nothing (MSG-824).
pub const NO_WORD_FROM: &str = "NO WORD FROM ";
/// A notice of the standing check has this when the two show an offer from the same side, but not
/// the same one (MSG-778).
pub const TWO_OFFERS: &str = " SHOW TWO DIFFERENT OFFERS - COORDINATE BY VOICE";

/// The longest notice, bytes.
pub const NOTICE_MAX: usize = 112;

/// One notice as fixed text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Notice {
    len: u8,
    text: [u8; NOTICE_MAX],
}

impl Notice {
    pub fn as_str(&self) -> &str {
        self.text
            .get(..usize::from(self.len))
            .and_then(|b| core::str::from_utf8(b).ok())
            .unwrap_or("")
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.push(core::str::from_utf8(&[b]).unwrap_or("?"));
        }
    }

    /// Who the side says has the flight, and what is offered.
    fn push_held(&mut self, held: &Held, us: &Unit, peer: &Unit) {
        match held.holder {
            Holder::NotHeld => self.push("NOT HELD"),
            Holder::Nobody | Holder::LetGo => self.push("NO OWNER"),
            Holder::Another => self.push("ELSEWHERE"),
            Holder::Unlike => self.push("HELD AS ANOTHER FLIGHT"),
            Holder::Unit(unit) => {
                self.push_bytes(&unit);
                self.push(" HAS IT");
            }
        }
        if let Some(offer) = held.offer {
            self.push(", OFFERED TO ");
            self.push_bytes(if offer.by == *us { peer } else { us });
        }
    }

    fn push(&mut self, s: &str) {
        for &b in s.as_bytes() {
            if let Some(slot) = self.text.get_mut(usize::from(self.len)) {
                *slot = b;
                self.len += 1;
            }
        }
    }
}

/// What the exchange was about, in the controller's word for it.
pub const fn what(kind: Kind) -> &'static str {
    match kind {
        Kind::Plan => "PLAN",
        Kind::HandoffInitiate
        | Kind::HandoffAccept
        | Kind::HandoffRetract
        | Kind::HandoffConfirm
        | Kind::HandoffFail => "HANDOFF",
        _ => "POINT OUT",
    }
}

/// The words of a refusal.
pub const fn reason_text(reason: RejectReason) -> &'static str {
    match reason {
        RejectReason::Format => "MESSAGE NOT UNDERSTOOD",
        RejectReason::UnknownFlight => "FLIGHT NOT HELD",
        RejectReason::WrongState => "NOT IN THAT STATE",
        RejectReason::Duplicate => "ALREADY OPEN",
        RejectReason::NotAccepting => "NOT ACCEPTING",
        RejectReason::TableFull => "NO ROOM",
        RejectReason::UnknownSector => "SECTOR NOT HELD",
        RejectReason::Retracted => "RETRACTED",
    }
}

/// `from` says the thing came from the neighbour, else it went to it.
fn head(kind: Kind, flight: &FlightId, peer: &Unit, from: bool) -> Notice {
    let mut n = named(what(kind), flight);
    n.push(if from { " FROM " } else { " TO " });
    n.push_bytes(peer);
    n
}

fn named(first: &str, flight: &FlightId) -> Notice {
    let mut n = Notice {
        len: 0,
        text: [0; NOTICE_MAX],
    };
    n.push(first);
    n.push(" ");
    for &b in flight.acid.iter().take(padded_len(&flight.acid)) {
        n.push_bytes(&[b]);
    }
    n
}

/// The notice of an exchange that did not complete: it failed with no answer, was refused, or was
/// answered with a picture that differs from ours. `None` for an exchange that completed as sent
/// (an acknowledgement that agrees) and for one the caller closed itself.
pub fn exchange_notice(
    kind: Kind,
    flight: &FlightId,
    peer: &Unit,
    outcome: Outcome,
) -> Option<Notice> {
    // An accept is of the neighbour's handoff to us, a decision of its point-out.
    let from = matches!(
        kind,
        Kind::HandoffAccept | Kind::PointOutApprove | Kind::PointOutRefuse
    );
    let mut n = head(kind, flight, peer, from);
    match outcome {
        Outcome::Failed(FailCause::LinkLost) => n.push(NOT_COMPLETED_LINK_LOST),
        Outcome::Failed(FailCause::NoAnswer) => n.push(NOT_COMPLETED_NO_ANSWER),
        Outcome::Failed(FailCause::Closed) => return None,
        Outcome::Answered(Reply::Reject(reason)) => {
            n.push(REFUSED_BY_NEIGHBOUR);
            n.push(reason_text(reason));
            n.push(VOICE);
        }
        Outcome::Answered(Reply::Ack { differs: true, .. }) => n.push(PICTURE_DIFFERS),
        Outcome::Answered(Reply::Ack { differs: false, .. }) => return None,
    }
    Some(n)
}

/// The notice of something that is not the end of one exchange: `what` of `flight` with `peer`,
/// then `ending`, one of the endings above. `from` says the neighbour started it.
pub fn notice_of(kind: Kind, flight: &FlightId, peer: &Unit, from: bool, ending: &str) -> Notice {
    let mut n = head(kind, flight, peer, from);
    n.push(ending);
    n
}

/// The notice of a flight the two facilities have not agreed on for the time of the standing check
/// (OA-IFC-032): what each says of who has it (MSG-823), that the neighbour has said nothing
/// (MSG-824), or that the two show different offers (MSG-778).
pub fn differs_notice(
    flight: &FlightId,
    us: &Unit,
    ours: &Held,
    peer: &Unit,
    theirs: Option<&Held>,
) -> Notice {
    let mut n = named("CHECK", flight);
    n.push(": ");
    match theirs {
        Some(theirs) if theirs.holder == ours.holder && differ_by_identity(ours, theirs) => {
            n.push_bytes(us);
            n.push(" AND ");
            n.push_bytes(peer);
            n.push(TWO_OFFERS);
            return n;
        }
        Some(theirs) => {
            n.push_bytes(peer);
            n.push(NEIGHBOUR_SAYS);
            n.push_held(theirs, us, peer);
            n.push("; HERE ");
            n.push_held(ours, us, peer);
        }
        None => {
            n.push(NO_WORD_FROM);
            n.push_bytes(peer);
            n.push("; HERE ");
            n.push_held(ours, us, peer);
        }
    }
    n.push(VOICE);
    n
}

/// Whether both show an offer from the same side, of two handoffs.
fn differ_by_identity(ours: &Held, theirs: &Held) -> bool {
    match (ours.offer, theirs.offer) {
        (Some(a), Some(b)) => a.by == b.by && a.id != b.id,
        _ => false,
    }
}

/// How an exchange ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Failed(FailCause),
    Answered(Reply),
}
