//! The messages of the link to a neighbouring facility: flight plan transfer, handoff (initiate,
//! accept, retract), point-out (request, approve, refuse, cancel), the logical answers to them,
//! the statement of what a side holds of a flight, and the three messages that keep the link itself
//! (OA-IFC-001 to OA-IFC-004).
//!
//! Every field is in [`crate::fields::FIELDS`] with its source or marked UNSOURCED. The message
//! mnemonics and the wire form are ours: no definition of a domestic ERAM or STARS message is
//! public, so the layer is built on the NAM Common Coordination ICD (NAS-IC-21009205 Rev G), whose
//! fields it reuses where the purpose is the same.

/// A facility designator: four characters, `A` to `Z` first, then `A` to `Z` or `0` to `9`.
pub type Unit = [u8; 4];
/// A sector designator: two characters, `A` to `Z` or `0` to `9`.
pub type Sector = [u8; 2];
/// Field 31(b) "00": no sector is designated and the receiving system decides.
pub const NO_SECTOR: Sector = *b"00";

/// Aircraft identification bytes (Field 07(a): ICAO Doc 4444 allows seven).
pub const ACID_BYTES: usize = 7;
/// Route text bytes (ours; the ICD holds a route in a message of up to 1,800 bytes).
pub const ROUTE_BYTES: usize = 64;
/// Message numbers run 000 to 999 and wrap (Field 03(b)).
pub const NUMBER_MODULUS: u16 = 1000;

/// The flight a message is about, named in full by Fields 07, 13 and 16 as every NAM message of
/// a flight repeats them (NAS-IC-21009205 Rev G, Appendix B B.1.3). It is never found by callsign alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlightId {
    /// The aircraft identification, zero padded.
    pub acid: [u8; ACID_BYTES],
    /// The assigned beacon code, four octal digits as a number 0 to 0o7777.
    pub code: u16,
    pub departure: Unit,
    pub destination: Unit,
}

/// Where the flight is, for a handoff or a point-out (Field 32(b) and (e)). The position is whole
/// millionths of a degree (ours; the ICD's is to the nearest second of arc).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub lat_udeg: i32,
    pub lon_udeg: i32,
    /// The reported level in hundreds of feet, 0 to 999.
    pub level_100ft: u16,
}

/// The facility and sector a message is for or from (Field 31(a) and (b)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub unit: Unit,
    pub sector: Sector,
}

/// The route of a plan as text with `.` between its elements (the wire form is ours).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub len: u8,
    pub text: [u8; ROUTE_BYTES],
}

impl Route {
    /// A route from text, or `None` when it is empty, too long or holds a byte other than
    /// `A` to `Z`, `0` to `9`, `.` and `/`.
    pub fn new(text: &[u8]) -> Option<Self> {
        if text.is_empty() || text.len() > ROUTE_BYTES || !text.iter().all(|&b| route_byte(b)) {
            return None;
        }
        let mut route = Self {
            len: u8::try_from(text.len()).ok()?,
            text: [0; ROUTE_BYTES],
        };
        for (slot, &b) in route.text.iter_mut().zip(text) {
            *slot = b;
        }
        Some(route)
    }

    /// The route's bytes.
    pub fn as_bytes(&self) -> &[u8] {
        self.text.get(..usize::from(self.len)).unwrap_or(&[])
    }
}

/// A handoff's own identity (ours): the facility that offered it, the number of its start and a
/// count. Accept, retract, confirm and fail name it, so none of them can act on another handoff of
/// the same flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandoffId {
    pub unit: Unit,
    pub session: u32,
    pub counter: u32,
}

impl HandoffId {
    /// Whether this handoff is a later one of the same flight than `other`: a later count of the
    /// same start of the same facility, or any handoff of another start.
    pub fn is_after(self, other: Self) -> bool {
        self.unit != other.unit || self.session != other.session || self.counter > other.counter
    }
}

/// Who a side says has a flight, or will have it once the handoff it shows accepted is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    /// The side does not hold the flight, or the flight has ended there.
    NotHeld,
    /// The side holds the flight and knows of no owner, now or since it began to look.
    Nobody,
    /// The side holds the flight with no owner, and somebody had it before.
    LetGo,
    /// A facility has it that the side has no designator for.
    Another,
    /// The side holds what looks like this flight under another identity.
    Unlike,
    Unit(Unit),
}

/// A handoff offered and not yet accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer {
    /// The facility that offers it; the other one of the two is offered it.
    pub by: Unit,
    /// The handoff's identity, none for one the side has no exchange for.
    pub id: Option<HandoffId>,
}

