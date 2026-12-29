//! Which facility a unit of the flight table is of (OA-IFC-033). The link names a facility by its
//! designator (`KZDC`); the flight feed names it by a code of its own (`ZDC`), which no rule makes
//! from the other (`ZAN` is `PAZA`, and a TRACON's code is no designator at all). So each facility
//! is configured with both, and [`Interfacility::facility`] is the one place that reads the facility
//! of a unit. Everything that asks who has a flight, or who a handoff is between, asks it.

use super::{IfcError, Interfacility, Picture};
use crate::flight::{flight_record, FlightDriver};
use crate::HandoffOperation;
use oa_flight::{flight_is_live, Flight, FlightKey, F_HANDOFF, F_OWNER, HO_ACCEPTED, HO_NONE};
use oa_ifc::{Holder, Unit};

/// A code of the flight feed for a facility, one to four letters and digits, zero padded.
pub type FeedCode = [u8; 4];

const NO_FEED_CODE: &str =
    " HAS NO FLIGHT FEED CODE IN THE CONFIGURATION - LINK NOT STARTED - REPORT TO TECHNICIAN";
const BAD_FEED_CODE: &str =
    " HAS A FLIGHT FEED CODE THAT IS NOT ONE TO FOUR LETTERS AND DIGITS - LINK NOT STARTED - REPORT TO TECHNICIAN";
const CODE_TWICE: &str =
    " IS CONFIGURED TWICE AS A FACILITY OR A FLIGHT FEED CODE - LINK NOT STARTED - REPORT TO TECHNICIAN";

/// Why the configuration of the facilities is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// The facility is given no code of the flight feed.
    NoFeedCode(Unit),
    /// The facility is given something that is no code.
    BadFeedCode(Unit),
    /// The code, or the designator, stands for a facility already.
    Twice(FeedCode),
}

impl core::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let (name, text) = match self {
            Self::NoFeedCode(name) => (name, NO_FEED_CODE),
            Self::BadFeedCode(name) => (name, BAD_FEED_CODE),
            Self::Twice(name) => (name, CODE_TWICE),
        };
        let name = String::from_utf8_lossy(name);
        write!(f, "{}{text}", name.trim_end_matches('\0'))
    }
}

/// A facility as it is configured: its designator on the link, and the codes the flight feed uses
/// for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facility {
    name: Unit,
    codes: Vec<FeedCode>,
}

impl Facility {
    /// A facility with no code is refused: its flights could not be told from another's.
    pub fn new(name: Unit, codes: &[&str]) -> Result<Self, IfcError> {
        let mut held = Vec::with_capacity(codes.len());
        for text in codes {
            let code = feed_code(text).ok_or(ConfigError::BadFeedCode(name))?;
            if held.contains(&code) {
                return Err(ConfigError::Twice(code).into());
            }
            held.push(code);
        }
        if held.is_empty() {
            return Err(ConfigError::NoFeedCode(name).into());
        }
        Ok(Self { name, codes: held })
    }

    pub const fn name(&self) -> Unit {
        self.name
    }

    pub(super) fn codes(&self) -> &[FeedCode] {
        &self.codes
    }

    /// Whether a unit of the table that starts with `code` is of this facility. The bridge writes
    /// the designator, and the feed one of the codes.
    fn is(&self, code: FeedCode) -> bool {
        self.name == code || self.codes.contains(&code)
    }

    /// The designator or a code of this facility that `other` has too.
    fn shared(&self, other: &Self) -> Option<FeedCode> {
        let codes = self.codes.iter().copied();
        core::iter::once(self.name)
            .chain(codes)
            .find(|&code| other.is(code))
    }
}

impl From<ConfigError> for IfcError {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

fn feed_code(text: &str) -> Option<FeedCode> {
    let mut code = [0; 4];
    let valid = |b: &u8| b.is_ascii_uppercase() || b.is_ascii_digit();
    if text.is_empty() || text.len() > code.len() || !text.as_bytes().iter().all(valid) {
        return None;
    }
    for (slot, byte) in code.iter_mut().zip(text.as_bytes()) {
        *slot = *byte;
    }
    Some(code)
}

impl Interfacility {
    /// Refuses a facility one of whose names stands for another already.
    pub(super) fn check_names(&self, facility: &Facility) -> Result<(), IfcError> {
        let known = core::iter::once(&self.own).chain(self.neighbours.iter().map(|n| &n.facility));
        match known.into_iter().find_map(|other| facility.shared(other)) {
            Some(code) => Err(ConfigError::Twice(code).into()),
            None => Ok(()),
        }
    }

