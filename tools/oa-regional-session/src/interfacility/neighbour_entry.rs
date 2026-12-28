//! Our controller's entries to a neighbouring facility (OA-IFC-035): the words, the record on the
//! entry chain, and what the bridge does with one once its record is on the chain.
//!
//! ```text
//! NBR KZDC HANDOFF [11]    NBR KZDC ACCEPT     NBR KZDC RETRACT
//! NBR KZDC POINTOUT [11]   NBR KZDC CANCEL     NBR KZDC APPROVE     NBR KZDC REFUSE
//! ```
//!
//! Each acts on the selected flight. With no sector the neighbour chooses one.

use super::{flight_id_of, IfcError, Interfacility, Phase, MAX_BOUND, MAX_OPEN, NO_SECTOR};
use crate::alert_control::AlertControlAudit;
use crate::flight::{flight_record, FlightDriver};
use crate::holds::clean;
use crate::input_log_codec::{CodecError, Dec, Enc};
use crate::positions::Positions;
use oa_audit_core::{authorize_principal, Action, Event, Role};
use oa_flight::{flight_is_live, key_gufi, Flight, HO_ACCEPTED, HO_NONE};
use oa_ifc::message::{place_valid, sector_valid, unit_valid};
use oa_ifc::{Place, Unit};
use std::fmt::Write as _;

const FORM: &str = "NBR is NBR FACILITY then HANDOFF or POINTOUT, each with a sector of two letters or digits or none, or ACCEPT, RETRACT, CANCEL, APPROVE or REFUSE";

/// What the controller asks of the neighbour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeighbourOp {
    Handoff([u8; 2]),
    Accept,
    Retract,
    PointOut([u8; 2]),
    Cancel,
    Approve,
    Refuse,
}

impl NeighbourOp {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Handoff(_) => "HANDOFF",
            Self::Accept => "ACCEPT",
            Self::Retract => "RETRACT",
            Self::PointOut(_) => "POINTOUT",
            Self::Cancel => "CANCEL",
            Self::Approve => "APPROVE",
            Self::Refuse => "REFUSE",
        }
    }

    /// The sector asked for, none where the neighbour chooses or none is asked.
    pub fn sector(self) -> Option<[u8; 2]> {
        match self {
            Self::Handoff(sector) | Self::PointOut(sector) => {
                Some(sector).filter(|s| *s != NO_SECTOR)
            }
            _ => None,
        }
    }

    /// Whether it says where the flight is.
    pub const fn has_place(self) -> bool {
        matches!(self, Self::Handoff(_) | Self::PointOut(_))
    }

    /// Whether only the position that has the flight may ask it.
    const fn is_the_owners(self) -> bool {
        self.has_place() || matches!(self, Self::Retract | Self::Cancel)
    }

    const fn code(self) -> u8 {
        match self {
            Self::Handoff(_) => 1,
            Self::Accept => 2,
            Self::Retract => 3,
            Self::PointOut(_) => 4,
            Self::Cancel => 5,
            Self::Approve => 6,
            Self::Refuse => 7,
        }
    }
}

/// An entry as it is typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeighbourAction {
    pub peer: Unit,
    pub op: NeighbourOp,
}

/// An entry with who made it, when, and the flight it is about.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeighbourCommand {
    /// The position the console acts for (unit 1 or 2).
    pub principal: u64,
    pub time_ns: i64,
    pub peer: Unit,
    pub op: NeighbourOp,
    pub gufi: u128,
    /// The callsign the controller saw: a flight that has another by then is refused.
    pub callsign: [u8; 8],
    /// Where the flight was when a handoff or a point-out was entered.
    pub at: Option<Place>,
}