/// What a side holds of a flight, as far as the two facilities go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    pub holder: Holder,
    pub offer: Option<Offer>,
}

/// The stamp of one connection of one side's link (ours): the number of the side's start above
/// thirty-two bits, and below them how often its link has been lost or closed. Every message carries
/// its sender's and the one it was sent to, so nothing sent over an earlier connection is taken.
pub type Generation = u64;

/// The number of the start in a generation.
pub const fn session_of(generation: Generation) -> u32 {
    (generation >> 32) as u32
}

/// The generation of the start `session` whose link has been lost `losses` times.
pub const fn generation(session: u32, losses: u32) -> Generation {
    ((session as u64) << 32) | losses as u64
}

/// What the receiver of a request says it now holds. Ours: no NAM acknowledgement (LAM, RLA, PLA)
/// carries a state, only the sector a handoff or point-out was routed to; the state is what lets
/// the sender see that the neighbour's picture differs from the one it sent (OA-IFC-014).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AckState {
    PlanHeld,
    HandoffOffered,
    HandoffAccepted,
    HandoffRetracted,
    PointOutOpen,
    PointOutApproved,
    PointOutRefused,
    PointOutCancelled,
    Alive,
}

impl AckState {
    pub const ALL: [Self; 9] = [
        Self::PlanHeld,
        Self::HandoffOffered,
        Self::HandoffAccepted,
        Self::HandoffRetracted,
        Self::PointOutOpen,
        Self::PointOutApproved,
        Self::PointOutRefused,
        Self::PointOutCancelled,
        Self::Alive,
    ];

    pub const fn digit(self) -> u8 {
        match self {
            Self::PlanHeld => 1,
            Self::HandoffOffered => 2,
            Self::HandoffAccepted => 3,
            Self::HandoffRetracted => 4,
            Self::PointOutOpen => 5,
            Self::PointOutApproved => 6,
            Self::PointOutRefused => 7,
            Self::PointOutCancelled => 8,
            Self::Alive => 9,
        }
    }

    pub fn from_digit(digit: u8) -> Option<Self> {
        Self::ALL.iter().copied().find(|s| s.digit() == digit)
    }
}

/// Why a request was refused. The codes are ours (the NAM LRM codes of Table A-1 belong to NAM).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    /// The message did not parse or broke a field rule.
    Format,
    /// The flight is not one the receiver holds.
    UnknownFlight,
    /// The message does not fit the state of the flight (an accept with no handoff).
    WrongState,
    /// The same exchange is already open.
    Duplicate,
    /// The receiver is not taking the message (inhibited).
    NotAccepting,
    /// The receiver has no room.
    TableFull,
    /// The sector asked for is not one the receiver has.
    UnknownSector,
    /// The handoff was taken back before the accept arrived.
    Retracted,
}

impl RejectReason {
    pub const ALL: [Self; 8] = [
        Self::Format,
        Self::UnknownFlight,
        Self::WrongState,
        Self::Duplicate,
        Self::NotAccepting,
        Self::TableFull,
        Self::UnknownSector,
        Self::Retracted,
    ];

    pub const fn code(self) -> u8 {
        match self {
            Self::Format => 1,
            Self::UnknownFlight => 2,
            Self::WrongState => 3,
            Self::Duplicate => 4,
            Self::NotAccepting => 5,
            Self::TableFull => 6,
            Self::UnknownSector => 7,
            Self::Retracted => 8,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.iter().copied().find(|r| r.code() == code)
    }
}

/// The sixteen kinds of message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Plan,
    HandoffInitiate,
    HandoffAccept,
    HandoffRetract,
    /// The receiver has applied the accept it was told was applied.
    HandoffConfirm,
    /// The sender does not know what became of the handoff: both sides treat it as failed.
    HandoffFail,
    PointOutRequest,
    PointOutApprove,
    PointOutRefuse,
    PointOutCancel,
    Ack,
    Reject,
    LinkRequest,
    LinkAnswer,
    Alive,
    /// What the sender holds of a flight ([`crate::holding`]).
    Holding,
}

/// Whether a kind carries a reference to an earlier message number (Field 03(c)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefRule {
    Required,
    Optional,
    Absent,
}

impl Kind {
    pub const ALL: [Self; 16] = [
        Self::Plan,
        Self::HandoffInitiate,
        Self::HandoffAccept,
        Self::HandoffRetract,
        Self::HandoffConfirm,
        Self::HandoffFail,
        Self::PointOutRequest,
        Self::PointOutApprove,
        Self::PointOutRefuse,
        Self::PointOutCancel,
        Self::Ack,
        Self::Reject,
        Self::LinkRequest,
        Self::LinkAnswer,
        Self::Alive,
        Self::Holding,
    ];