    /// The facility of a unit of the flight table: ours or a neighbour's by its designator, another
    /// where the code is nobody's we know, nobody where there is no unit.
    pub(super) fn facility(&self, unit: [u8; 8]) -> Holder {
        let Some(code) = unit.first_chunk::<4>().filter(|_| unit != [0; 8]) else {
            return Holder::Nobody;
        };
        core::iter::once(&self.own)
            .chain(self.neighbours.iter().map(|n| &n.facility))
            .find(|facility| facility.is(*code))
            .map_or(Holder::Another, |facility| Holder::Unit(facility.name))
    }

    /// Whether `unit` is of our facility, by a designator of it.
    pub(crate) fn is_own_unit(&self, unit: [u8; 8]) -> bool {
        self.is_of(unit, self.own.name)
    }

    /// Whether the unit is of the facility `name`, ours or a neighbour's.
    pub(super) fn is_of(&self, unit: [u8; 8], name: Unit) -> bool {
        self.facility(unit) == Holder::Unit(name)
    }

    /// The facility that has the flight: the one that accepted the handoff, till the owner is
    /// written after the accept; from then on the owner.
    pub(super) fn holder(&self, f: &Flight) -> Holder {
        self.facility(if f.ho_state == HO_ACCEPTED && !owner_is_later(f) {
            f.ho_accepted_by
        } else {
            f.owner
        })
    }

    /// Whether a handoff of the table is between us and `peer`, one of us at each end: `true`
    /// when we offered it, `false` when `peer` did. Any other handoff is none of ours.
    pub(super) fn between(&self, peer: Unit, picture: Picture) -> Option<bool> {
        let (state, from, to) = picture;
        if state == HO_NONE {
            None
        } else {
            self.asked_by_us(peer, from, to)
        }
    }

    /// Whether what goes from one unit to another is between us and `peer`: `true` from us.
    pub(super) fn asked_by_us(&self, peer: Unit, from: [u8; 8], to: [u8; 8]) -> Option<bool> {
        if self.is_of(from, self.local) && self.is_of(to, peer) {
            Some(true)
        } else if self.is_of(from, peer) && self.is_of(to, self.local) {
            Some(false)
        } else {
            None
        }
    }

    /// The neighbour a handoff of the table is with, and whether we offered it.
    pub(super) fn with_neighbour(&self, picture: Picture) -> Option<(usize, bool)> {
        (0..self.neighbours.len()).find_map(|n| Some((n, self.between(self.peer(n), picture)?)))
    }

    /// Ends a handoff with a neighbour that the owner has caught up with. The table does it by
    /// itself when the owner is the very unit that was to have the flight (OA-FLT-010); it knows no
    /// facilities, so not when the feed writes another code of it or another of its sectors.
    pub(super) fn caught_up(&mut self, flights: &mut FlightDriver, key: FlightKey) {
        let Some(f) = flight_record(flights, &key).filter(flight_is_live) else {
            return;
        };
        let to = if f.ho_state == HO_ACCEPTED {
            f.ho_accepted_by
        } else {
            f.ho_to
        };
        if owner_is_later(&f)
            && self.facility(f.owner) == self.facility(to)
            && self
                .with_neighbour((f.ho_state, f.ho_from, f.ho_to))
                .is_some()
        {
            self.end_handoff(flights, key, HandoffOperation::Fail);
        }
    }
}

/// Eight bytes of a unit and sector as the flight table holds them: the facility, the sector and
/// `00`, as `CZWG1A00` of the NAM bridges.
pub fn unit8(unit: Unit, sector: [u8; 2]) -> [u8; 8] {
    let mut out = *b"00000000";
    for (slot, byte) in out.iter_mut().zip(unit.iter().chain(sector.iter())) {
        *slot = *byte;
    }
    out
}

/// Whether the owner was written after the last step of the handoff, by the times of the sources.
fn owner_is_later(f: &Flight) -> bool {
    let at = |field: usize| f.stamps.get(field).map_or(0, |s| s.ts_ms);
    at(F_OWNER) > at(F_HANDOFF)
}
