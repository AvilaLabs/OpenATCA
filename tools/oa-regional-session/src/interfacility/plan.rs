//! The flight plan: ours sent to a neighbour, and one a neighbour sends, which confirms a flight we hold.

use super::find::Found;
use super::{ack, IfcError, Interfacility};
use crate::flight::{flight_record, FlightDriver};
use oa_flight::{Alt, FlightKey, ALT_SIMPLE};
use oa_ifc::message::Route;
use oa_ifc::notice::{NOT_ENTERED, PLAN_NOT_TAKEN};
use oa_ifc::{AckState, Answer, Body, Kind, Message, RejectReason};

/// Where and when a flight crosses into the neighbour's airspace, and the route it is on: what the
/// flight table does not hold of a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crossing {
    /// The boundary fix, zero padded.
    pub fix: [u8; 5],
    /// The estimate there, minutes after 00:00 UTC.
    pub estimate_min: u16,
    pub route: Route,
}

impl Interfacility {
    /// The controller sends a flight's plan to a neighbour: the flight, its type and its assigned
    /// altitude from the table, the crossing from the caller. A flight we do not hold, or one with
    /// no single assigned altitude in whole hundreds of feet, is refused and nothing is sent. A
    /// refusal by the neighbour, or no answer, is told; an acknowledgement is not.
    pub fn send_plan(
        &mut self,
        neighbour: usize,
        now_ns: i64,
        key: FlightKey,
        crossing: Crossing,
        flights: &mut FlightDriver,
    ) -> Result<(), IfcError> {
        self.clock(now_ns);
        self.look(flights);
        let (bound, owner) = self.flight_to_send(flights, key)?;
        let peer = self.up(neighbour)?;
        if !self.is_of(owner, self.local) {
            self.tell(peer, (Kind::Plan, false), &bound.id, NOT_ENTERED);
            return Err(IfcError::Refused);
        }
        let record = flight_record(flights, &key).ok_or(IfcError::BadFlight)?;
        let body = Body::Plan {
            flight: bound.id,
            aircraft: record.aircraft_type,
            boundary_fix: crossing.fix,
            estimate_min: crossing.estimate_min,
            level_100ft: level(record.assigned).ok_or(IfcError::BadFlight)?,
            route: crossing.route,
        };
        self.send(neighbour, None, body, flights).map(|_| ())
    }

    /// A flight plan from a neighbour. A flight the table has under the whole of the identity is
    /// acknowledged as held, and nothing of it is changed. Any other is refused, for nothing here
    /// puts a flight in the table, and our controller is told.
    pub(super) fn plan_sent(
        &mut self,
        neighbour: usize,
        message: &Message,
        flights: &FlightDriver,
    ) -> Answer {
        let flight = message.body.flight();
        if flight.is_some_and(|id| matches!(self.find(flights, (0, id)), Found::Here(_))) {
            return ack(AckState::PlanHeld, None);
        }
        self.counters.plans_refused = self.counters.plans_refused.saturating_add(1);
        if let Some(flight) = flight {
            let peer = self.peer(neighbour);
            self.tell(peer, (Kind::Plan, true), &flight, PLAN_NOT_TAKEN);
        }
        Answer::Reject(RejectReason::UnknownFlight)
    }
}

/// One assigned altitude in hundreds of feet, none for any other form or for one between hundreds.
fn level(assigned: Alt) -> Option<u16> {
    let whole = assigned.form == ALT_SIMPLE && assigned.a_ft % 100 == 0;
    u16::try_from(assigned.a_ft / 100).ok().filter(|_| whole)
}