    pub const fn mnemonic(self) -> &'static str {
        match self {
            Self::Plan => "PLN",
            Self::HandoffInitiate => "HOI",
            Self::HandoffAccept => "HOA",
            Self::HandoffRetract => "HOR",
            Self::HandoffConfirm => "HOK",
            Self::HandoffFail => "HOF",
            Self::PointOutRequest => "PRQ",
            Self::PointOutApprove => "PAP",
            Self::PointOutRefuse => "PRF",
            Self::PointOutCancel => "PCN",
            Self::Ack => "ACK",
            Self::Reject => "REJ",
            Self::LinkRequest => "LNQ",
            Self::LinkAnswer => "LNS",
            Self::Alive => "ALV",
            Self::Holding => "HLD",
        }
    }

    pub fn from_mnemonic(text: &[u8]) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|k| k.mnemonic().as_bytes() == text)
    }

    /// Whether the kind is one the application sends and the peer answers with an [`Kind::Ack`] or
    /// a [`Kind::Reject`]: the seven exchanges and the plan.
    pub const fn is_exchange(self) -> bool {
        matches!(
            self,
            Self::Plan
                | Self::HandoffInitiate
                | Self::HandoffAccept
                | Self::HandoffRetract
                | Self::HandoffConfirm
                | Self::HandoffFail
                | Self::PointOutRequest
                | Self::PointOutApprove
                | Self::PointOutRefuse
                | Self::PointOutCancel
        )
    }

    pub const fn reference_rule(self) -> RefRule {
        match self {
            Self::HandoffAccept
            | Self::HandoffRetract
            | Self::PointOutApprove
            | Self::PointOutRefuse
            | Self::PointOutCancel
            | Self::Ack
            | Self::Reject
            | Self::LinkAnswer => RefRule::Required,
            // A statement with a reference answers the statement of that number.
            Self::HandoffInitiate | Self::PointOutRequest | Self::Holding => RefRule::Optional,
            Self::Plan
            | Self::HandoffConfirm
            | Self::HandoffFail
            | Self::LinkRequest
            | Self::Alive => RefRule::Absent,
        }
    }

    /// The state an acknowledgement of an exchange of this kind states (OA-IFC-014).
    pub const fn expected_ack(self) -> Option<AckState> {
        Some(match self {
            Self::Plan => AckState::PlanHeld,
            Self::HandoffInitiate => AckState::HandoffOffered,
            Self::HandoffAccept => AckState::HandoffAccepted,
            Self::HandoffRetract | Self::HandoffFail => AckState::HandoffRetracted,
            Self::HandoffConfirm => AckState::HandoffAccepted,
            Self::PointOutRequest => AckState::PointOutOpen,
            Self::PointOutApprove => AckState::PointOutApproved,
            Self::PointOutRefuse => AckState::PointOutRefused,
            Self::PointOutCancel => AckState::PointOutCancelled,
            Self::Alive => AckState::Alive,
            _ => return None,
        })
    }
}

/// The part of a message that differs by kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    /// The flight plan transfer: the plan as the sender holds it with its estimate at the
    /// boundary (Fields 07, 09, 13, 14, 15 and 16).
    Plan {
        flight: FlightId,
        aircraft: [u8; 4],
        boundary_fix: [u8; 5],
        /// The estimate at the boundary, minutes after 00:00 UTC (0 to 1,439).
        estimate_min: u16,
        level_100ft: u16,
        route: Route,
    },
    HandoffInitiate {
        flight: FlightId,
        id: HandoffId,
        at: Place,
        to: Target,
    },
    HandoffAccept {
        flight: FlightId,
        id: HandoffId,
        by: Target,
    },
    HandoffRetract {
        flight: FlightId,
        id: HandoffId,
        from: Target,
    },
    HandoffConfirm {
        flight: FlightId,
        id: HandoffId,
    },
    HandoffFail {
        flight: FlightId,
        id: HandoffId,
    },
    PointOutRequest {
        flight: FlightId,
        at: Place,
        to: Target,
    },
    PointOutApprove {
        flight: FlightId,
        by: Target,
    },
    PointOutRefuse {
        flight: FlightId,
        by: Target,
    },
    PointOutCancel {
        flight: FlightId,
    },
    Ack {
        state: AckState,
        /// Where a handoff or point-out was routed (Field 31).
        routed: Option<Target>,
        /// The handoff answered, when the answer is to a message that names one.
        id: Option<HandoffId>,
    },
    Reject {
        reason: RejectReason,
        id: Option<HandoffId>,
    },
    LinkRequest,
    LinkAnswer,
    Alive {
        /// The number of the last message heard from the side this probes.
        heard: Option<u16>,
    },
    Holding {
        /// The flight's GUFI, zero when the sender has none for it.
        gufi: u128,
        flight: FlightId,
        /// Which of the sender's statements this is, so an earlier one that arrives late is known.
        count: u32,
        held: Held,
    },
}