/// The entry in `fields` (the line split on white space), or `None` when it is none.
pub fn parse_neighbour(fields: &[&str]) -> Option<Result<NeighbourAction, String>> {
    if fields.first() != Some(&"NBR") {
        return None;
    }
    let sector = |text: &str| -> Option<[u8; 2]> {
        let sector: [u8; 2] = text.as_bytes().try_into().ok()?;
        (sector_valid(&sector) && sector != NO_SECTOR).then_some(sector)
    };
    let (peer, op) = match fields {
        ["NBR", peer, "HANDOFF"] => (peer, Some(NeighbourOp::Handoff(NO_SECTOR))),
        ["NBR", peer, "HANDOFF", to] => (peer, sector(to).map(NeighbourOp::Handoff)),
        ["NBR", peer, "POINTOUT"] => (peer, Some(NeighbourOp::PointOut(NO_SECTOR))),
        ["NBR", peer, "POINTOUT", to] => (peer, sector(to).map(NeighbourOp::PointOut)),
        ["NBR", peer, "ACCEPT"] => (peer, Some(NeighbourOp::Accept)),
        ["NBR", peer, "RETRACT"] => (peer, Some(NeighbourOp::Retract)),
        ["NBR", peer, "CANCEL"] => (peer, Some(NeighbourOp::Cancel)),
        ["NBR", peer, "APPROVE"] => (peer, Some(NeighbourOp::Approve)),
        ["NBR", peer, "REFUSE"] => (peer, Some(NeighbourOp::Refuse)),
        _ => return Some(Err(FORM.to_owned())),
    };
    let peer: Option<Unit> = peer.as_bytes().try_into().ok().filter(unit_valid);
    let action = peer.zip(op).map(|(peer, op)| NeighbourAction { peer, op });
    Some(action.ok_or_else(|| FORM.to_owned()))
}

/// The row's name of an entry.
pub fn label(command: &NeighbourCommand) -> String {
    let mut text = format!(
        "NBR UNIT {} {} {} {}",
        command.principal,
        String::from_utf8_lossy(&command.peer),
        command.op.word(),
        name(&command.callsign),
    );
    if let Some(sector) = command.op.sector() {
        let _ = write!(text, " TO {}", String::from_utf8_lossy(&sector));
    }
    text
}

fn name(callsign: &[u8; 8]) -> String {
    let text = String::from_utf8_lossy(callsign);
    text.trim_end_matches(['\0', ' ']).to_owned()
}

/// The `NBR-V1` record of an entry, taken or refused: made from the entry alone.
pub(crate) fn event(
    command: &NeighbourCommand,
    role: Role,
    refusal: Option<&str>,
) -> Result<Event, String> {
    let mut details = format!(
        "NBR-V1\nunit\t{}\nneighbour\t{}\nrequest\t{}\nflight\t{}\ngufi\t{:032x}\n",
        command.principal,
        String::from_utf8_lossy(&command.peer),
        command.op.word(),
        name(&command.callsign),
        command.gufi,
    );
    if let Some(sector) = command.op.sector() {
        let _ = writeln!(details, "sector\t{}", String::from_utf8_lossy(&sector));
    }
    let _ = match refusal {
        None => writeln!(details, "result\taccepted"),
        Some(reason) => writeln!(details, "result\trefused\nrefusal\t{}", clean(reason, 160)),
    };
    let bad = |error| format!("neighbour entry record: {error:?}; REPORT TO TECHNICIAN");
    let (target, target_len) = oa_audit_core::target(label(command).as_bytes()).map_err(bad)?;
    let (details, details_len) = oa_audit_core::details(details.as_bytes()).map_err(bad)?;
    let event = Event {
        principal: command.principal,
        role,
        action: Action::ControllerEntry,
        target,
        target_len,
        time_ns: u64::try_from(command.time_ns).map_err(|_| "the entry has no time".to_owned())?,
        details,
        details_len,
    };
    oa_audit_core::validate_event(&event).map_err(bad)?;
    Ok(event)
}

/// The refusal record of an entry that waited.
pub(crate) fn refusal_event(
    audit: &AlertControlAudit,
    command: &NeighbourCommand,
    reason: &str,
) -> Option<Event> {
    event(command, role(audit, command).ok()?, Some(reason)).ok()
}

/// The role the entry is recorded under.
pub(crate) fn role(audit: &AlertControlAudit, command: &NeighbourCommand) -> Result<Role, String> {
    authorize_principal(&audit.registry, command.principal, Action::ControllerEntry)
        .map_err(|error| format!("the position may not enter it: {error:?}; REPORT TO TECHNICIAN"))
}

pub(crate) fn encode(enc: &mut Enc, command: &NeighbourCommand) {
    enc.u64(command.principal);
    enc.i64(command.time_ns);
    enc.raw(&command.peer);
    enc.u8(command.op.code());
    if let NeighbourOp::Handoff(sector) | NeighbourOp::PointOut(sector) = command.op {
        enc.raw(&sector);
    }
    enc.u128(command.gufi);
    enc.raw(&command.callsign);
    enc.u8(u8::from(command.at.is_some()));
    if let Some(at) = command.at {
        enc.i32(at.lat_udeg);
        enc.i32(at.lon_udeg);
        enc.u16(at.level_100ft);
    }
}

pub(crate) fn decode(dec: &mut Dec<'_>) -> Result<NeighbourCommand, CodecError> {
    let (principal, time_ns, peer) = (dec.u64()?, dec.i64()?, dec.arr()?);
    let op = match dec.u8()? {
        1 => NeighbourOp::Handoff(dec.arr()?),
        2 => NeighbourOp::Accept,
        3 => NeighbourOp::Retract,
        4 => NeighbourOp::PointOut(dec.arr()?),
        5 => NeighbourOp::Cancel,
        6 => NeighbourOp::Approve,
        7 => NeighbourOp::Refuse,
        other => return Err(CodecError::UnknownTag("neighbour entry", other)),
    };
    Ok(NeighbourCommand {
        principal,
        time_ns,
        peer,
        op,
        gufi: dec.u128()?,
        callsign: dec.arr()?,
        at: match dec.u8()? {
            0 => None,
            1 => Some(Place {
                lat_udeg: dec.i32()?,
                lon_udeg: dec.i32()?,
                level_100ft: dec.u16()?,
            }),
            other => return Err(CodecError::UnknownTag("neighbour entry place", other)),
        },
    })
}

impl Interfacility {
    fn named(&self, peer: Unit) -> Option<usize> {
        self.neighbours.iter().position(|n| n.name == peer)
    }