impl Body {
    pub const fn kind(&self) -> Kind {
        match self {
            Self::Plan { .. } => Kind::Plan,
            Self::HandoffInitiate { .. } => Kind::HandoffInitiate,
            Self::HandoffAccept { .. } => Kind::HandoffAccept,
            Self::HandoffRetract { .. } => Kind::HandoffRetract,
            Self::HandoffConfirm { .. } => Kind::HandoffConfirm,
            Self::HandoffFail { .. } => Kind::HandoffFail,
            Self::PointOutRequest { .. } => Kind::PointOutRequest,
            Self::PointOutApprove { .. } => Kind::PointOutApprove,
            Self::PointOutRefuse { .. } => Kind::PointOutRefuse,
            Self::PointOutCancel { .. } => Kind::PointOutCancel,
            Self::Ack { .. } => Kind::Ack,
            Self::Reject { .. } => Kind::Reject,
            Self::LinkRequest => Kind::LinkRequest,
            Self::LinkAnswer => Kind::LinkAnswer,
            Self::Alive { .. } => Kind::Alive,
            Self::Holding { .. } => Kind::Holding,
        }
    }

    /// The flight a message is about, `None` for the answers and the link messages.
    pub const fn flight(&self) -> Option<FlightId> {
        match self {
            Self::Plan { flight, .. }
            | Self::HandoffInitiate { flight, .. }
            | Self::HandoffAccept { flight, .. }
            | Self::HandoffRetract { flight, .. }
            | Self::HandoffConfirm { flight, .. }
            | Self::HandoffFail { flight, .. }
            | Self::PointOutRequest { flight, .. }
            | Self::PointOutApprove { flight, .. }
            | Self::PointOutRefuse { flight, .. }
            | Self::PointOutCancel { flight }
            | Self::Holding { flight, .. } => Some(*flight),
            _ => None,
        }
    }

    /// The handoff a message names, when it names one.
    pub const fn handoff(&self) -> Option<HandoffId> {
        match self {
            Self::HandoffInitiate { id, .. }
            | Self::HandoffAccept { id, .. }
            | Self::HandoffRetract { id, .. }
            | Self::HandoffConfirm { id, .. }
            | Self::HandoffFail { id, .. } => Some(*id),
            Self::Ack { id, .. } | Self::Reject { id, .. } => *id,
            _ => None,
        }
    }

    /// The sector an exchange names, when it names one.
    pub const fn target(&self) -> Option<Target> {
        match self {
            Self::HandoffInitiate { to, .. } | Self::PointOutRequest { to, .. } => Some(*to),
            Self::HandoffAccept { by, .. }
            | Self::PointOutApprove { by, .. }
            | Self::PointOutRefuse { by, .. } => Some(*by),
            Self::HandoffRetract { from, .. } => Some(*from),
            _ => None,
        }
    }
}

/// The header of every message (Field 03): who sent it, to whom, its number and the number of
/// the message it answers or belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub from: Unit,
    pub to: Unit,
    pub number: u16,
    pub reference: Option<u16>,
    /// The sender's connection.
    pub from_generation: Generation,
    /// The sender's record of the connection of the side it writes to, none before it has heard it.
    pub to_generation: Option<Generation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    pub header: Header,
    pub body: Body,
}

fn alnum(b: u8) -> bool {
    b.is_ascii_uppercase() || b.is_ascii_digit()
}

fn route_byte(b: u8) -> bool {
    alnum(b) || b == b'.' || b == b'/'
}

/// Four characters, a letter first.
pub fn unit_valid(unit: &Unit) -> bool {
    unit.first().is_some_and(u8::is_ascii_uppercase) && unit.iter().all(|&b| alnum(b))
}

pub fn sector_valid(sector: &Sector) -> bool {
    sector.iter().all(|&b| alnum(b))
}

/// A zero padded text of `min` to `N` characters, the first a letter, the rest letters and digits.
pub fn padded_valid<const N: usize>(text: &[u8; N], min: usize) -> bool {
    let len = text.iter().position(|&b| b == 0).unwrap_or(N);
    len >= min
        && text.first().is_some_and(u8::is_ascii_uppercase)
        && text.iter().take(len).all(|&b| alnum(b))
        && text.iter().skip(len).all(|&b| b == 0)
}

/// The length of a zero padded text.
pub fn padded_len<const N: usize>(text: &[u8; N]) -> usize {
    text.iter().position(|&b| b == 0).unwrap_or(N)
}

pub fn flight_valid(f: &FlightId) -> bool {
    padded_valid(&f.acid, 2)
        && f.code <= 0o7777
        && unit_valid(&f.departure)
        && unit_valid(&f.destination)
}

pub fn place_valid(p: &Place) -> bool {
    p.lat_udeg.unsigned_abs() <= 90_000_000
        && p.lon_udeg.unsigned_abs() <= 180_000_000
        && p.level_100ft <= 999
}

pub fn target_valid(t: &Target) -> bool {
    unit_valid(&t.unit) && sector_valid(&t.sector)
}

/// Whether a message obeys every field rule, which is what [`crate::wire::encode`] requires and
/// [`crate::wire::decode`] returns only for.
pub fn message_valid(m: &Message) -> bool {
    let h = &m.header;
    let reference_ok = match (m.body.kind().reference_rule(), h.reference) {
        (RefRule::Required, Some(r)) => r < NUMBER_MODULUS,
        (RefRule::Optional, Some(r)) => r < NUMBER_MODULUS,
        (RefRule::Optional | RefRule::Absent, None) => true,
        _ => false,
    };
    reference_ok
        && unit_valid(&h.from)
        && unit_valid(&h.to)
        && h.number < NUMBER_MODULUS
        && session_of(h.from_generation) != 0
        && h.to_generation.is_none_or(|g| session_of(g) != 0)
        && body_valid(&m.body)
        && match &m.body {
            Body::Holding { held, .. } => held_valid(held, h),
            _ => true,
        }
}

/// Whether a statement names real units, and an offer only between the two facilities and only of a
/// flight the side holds.
fn held_valid(held: &Held, h: &Header) -> bool {
    let holder = match &held.holder {
        Holder::Unit(unit) => unit_valid(unit),
        Holder::Nobody | Holder::LetGo | Holder::Another => true,
        Holder::NotHeld | Holder::Unlike => held.offer.is_none(),
    };
    holder
        && held.offer.is_none_or(|o| {
            (o.by == h.from || o.by == h.to)
                && o.id.is_none_or(|id| id_valid(&id) && id.unit == o.by)
        })
}

fn body_valid(body: &Body) -> bool {
    match body {
        Body::Plan {
            flight,
            aircraft,
            boundary_fix,
            estimate_min,
            level_100ft,
            route,
        } => {
            flight_valid(flight)
                && padded_valid(aircraft, 2)
                && padded_valid(boundary_fix, 2)
                && *estimate_min < 1440
                && *level_100ft <= 999
                && Route::new(route.as_bytes()) == Some(*route)
        }
        Body::HandoffInitiate { flight, id, at, to } => {
            flight_valid(flight) && id_valid(id) && place_valid(at) && target_valid(to)
        }
        Body::PointOutRequest { flight, at, to } => {
            flight_valid(flight) && place_valid(at) && target_valid(to)
        }
        Body::HandoffAccept { flight, id, by: t }
        | Body::HandoffRetract {
            flight,
            id,
            from: t,
        } => flight_valid(flight) && id_valid(id) && target_valid(t),
        Body::HandoffConfirm { flight, id } | Body::HandoffFail { flight, id } => {
            flight_valid(flight) && id_valid(id)
        }
        Body::PointOutApprove { flight, by: t } | Body::PointOutRefuse { flight, by: t } => {
            flight_valid(flight) && target_valid(t)
        }
        Body::PointOutCancel { flight } => flight_valid(flight),
        Body::Ack { routed, id, .. } => {
            routed.as_ref().is_none_or(target_valid) && id.as_ref().is_none_or(id_valid)
        }
        Body::Reject { id, .. } => id.as_ref().is_none_or(id_valid),
        Body::Alive { heard } => heard.is_none_or(|n| n < NUMBER_MODULUS),
        Body::Holding { flight, .. } => flight_valid(flight),
        Body::LinkRequest | Body::LinkAnswer => true,
    }
}

fn id_valid(id: &HandoffId) -> bool {
    unit_valid(&id.unit) && id.session != 0
}