    /// Whether the entry can be made as things are, and why not. Nothing is changed.
    pub(crate) fn check_entry(
        &self,
        flights: &FlightDriver,
        command: &NeighbourCommand,
        positions: Positions<'_>,
    ) -> Result<(), String> {
        let peer = String::from_utf8_lossy(&command.peer);
        let neighbour = self
            .named(command.peer)
            .ok_or_else(|| format!("{peer} is no neighbour of this session; check the name"))?;
        if self.up(neighbour).is_err() {
            return Err(format!("the link to {peer} is not up; coordinate by voice"));
        }
        let key = key_gufi(command.gufi);
        let flight = flight_record(flights, &key)
            .filter(|f| flight_is_live(f) && f.callsign == command.callsign)
            .ok_or("the flight ended or changed its name; SELECT it again")?;
        if flight_id_of(&flight).is_none() {
            return Err("the flight has no callsign, departure and arrival the link can name; coordinate by voice".into());
        }
        if command.op.is_the_owners() {
            self.check_owner(&flight, command.principal, positions)?;
        }
        let open = |wanted: &dyn Fn(&super::Open) -> bool| {
            self.position(neighbour, |o| o.key == key && wanted(o))
                .is_some()
        };
        let refusal = match command.op {
            // The table takes no second offer while it shows one, offered or accepted.
            NeighbourOp::Handoff(_)
                if flight.ho_state != HO_NONE || self.handoff_open(key, false) =>
            {
                "the flight has a handoff open; end that one first"
            }
            NeighbourOp::PointOut(_) if open(&|o| o.hid.is_none() && o.ours) => {
                "a point-out of the flight to it is open; wait for its answer or CANCEL it"
            }
            NeighbourOp::Handoff(_) | NeighbourOp::PointOut(_) => {
                let bound = self.bound.iter().any(|b| b.key == key);
                if command.at.is_none_or(|at| !place_valid(&at)) {
                    "the flight has no position and reported altitude to send; coordinate by voice"
                } else if self.entries(neighbour).len() >= MAX_OPEN
                    || (!bound && self.bound.len() >= MAX_BOUND)
                {
                    "too many flights are in coordination with it; coordinate by voice"
                } else {
                    return Ok(());
                }
            }
            NeighbourOp::Retract if flight.ho_state == HO_ACCEPTED => {
                "it has accepted the handoff; coordinate by voice"
            }
            NeighbourOp::Retract
                if !open(&|o| o.hid.is_some() && o.ours && o.phase == Phase::Offered) =>
            {
                "no handoff of the flight to it is open; check the flight"
            }
            NeighbourOp::Accept
                if !open(&|o| o.hid.is_some() && !o.ours && o.phase == Phase::Offered) =>
            {
                "it has no handoff of the flight open to accept; check the flight"
            }
            NeighbourOp::Cancel
                if !open(&|o| o.hid.is_none() && o.ours && o.phase == Phase::Offered) =>
            {
                "no point-out of the flight to it is open; check the flight"
            }
            NeighbourOp::Approve | NeighbourOp::Refuse
                if !open(&|o| o.hid.is_none() && !o.ours && o.asked.is_none()) =>
            {
                "it has no point-out of the flight open to answer; check the flight"
            }
            _ => return Ok(()),
        };
        Err(refusal.to_owned())
    }

    /// Only the position that has the flight offers it or takes that back; a flight the feed gives
    /// to our facility and to no position is any position's.
    pub(crate) fn check_owner(
        &self,
        flight: &Flight,
        principal: u64,
        positions: Positions<'_>,
    ) -> Result<(), String> {
        if !self.is_of(flight.owner, self.local) {
            return Err("our facility does not have the flight; check the owner".into());
        }
        match positions.holder(flight.owner) {
            Some(at) if u64::from(at) != principal => {
                Err(format!("position {at} has the flight; ask it"))
            }
            _ => Ok(()),
        }
    }

    /// Makes an entry whose record is on the chain. What it sends waits with the bridge's other
    /// frames for the next input of the exchange, and so for that one's record too.
    pub(crate) fn take_entry(
        &mut self,
        now_ns: i64,
        centre: [u8; 4],
        command: &NeighbourCommand,
        flights: &mut FlightDriver,
    ) -> Result<(), IfcError> {
        let n = self.named(command.peer).ok_or(IfcError::NoNeighbour)?;
        let key = key_gufi(command.gufi);
        self.bind_key(flights, centre, key)?;
        let at = command.at.ok_or(IfcError::BadFlight);
        match command.op {
            NeighbourOp::Handoff(to) => self.offer_handoff(n, now_ns, key, at?, to, flights),
            NeighbourOp::Accept => self.accept_handoff(n, now_ns, key, flights),
            NeighbourOp::Retract => self.retract_handoff(n, now_ns, key, flights),
            NeighbourOp::PointOut(to) => self.request_point_out(n, now_ns, key, at?, to, flights),
            NeighbourOp::Cancel => self.cancel_point_out(n, now_ns, key, flights),
            NeighbourOp::Approve => self.decide_point_out(n, now_ns, key, true, flights),
            NeighbourOp::Refuse => self.decide_point_out(n, now_ns, key, false, flights),
        }
    }
}
