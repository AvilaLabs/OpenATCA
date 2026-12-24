//! The exchange of facilities, explored exhaustively (row w4-17, OA-IFC-026, OA-IFC-032). Two
//! bridges, or three, each with its own flight table, are joined by a wire the test controls. Every
//! sequence of an action set is run to the depth given, and after each one the wire is healed,
//! everything is let run past the time of the standing check, and the state at rest is judged. For
//! each flight and each two neighbours the judge says who has the flight on each side, and whether
//! an offer is open between the two and which way. Who has it is told from what happened to the
//! side's record in order ([`Side::see`]): the last of an accept and an owner written, whichever
//! came later. It is not the bridge's rule read back. Two third facilities are taken for one. If
//! they differ, each controller must have been told that they do, by a notice of the check
//! (`CHECK`) since either belief last changed, and each table must have the handoff marked in doubt.
//! No doubt or notice from before is an excuse, and one that comes later than [`TOLD_BY_S`] is none. If they do not differ, no mark may be left, but
//! for one a side restarted with, which only a controller or a source can end. A side
//! whose record has ended must only not be thought to have the flight. A handoff with a third unit
//! is none of the exchange's and must not be in doubt.
//! So that the property cannot be met by doubting everything, a run with nothing lost must end
//! with the tables agreeing, and no notice of the check may be given while they have never differed
//! and nothing was lost or held on the way.
//!
//! The sources of each table write at the clock the bridge is given, stepped back or not.
//!
//! The sets, each starting with our offer unless said, and what each covers:
//!
//! * `wire`: offer, retract, accept; the oldest frame of a direction delivered, dropped or sent
//!   twice, the second overtaking it; a direction losing everything, or everything but the probes;
//!   a reply time or a silence long enough to lose the link; the neighbour restarting.
//! * `two`: the same for two flights.
//! * `records`: what happens to a flight's record with a handoff under way: the code amended and
//!   the flight bound again on either side, the flight ended on either side, the clock stepping
//!   back; with loss and a wait long enough to end a retry chain.
//! * `back`: either side restarting and binding its flights after its first tick; control taken
//!   after an accept and the handoff offered back.
//! * `after`: from an offer delivered and acknowledged: accept and retract, with a time in which
//!   only the link's own frames get through, so that one side can give up what the other never
//!   hears of while the link stays up.
//! * `split`: both tables holding their own facility as the owner, so both offer.
//! * `cancel`: from an offer delivered and acknowledged: the accept, and either controller
//!   cancelling the handoff in its own table, before or after it.
//! * `owner`: from an accept confirmed: the take entered in one table only, either controller
//!   cancelling, a cancel and an offer of the same handoff written between two calls, a settling
//!   by either controller, and either side restarting with its flights bound only later.
//! * `third`: either table taking a handoff with a unit that is not our neighbour, among offers,
//!   accepts and cancels.
//! * `clock`: the clock stepping back with a handoff under way, then records written at the
//!   clock's own time.
//! * `neighbours`: two neighbours at once, the flight offered to one and the other.
//! * `feed`: both tables with their owner from the flight feed, in the feed's codes and with a
//!   sector; the feed writing any facility, one unknown to both among them, to either table at any
//!   point of a handoff.
//! * `unowned`: no owner in either table till the feed writes one; either record ending.
//! * `alone`: a flight only we have bound, ending on either side, the feed writing its owner, with loss
//!   and the link lost. What changes after it ended here is not judged: neither side has it bound.
//! * `served`: the clock of one side stepping forward or both back, and a stall of both, with nothing
//!   lost and the feed giving the flight to the neighbour on its own table.
//! * `crowd`: more flights than a neighbour's share of the notices, with the neighbours of a side
//!   made up to the most there can be, and the feed writing the owner of all of them at once.
//! * `points` (starting with our request): point-outs asked of one sector and another, approved,
//!   refused and cancelled, with loss. Judged while none has timed out: the two books hold the same
//!   point-outs open, or both controllers have been told.
//!
//! `OA_IFC_DEPTH` sets the depth of every set (`owner`, `unowned`, `alone` and `served`, the largest, are run to one less, `crowd` to two). Beyond it, orders of [`LENGTH`] actions drawn from
//! all of them are run from [`SEEDS`] seeds, and from [`LONG_SEEDS`] when asked for by name.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
// The flight's number names its key, its GUFI and its callsign alike.
#![allow(clippy::needless_range_loop)]

#[path = "common/facility.rs"]
mod facility;
use facility::facility;

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use oa_flight::{
    key_gufi, po_due, po_open, FlightKey, PoSubject, DOUBT_HANDOFF, HO_ACCEPTED, HO_NONE,
    HO_OFFERED,
};
use oa_ifc::{Holder, Kind, Place};
use oa_regional_session::flight::{
    flight_apply_event, flight_driver_new, flight_pointouts, flight_view_for_gufi, FlightDriver,
    FlightDriverConfig, SharedFlightView,
};
use oa_regional_session::interfacility::{unit8, Interfacility, MAX_NEIGHBOURS};
use oa_regional_session::{
    EventKind, FlightOperation, HandoffOperation, Identity, NormalizedEvent, SourceKind,
};

/// The default depth.
const DEPTH: usize = 6;
/// The actions of a random order, and how many orders are run by default and when asked for.
const LENGTH: usize = 24;
const SEEDS: u64 = 20_000;
const LONG_SEEDS: u64 = 4_000_000;
/// After the wire is healed a run goes on past the second telling of the standing check
/// (38 s, then every 60 s) at half speed for the time a clock stepped back.
const HEALED_S: usize = 150;
/// The time in which both controllers must have been told of a difference, from when it arose or the
/// wire was healed: the 60 s after a telling just before, the link coming up, and two ticks for more
/// flights than have room in one. Twice that after a clock stepped back.
const TOLD_BY_S: usize = 75;
/// The start of a notice of the standing check.
const TOLD: &str = "CHECK";

const US: [u8; 4] = *b"KZMP";
const THEM: [u8; 4] = *b"KZDC";
const OTHER: [u8; 4] = *b"CZWG";
/// A unit that is no neighbour of anyone here.
const THIRD: [u8; 4] = *b"CZUL";
const NS: i64 = 1_000_000;
/// The most flights of a world: more than a neighbour's share of the notices among the most
/// neighbours, which is four.
const FLIGHTS: usize = 6;
const CALLSIGNS: [&[u8; 8]; FLIGHTS] = [
    b"DLH499\0\0",
    b"DLH500\0\0",
    b"DLH501\0\0",
    b"DLH502\0\0",
    b"DLH503\0\0",
    b"DLH504\0\0",
];

/// The feed's codes for the facilities of [`UNITS`], and for one that nobody here has configured.
const FEED: [[u8; 4]; 4] = [*b"ZMP\0", *b"ZDC\0", *b"ZWG\0", *b"ZNY\0"];
/// The place of the last in [`FEED`].
const UNKNOWN: usize = 3;

/// A bridge as it is after its `start`th start.
fn bridge(local: [u8; 4], start: u32) -> Interfacility {
    Interfacility::new(facility(local), 100, start)
}

fn add_neighbour(ifc: &mut Interfacility, peer: [u8; 4]) {
    ifc.add_neighbour(facility(peer)).expect("a neighbour");
}

/// With many flights, the other places among the neighbours are taken by facilities that are never
/// heard, so that the room for the notices of the one that is there is the least it can be.
fn fill(ifc: &mut Interfacility, flights: usize) {
    if flights == FLIGHTS {
        for place in (b'A'..).take(MAX_NEIGHBOURS - ifc.neighbour_count()) {
            add_neighbour(ifc, [b'C', b'Z', b'Q', place]);
        }
    }
}

/// The facility of a unit as a table has it, by its designator where it is one of ours.
fn of(unit: [u8; 8]) -> Option<[u8; 4]> {
    let code = [unit[0], unit[1], unit[2], unit[3]];
    let known = (0..UNITS.len()).find(|&i| FEED[i] == code);
    (unit != [0; 8]).then(|| known.map_or(code, |i| UNITS[i]))
}

/// The feed says that a facility of [`FEED`] has the flight, in a sector of its own.
fn fed(who: usize) -> FlightOperation {
    FlightOperation::SetOwnerFromFeed {
        unit_code: FEED[who],
        sector_code: [*b"08\0\0", *b"42\0\0", *b"11\0\0", *b"21\0\0"][who],
    }
}

/// Who each table has as the owner at the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    /// Sector 07 of ours, by our designator.
    Ours,
    /// Each its own facility.
    Split,
    /// Sector 07 of ours, as the feed writes it.
    Feed,
    Nobody,
}

impl Owner {
    fn operation(self, local: [u8; 4]) -> Option<FlightOperation> {
        let unit = unit8(if self == Self::Split { local } else { US }, *b"07");
        match self {
            Self::Ours | Self::Split => Some(FlightOperation::SetOwner { unit }),
            Self::Feed => Some(FlightOperation::SetOwnerFromFeed {
                unit_code: FEED[US_SIDE],
                sector_code: *b"07\0\0",
            }),
            Self::Nobody => None,
        }
    }
}

fn gufi(flight: usize) -> u128 {
    1_000 + flight as u128
}

/// Writes one operation of the facility's own sources to its table; whether it was taken.
fn write(
    driver: &mut FlightDriver,
    local: [u8; 4],
    flight: usize,
    at_ns: i64,
    sequence: u64,
    operation: FlightOperation,
) -> bool {
    let event = NormalizedEvent {
        source_message_id: None,
        receipt_ns: at_ns,
        input_receipt_ns: at_ns,
        source_ns: at_ns,
        sequence,
        source: SourceKind::Flight,
        identity: Identity {
            flight_gufi: gufi(flight),
            aircraft_address: 0x00ab_0000 + flight as u32,
        },
        centre: local,
        kind: EventKind::Flight(operation),
    };
    flight_apply_event(driver, &event).is_ok_and(|o| o.adapter_refusal.is_none())
}

/// A table whose flights have `owner`.
fn table(local: [u8; 4], owner: Owner, flights: usize) -> FlightDriver {
    let mut driver = flight_driver_new(FlightDriverConfig {
        flight_capacity: flights.max(4),
        refusal_log_capacity: 4,
        conflict_log_capacity: 4,
    })
    .expect("bounded driver");
    let mut dep = [0u8; 12];
    dep[..4].copy_from_slice(b"KMSP");
    let mut arr = [0u8; 12];
    arr[..4].copy_from_slice(b"KBWI");
    let mut sequence = 0;
    for flight in 0..flights {
        for operation in [
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
            FlightOperation::SetAddress,
            FlightOperation::SetIdentity {
                callsign: *CALLSIGNS[flight],
                departure: dep,
                arrival: arr,
            },
            FlightOperation::SetBeacon {
                code: 0o2543 + flight as u16,
            },
        ]
        .into_iter()
        .chain(owner.operation(local))
        {
            sequence += 1;
            let at = sequence as i64 * NS;
            assert!(
                write(&mut driver, local, flight, at, sequence, operation),
                "{operation:?}"
            );
        }
    }
    driver
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Offer(usize, usize),
    Retract(usize, usize),
    Accept(usize, usize),
    Deliver(usize),
    Overtake(usize),
    Drop(usize),
    /// Long enough to end a retry chain, with only the link's own frames getting through.
    Unheard,
    Twice(usize),
    Cut(usize),
    LoseExchanges(usize),
    Wait,
    Silence,
    /// Long enough for a message to be sent for the last time and given up.
    Long,
    /// Long enough for the standing check to tell of a difference, with every frame delivered.
    Talk,
    Restart(usize),
    /// The side's record takes another code, and the flight is bound again.
    Amend(usize, usize),
    End(usize, usize),
    /// The neighbour takes control of the flight it accepted, on both records.
    Take(usize),
    /// The same, on one side's record only.
    TakeOn(usize, usize),
    /// The side restarts and its flights are not bound again until [`Action::Bind`], or until
    /// the wire is about to be healed.
    RestartUnbound(usize),
    Bind(usize),
    /// The side's controller says the handoff is settled.
    Settle(usize, usize),
    /// The side's sources cancel the handoff its table shows and offer it again to the same unit,
    /// with no call of the bridge between.
    CancelAndOffer(usize, usize),
    ClockBack,
    /// The clock of one side alone steps forward by a minute.
    Step(usize),
    /// Neither side is called for longer than the check waits.
    Stall,
    /// The side's controller cancels the handoff its table shows.
    Cancel(usize, usize),
    /// The side's table takes a handoff with a unit that is not a neighbour.
    Third(usize),
    /// Our offer to the second neighbour, and our retraction of one to it.
    OfferOther,
    RetractOther,
    PointOut,
    /// Another point-out of the flight, to another sector of the same neighbour.
    PointOutElsewhere,
    /// The neighbour approves or refuses the point-out.
    Decide(bool),
    CancelPointOut,
    /// The feed writes the owner of the side's flight: the facility of [`FEED`] at that place.
    Feed(usize, usize, usize),
    /// The same of every flight of the side.
    FeedAll(usize, usize),
}

/// How often an action may be in one sequence.
fn limit(action: Action) -> usize {
    match action {
        Action::Offer(..)
        | Action::Accept(..)
        | Action::Drop(_)
        | Action::Overtake(_)
        | Action::Talk
        | Action::PointOut => 2,
        Action::Deliver(_) => usize::MAX,
        Action::Wait => 3,
        _ => 1,
    }
}

const US_SIDE: usize = 0;
const THEM_SIDE: usize = 1;

/// One set of actions: how many flights, who the tables have as the owner, and what may
/// happen.
#[derive(Clone)]
struct Set {
    name: &'static str,
    flights: usize,
    owner: Owner,
    neighbours: usize,
    /// Only we bind the flight.
    alone: bool,
    /// The point-out books are judged, while nothing in them has timed out.
    points: bool,
    /// What a sequence starts with when nothing has happened before it.
    first: Action,
    /// What has happened before the first action of a sequence.
    start: Vec<Action>,
    actions: Vec<Action>,
}

fn handoffs(flights: usize, sides: &[usize]) -> Vec<Action> {
    let mut all = Vec::new();
    for f in 0..flights {
        for &side in sides {
            all.extend([Action::Offer(side, f), Action::Retract(side, f)]);
            all.push(Action::Accept(1 - side, f));
        }
    }
    all
}

fn faults() -> Vec<Action> {
    let mut all = Vec::new();
    for d in 0..2 {
        all.extend([
            Action::Deliver(d),
            Action::Drop(d),
            Action::Overtake(d),
            Action::Twice(d),
            Action::LoseExchanges(d),
            Action::Cut(d),
        ]);
    }
    all.extend([Action::Wait, Action::Silence, Action::Restart(THEM_SIDE)]);
    all
}

/// Our offer accepted, applied on both sides and confirmed, with nothing left on the way.
fn accepted() -> Vec<Action> {
    vec![
        Action::Offer(US_SIDE, 0),
        Action::Deliver(0),
        Action::Deliver(1),
        Action::Accept(THEM_SIDE, 0),
        Action::Deliver(1),
        Action::Deliver(0),
        Action::Deliver(1),
        Action::Deliver(0),
    ]
}

/// What can be done with point-outs, and to their messages.
fn point_outs() -> Vec<Action> {
    let mut all = vec![
        Action::PointOut,
        Action::PointOutElsewhere,
        Action::Decide(true),
        Action::Decide(false),
        Action::CancelPointOut,
    ];
    for d in 0..2 {
        all.extend([
            Action::Deliver(d),
            Action::Drop(d),
            Action::Twice(d),
            Action::LoseExchanges(d),
        ]);
    }
    all.extend([Action::Silence, Action::Restart(THEM_SIDE)]);
    all
}

/// The sets in which the feed writes the owners.
fn feed_set(name: &'static str) -> Set {
    let mut flights = 1;
    let (owner, start, actions) = if name == "crowd" {
        flights = FLIGHTS;
        let mut all = vec![Action::Talk, Action::Long];
        for d in 0..2 {
            all.push(Action::LoseExchanges(d));
            all.extend([US_SIDE, THEM_SIDE, UNKNOWN].map(|who| Action::FeedAll(d, who)));
        }
        (Owner::Feed, vec![Action::Talk], all)
    } else if name == "alone" {
        let mut all = vec![Action::Talk, Action::Long, Action::Cut(0)];
        for d in 0..2 {
            all.extend([Action::LoseExchanges(d), Action::End(d, 0)]);
            all.extend([US_SIDE, THEM_SIDE, UNKNOWN].map(|who| Action::Feed(d, 0, who)));
        }
        (Owner::Feed, vec![Action::Talk], all)
    } else if name == "served" {
        let mut all = vec![Action::Talk, Action::Stall, Action::ClockBack];
        for d in 0..2 {
            all.extend([Action::Step(d), Action::Deliver(d)]);
        }
        all.push(Action::Feed(THEM_SIDE, 0, THEM_SIDE));
        (Owner::Feed, vec![Action::Talk], all)
    } else if name == "feed" {
        let mut all = handoffs(1, &[US_SIDE]);
        for d in 0..2 {
            all.extend([
                Action::Deliver(d),
                Action::LoseExchanges(d),
                Action::Feed(d, 0, THEM_SIDE),
                Action::Feed(d, 0, UNKNOWN),
            ]);
        }
        all.extend([Action::Feed(US_SIDE, 0, US_SIDE), Action::Long]);
        (Owner::Feed, Vec::new(), all)
    } else {
        let mut all = vec![Action::Talk, Action::Offer(US_SIDE, 0)];
        for d in 0..2 {
            all.extend([Action::LoseExchanges(d), Action::End(d, 0)]);
            all.extend([US_SIDE, THEM_SIDE, UNKNOWN].map(|who| Action::Feed(d, 0, who)));
        }
        (Owner::Nobody, vec![Action::Talk], all)
    };
    Set {
        name,
        flights,
        owner,
        neighbours: 1,
        alone: name == "alone",
        points: false,
        first: Action::Offer(US_SIDE, 0),
        start,
        actions,
    }
}

fn set(name: &'static str) -> Set {
    let mut flights = 1;
    let mut owner = Owner::Ours;
    let mut neighbours = 1;
    let mut points = false;
    let mut first = Action::Offer(US_SIDE, 0);
    let mut start = Vec::new();
    let delivered = vec![
        Action::Offer(US_SIDE, 0),
        Action::Deliver(0),
        Action::Deliver(1),
    ];
    let actions = match name {
        "wire" => [handoffs(1, &[US_SIDE]), faults()].concat(),
        "two" => {
            flights = 2;
            [handoffs(2, &[US_SIDE]), faults()].concat()
        }
        "records" => {
            let mut all = handoffs(1, &[US_SIDE]);
            for d in 0..2 {
                all.extend([
                    Action::Deliver(d),
                    Action::LoseExchanges(d),
                    Action::Amend(d, 0),
                    Action::End(d, 0),
                ]);
            }
            all.extend([Action::Long, Action::ClockBack]);
            all
        }
        "back" => {
            let mut all = handoffs(1, &[US_SIDE, THEM_SIDE]);
            for d in 0..2 {
                all.extend([
                    Action::Deliver(d),
                    Action::LoseExchanges(d),
                    Action::Restart(d),
                ]);
            }
            all.extend([Action::Long, Action::Take(0)]);
            all
        }
        "cancel" => {
            start = delivered;
            let mut all = vec![
                Action::Accept(THEM_SIDE, 0),
                Action::Cancel(US_SIDE, 0),
                Action::Cancel(THEM_SIDE, 0),
            ];
            for d in 0..2 {
                all.extend([
                    Action::Deliver(d),
                    Action::LoseExchanges(d),
                    Action::Restart(d),
                ]);
            }
            all.extend([Action::Long, Action::Offer(US_SIDE, 0)]);
            all
        }
        "owner" => {
            start = accepted();
            let mut all = vec![Action::Long, Action::Talk, Action::Offer(US_SIDE, 0)];
            for d in 0..2 {
                all.extend([
                    Action::TakeOn(d, 0),
                    Action::Cancel(d, 0),
                    Action::CancelAndOffer(d, 0),
                    Action::Settle(d, 0),
                    Action::RestartUnbound(d),
                    Action::LoseExchanges(d),
                ]);
            }
            all
        }
        "third" => {
            let mut all = handoffs(1, &[US_SIDE]);
            for d in 0..2 {
                all.extend([Action::Cancel(d, 0), Action::Third(d), Action::Deliver(d)]);
            }
            all.push(Action::LoseExchanges(THEM_SIDE));
            all
        }
        "clock" => {
            start = delivered;
            vec![
                Action::ClockBack,
                Action::Long,
                Action::Accept(THEM_SIDE, 0),
                Action::Retract(US_SIDE, 0),
                Action::Offer(US_SIDE, 0),
                Action::Amend(US_SIDE, 0),
                Action::Cancel(US_SIDE, 0),
                Action::Cancel(THEM_SIDE, 0),
                Action::Deliver(0),
                Action::Deliver(1),
            ]
        }
        "neighbours" => {
            neighbours = 2;
            let mut all = handoffs(1, &[US_SIDE]);
            all.extend([
                Action::OfferOther,
                Action::RetractOther,
                Action::Accept(2, 0),
                Action::Cancel(US_SIDE, 0),
            ]);
            for d in 0..4 {
                all.push(Action::Deliver(d));
            }
            all.push(Action::LoseExchanges(3));
            all
        }
        "feed" | "unowned" | "crowd" | "alone" | "served" => return feed_set(name),
        "points" => {
            points = true;
            first = Action::PointOut;
            point_outs()
        }
        "after" => {
            start = delivered;
            let mut all = vec![Action::Accept(THEM_SIDE, 0), Action::Retract(US_SIDE, 0)];
            for d in 0..2 {
                all.extend([Action::Deliver(d), Action::LoseExchanges(d)]);
            }
            all.extend([Action::Unheard, Action::Long, Action::Offer(US_SIDE, 0)]);
            all
        }
        _ => {
            owner = Owner::Split;
            let mut all = handoffs(1, &[US_SIDE, THEM_SIDE]);
            for d in 0..2 {
                all.extend([Action::Deliver(d), Action::Drop(d), Action::Twice(d)]);
            }
            all.push(Action::Long);
            all
        }
    };
    Set {
        name,
        flights,
        owner,
        neighbours,
        alone: false,
        points,
        first,
        start,
        actions,
    }
}

/// What a side believes of a flight, as far as one neighbour goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Belief {
    /// The facility that has the flight or has accepted it, none when the record has ended or has
    /// had no owner.
    holder: Option<[u8; 4]>,
    /// The record stands with no owner, and the other side was heard to say that somebody had it.
    let_go: bool,
    /// The facility that has offered it to the other of the two, while the offer is open.
    offered_by: Option<[u8; 4]>,
}

/// Whether two facilities hold beliefs that cannot both be so. One whose record has ended or has no
/// owner need only not be thought to have the flight; with no owner on either side nobody may be
/// known to have had it. Two third facilities may be one: a side cannot say which it means.
fn apart(a: Belief, a_unit: [u8; 4], b: Belief, b_unit: [u8; 4]) -> bool {
    let holders = match (a.holder, b.holder) {
        (Some(x), Some(y)) => x != y && [x, y].iter().any(|z| [a_unit, b_unit].contains(z)),
        (Some(x), None) => x == b_unit,
        (None, Some(y)) => y == a_unit,
        (None, None) => a.let_go || b.let_go,
    };
    holders || a.offered_by != b.offered_by
}

struct Side {
    ifc: Interfacility,
    flights: FlightDriver,
    /// When this side's controller was first told of each flight with each neighbour since either
    /// side's belief of it last changed. A neighbour has only the first.
    told: [[Option<usize>; FLIGHTS]; 2],
    /// The same of its point-outs.
    po_told: bool,
    ended: [bool; FLIGHTS],
    /// Its flights are not bound again yet, but for one bound by an amendment.
    unbound: bool,
    bound: [bool; FLIGHTS],
    /// Its flights are never bound: the other side alone has them.
    never_binds: bool,
    /// The flights its table had in doubt when it last restarted, till the mark is off. The new
    /// start does not know who set the mark, which may be a source of its own, and leaves it.
    marked_before: [bool; FLIGHTS],
    starts: u32,
    sequence: u64,
    /// What happened to each flight's record, as far as who has it goes.
    past: [Past; FLIGHTS],
    /// Whether each neighbour was heard to say that somebody had the flight, since it was bound.
    heard: [[bool; FLIGHTS]; 2],
}

/// Who has a flight by the events of its record.
#[derive(Clone, Copy, Debug, Default)]
struct Past {
    has: Option<[u8; 4]>,
    owner: [u8; 8],
    accepted: Option<[u8; 8]>,
}

impl Side {
    /// Takes in what a step did to the flight's record. An accept gives the flight to the unit that
    /// accepted; an owner written later gives it to the owner; an accept taken back leaves it with
    /// the owner it had. A table takes no write older than its last, so the order of the steps is
    /// the order of the times, whatever the clock did.
    fn see(&mut self, flight: usize, view: &SharedFlightView) {
        let past = &mut self.past[flight];
        let accepted = (view.handoff_state == HO_ACCEPTED).then_some(view.handoff_accepted_by);
        if (past.owner, past.accepted) == (view.owner_unit, accepted) {
            return;
        }
        past.has = of(match accepted {
            Some(unit) if past.accepted != accepted => unit,
            _ => view.owner_unit,
        });
        past.owner = view.owner_unit;
        past.accepted = accepted;
    }
}

struct World {
    /// Ours, then each neighbour's.
    sides: Vec<Side>,
    /// The frames on their way, by direction: 0 is ours to the first neighbour, 1 its to ours,
    /// and so on for the second.
    wire: [VecDeque<Vec<u8>>; 4],
    cut: [bool; 4],
    lose_exchanges: [bool; 4],
    flights: usize,
    now_ms: i64,
    /// Ours and the neighbour's belief of each flight, for each pair, as last seen.
    beliefs: [[Option<[Belief; 2]>; FLIGHTS]; 2],
    /// The seconds gone by, whatever the clock did, and at which each of the beliefs last changed and
    /// the wire was healed.
    gone_s: usize,
    changed_s: [[usize; FLIGHTS]; 2],
    healed_s: usize,
    stepped_back: bool,
    /// How far the clock of each side is ahead of the time.
    ahead_ms: [i64; 3],
    /// Nothing was lost or held on the way, and the two have never differed.
    smooth: bool,
    /// The check told of a flight all the same.
    told_for_nothing: bool,
    /// Only our side binds the flights, those that have ended there, and those of them of which
    /// something changed since, or that a new start of ours knows nothing of: no side checks them.
    alone: bool,
    over: [bool; FLIGHTS],
    unchecked: [bool; FLIGHTS],
    /// The longest the judge found a controller to have waited to be told.
    longest_s: usize,
}

const UNITS: [[u8; 4]; 3] = [US, THEM, OTHER];

/// The direction from a side to the other end of one of its links.
fn direction(from: usize, neighbour: usize) -> usize {
    if from == US_SIDE {
        2 * neighbour
    } else {
        2 * (from - 1) + 1
    }
}

fn key(flight: usize) -> FlightKey {
    key_gufi(gufi(flight))
}

fn bind(side: &mut Side, local: [u8; 4], flight: usize) {
    if side.never_binds {
        return;
    }
    let subject = PoSubject {
        gufi: gufi(flight),
        address: 0x00ab_0000 + flight as u32,
        centre: local,
        plan_id: *b"PLAN00000001",
    };
    // A flight that has ended or has no identity to name is not bound.
    let done = side.ifc.bind(&side.flights, key(flight), subject).is_ok();
    // What was heard is kept from when the flight was first bound; binding it again changes nothing.
    if done && !std::mem::replace(&mut side.bound[flight], true) {
        side.heard.iter_mut().for_each(|link| link[flight] = false);
    }
}

impl World {
    fn new(flights: usize, owner: Owner, neighbours: usize, alone: bool) -> Self {
        let side = |local: [u8; 4]| Side {
            ifc: bridge(local, 1),
            flights: table(local, owner, flights),
            told: [[None; FLIGHTS]; 2],
            po_told: false,
            ended: [false; FLIGHTS],
            unbound: false,
            bound: [false; FLIGHTS],
            never_binds: alone && local != US,
            marked_before: [false; FLIGHTS],
            starts: 1,
            sequence: 100,
            past: [Past::default(); FLIGHTS],
            heard: [[false; FLIGHTS]; 2],
        };
        let mut sides = vec![side(US), side(THEM)];
        if neighbours == 2 {
            sides.push(side(OTHER));
        }
        let mut world = Self {
            sides,
            wire: std::array::from_fn(|_| VecDeque::new()),
            cut: [false; 4],
            lose_exchanges: [false; 4],
            flights,
            now_ms: 100_000,
            beliefs: [[None; FLIGHTS]; 2],
            gone_s: 0,
            changed_s: [[0; FLIGHTS]; 2],
            healed_s: 0,
            stepped_back: false,
            ahead_ms: [0; 3],
            smooth: true,
            told_for_nothing: false,
            alone,
            over: [false; FLIGHTS],
            unchecked: [false; FLIGHTS],
            longest_s: 0,
        };
        for i in 0..world.sides.len() {
            let side = &mut world.sides[i];
            let peers = if i == US_SIDE {
                &UNITS[1..=neighbours]
            } else {
                &UNITS[..1]
            };
            for &peer in peers {
                add_neighbour(&mut side.ifc, peer);
            }
            fill(&mut side.ifc, flights);
            for f in 0..flights {
                bind(side, UNITS[i], f);
            }
        }
        for i in 0..world.sides.len() {
            let now = world.now_ms * NS;
            for n in 0..if i == US_SIDE { neighbours } else { 1 } {
                world.sides[i].ifc.open(n, now).expect("open");
            }
        }
        world.pump();
        world.deliver_all();
        world
    }

    /// The handoff as the side's table shows it: state, from and to, and whether it is in doubt.
    fn view(&mut self, side: usize, flight: usize) -> ((u8, [u8; 8], [u8; 8]), bool) {
        let view = self.record_of(side, flight);
        (
            (view.handoff_state, view.handoff_from, view.handoff_to),
            view.doubt & DOUBT_HANDOFF != 0,
        )
    }

    fn record_of(&mut self, side: usize, flight: usize) -> SharedFlightView {
        flight_view_for_gufi(
            &mut self.sides[side].flights,
            gufi(flight),
            UNITS[side],
            i64::MAX,
        )
        .expect("held")
    }

    /// What the side believes of the flight, as far as it and `peer` go.
    fn belief(&mut self, side: usize, flight: usize, peer: [u8; 4]) -> Belief {
        let view = self.record_of(side, flight);
        if self.sides[side].ended[flight] {
            return Belief {
                holder: None,
                let_go: false,
                offered_by: None,
            };
        }
        let ends = [of(view.handoff_from), of(view.handoff_to)];
        let between = ends == [Some(US), Some(peer)] || ends == [Some(peer), Some(US)];
        let link = usize::from(side == US_SIDE && peer == OTHER);
        let holder = self.sides[side].past[flight].has;
        Belief {
            holder,
            let_go: holder.is_none() && self.sides[side].heard[link][flight],
            offered_by: ends[0].filter(|_| view.handoff_state == HO_OFFERED && between),
        }
    }

    /// Ours and the neighbour's belief of the flight.
    fn pair(&mut self, neighbour: usize, flight: usize) -> [Belief; 2] {
        let peer = UNITS[neighbour];
        [US_SIDE, neighbour].map(|side| self.belief(side, flight, peer))
    }

    /// Puts what each side wants sent onto the wire, and reads what each told its controller.
    fn pump(&mut self) {
        for f in 0..self.flights {
            for i in 0..self.sides.len() {
                let view = self.record_of(i, f);
                self.sides[i].marked_before[f] &= view.doubt & DOUBT_HANDOFF != 0;
                self.sides[i].see(f, &view);
            }
            for p in 1..self.sides.len() {
                let pair = self.pair(p, f);
                self.smooth &= !apart(pair[0], US, pair[1], UNITS[p]);
                if self.beliefs[p - 1][f] != Some(pair) {
                    self.beliefs[p - 1][f] = Some(pair);
                    self.unchecked[f] |= self.over[f];
                    self.changed_s[p - 1][f] = self.gone_s;
                    self.sides[US_SIDE].told[p - 1][f] = None;
                    self.sides[p].told[0][f] = None;
                }
            }
        }
        for (i, side) in self.sides.iter_mut().enumerate() {
            for (n, frame) in side.ifc.take_outbound() {
                let d = direction(i, n);
                let probe = of_the_link(&frame);
                if !self.cut[d] && (probe || !self.lose_exchanges[d]) {
                    self.wire[d].push_back(frame);
                }
            }
            for notice in side.ifc.take_notices() {
                let n = usize::from(i == US_SIDE && notice.peer == OTHER);
                side.po_told |= notice.text.starts_with("POINT OUT ");
                for f in 0..self.flights {
                    let name = std::str::from_utf8(&CALLSIGNS[f][..6]).expect("ascii");
                    if notice.text.starts_with(&format!("{TOLD} {name}")) {
                        self.told_for_nothing |= self.smooth;
                        side.told[n][f].get_or_insert(self.gone_s);
                    }
                }
            }
        }
    }

    fn deliver(&mut self, direction: usize, at: usize) {
        if let Some(frame) = self.wire[direction].remove(at) {
            let peer = direction / 2 + 1;
            // Even goes to the neighbour, odd comes to us, on its link.
            let (to, link) = if direction % 2 == 0 {
                (peer, 0)
            } else {
                (US_SIDE, peer - 1)
            };
            let now = self.clock_ns(to);
            let side = &mut self.sides[to];
            let taken = |side: &Side| side.ifc.link_counters(link).map(|c| c.statements_received);
            let before = taken(side);
            side.ifc
                .receive(link, now, &frame, &mut side.flights)
                .expect("receive");
            if taken(side) != before {
                if let Some(f) = had_by_somebody(&frame) {
                    side.heard[link][f] = true;
                }
            }
            self.pump();
        }
    }

    /// The statements at the head of a direction get through, or are lost: the actions on the
    /// next frame mean the next of an exchange.
    fn statements(&mut self, direction: usize, delivered: bool) {
        while self.wire[direction].front().is_some_and(|frame| {
            oa_ifc::decode(frame).is_ok_and(|m| m.body.kind().mnemonic() == "HLD")
        }) {
            if delivered {
                self.deliver(direction, 0);
            } else {
                self.wire[direction].pop_front();
            }
        }
    }

    /// The side's flights are bound again after a restart that left them.
    fn bind_again(&mut self, i: usize) -> bool {
        let side = &mut self.sides[i];
        let some = std::mem::take(&mut side.unbound);
        for f in 0..if some { self.flights } else { 0 } {
            bind(side, UNITS[i], f);
        }
        some
    }

    fn deliver_all(&mut self) {
        for _ in 0..200 {
            if let Some(d) = (0..4).find(|&d| !self.wire[d].is_empty()) {
                self.deliver(d, 0);
            } else {
                return;
            }
        }
        panic!("the exchange does not come to rest");
    }

    /// The time by the clock of a side.
    fn clock_ns(&self, side: usize) -> i64 {
        (self.now_ms + self.ahead_ms[side]) * NS
    }

    fn tick(&mut self) {
        for i in 0..self.sides.len() {
            let now = self.clock_ns(i);
            let side = &mut self.sides[i];
            side.ifc.tick(now, &mut side.flights);
        }
        self.pump();
    }

    /// `seconds` go by; nothing on the wire is delivered.
    fn pass(&mut self, seconds: usize) {
        for _ in 0..seconds {
            self.now_ms += 1_000;
            self.gone_s += 1;
            self.tick();
        }
    }

    /// One of the side's own sources writes to its table.
    fn record(&mut self, side: usize, flight: usize, operation: FlightOperation) -> bool {
        let at = self.clock_ns(side);
        let s = &mut self.sides[side];
        s.sequence += 1;
        write(
            &mut s.flights,
            UNITS[side],
            flight,
            at,
            s.sequence,
            operation,
        )
    }

    /// The side's bridge starts again with no flight bound.
    fn restart(&mut self, i: usize) {
        let now = self.clock_ns(i);
        // It hears its neighbour and takes a tick before its flights are bound again.
        for f in 0..self.flights {
            let marked = self.view(i, f).1;
            self.sides[i].marked_before[f] = marked;
        }
        for f in 0..self.flights {
            self.unchecked[f] |= i == US_SIDE && self.over[f];
        }
        let side = &mut self.sides[i];
        side.starts += 1;
        side.ifc = bridge(UNITS[i], side.starts);
        // A neighbour restarts only in the sets of two facilities.
        add_neighbour(&mut side.ifc, UNITS[1 - i]);
        fill(&mut side.ifc, self.flights);
        side.ifc.open(0, now).expect("open");
        side.ifc.tick(now, &mut side.flights);
        side.unbound = true;
        side.bound = [false; FLIGHTS];
    }

    /// The side's own sources write a handoff of the flight.
    fn write_handoff(
        &mut self,
        side: usize,
        flight: usize,
        operation: HandoffOperation,
        (from_unit, to_unit): ([u8; 8], [u8; 8]),
    ) -> bool {
        let operation = FlightOperation::HandoffByKey {
            key: key(flight),
            operation,
            from_unit,
            to_unit,
        };
        self.record(side, flight, operation)
    }

    /// Time goes by, or a clock is set.
    fn time(&mut self, action: Action) -> bool {
        match action {
            Action::Unheard => {
                for _ in 0..40 {
                    for d in 0..4 {
                        self.wire[d].retain(|frame| of_the_link(frame));
                    }
                    self.deliver_all();
                    self.pass(1);
                }
            }
            Action::Wait => {
                self.pass(6);
            }
            Action::Silence => {
                self.pass(20);
            }
            Action::Long => {
                self.pass(40);
            }
            Action::Talk => {
                for _ in 0..45 {
                    self.deliver_all();
                    self.pass(1);
                }
                self.deliver_all();
            }
            Action::ClockBack => {
                self.now_ms -= 30_000;
                self.stepped_back = true;
            }
            Action::Step(i) => {
                self.ahead_ms[i] += 60_000;
            }
            Action::Stall => {
                self.now_ms += 45_000;
                self.gone_s += 45;
                self.tick();
            }
            _ => return false,
        }
        true
    }

    /// Carries out an action; whether it could be.
    fn act(&mut self, action: Action) -> bool {
        self.now_ms += 1;
        self.smooth &= matches!(
            action,
            Action::Talk
                | Action::Deliver(_)
                | Action::Twice(_)
                | Action::ClockBack
                | Action::Step(_)
                | Action::Stall
        );
        let done = match action {
            Action::Offer(..)
            | Action::Retract(..)
            | Action::Accept(..)
            | Action::OfferOther
            | Action::RetractOther
            | Action::PointOut
            | Action::PointOutElsewhere
            | Action::Settle(..)
            | Action::Decide(_)
            | Action::CancelPointOut => self.enter(action),
            Action::Deliver(d) => {
                self.statements(d, true);
                let some = !self.wire[d].is_empty();
                self.deliver(d, 0);
                some
            }
            Action::Overtake(d) => {
                let some = self.wire[d].len() > 1 && self.wire[d][0] != self.wire[d][1];
                if some {
                    self.deliver(d, 1);
                }
                some
            }
            Action::Drop(d) => {
                self.statements(d, false);
                self.wire[d].pop_front().is_some()
            }
            Action::Twice(d) => {
                let first = self.wire[d].front().cloned();
                let some = first.is_some();
                self.wire[d].extend(first);
                some
            }
            Action::Cut(d) => {
                self.cut[d] = true;
                self.wire[d].clear();
                true
            }
            Action::LoseExchanges(d) => {
                self.lose_exchanges[d] = true;
                true
            }
            Action::Unheard
            | Action::Wait
            | Action::Silence
            | Action::Long
            | Action::Talk
            | Action::ClockBack
            | Action::Step(_)
            | Action::Stall => self.time(action),
            Action::Bind(i) => self.bind_again(i),
            Action::Restart(i) => {
                self.restart(i);
                self.bind_again(i);
                true
            }
            Action::RestartUnbound(i) => {
                self.restart(i);
                true
            }
            Action::Amend(i, f) => {
                let code = 0o3000 + f as u16;
                let some = self.record(i, f, FlightOperation::SetBeacon { code });
                bind(&mut self.sides[i], UNITS[i], f);
                some
            }
            Action::End(i, f) => {
                let ended = self.record(i, f, FlightOperation::Cancel);
                self.sides[i].ended[f] |= ended;
                ended
            }
            Action::Take(f) => {
                let accepted = self.view(THEM_SIDE, f).0 .0 == HO_ACCEPTED;
                if accepted {
                    let unit = unit8(THEM, *b"42");
                    self.record(US_SIDE, f, FlightOperation::SetOwner { unit });
                    self.record(THEM_SIDE, f, FlightOperation::SetOwner { unit });
                }
                accepted
            }
            Action::TakeOn(i, f) => {
                let unit = unit8(THEM, *b"42");
                self.view(i, f).0 .0 == HO_ACCEPTED
                    && self.record(i, f, FlightOperation::SetOwner { unit })
            }
            Action::CancelAndOffer(i, f) => {
                let (state, from, to) = self.view(i, f).0;
                state != HO_NONE
                    && [
                        (HandoffOperation::Fail, [0; 8]),
                        (HandoffOperation::Offer, to),
                    ]
                    .into_iter()
                    .all(|(operation, to_unit)| {
                        self.now_ms += 1;
                        self.write_handoff(i, f, operation, (from, to_unit))
                    })
            }
            Action::Cancel(i, f) => {
                let (state, from, _) = self.view(i, f).0;
                state != HO_NONE && self.write_handoff(i, f, HandoffOperation::Fail, (from, [0; 8]))
            }
            Action::Feed(i, f, who) => self.record(i, f, fed(who)),
            // One message a millisecond, as the sources of the table send them.
            Action::FeedAll(i, who) => (0..self.flights).fold(true, |done, f| {
                self.now_ms += 1;
                self.record(i, f, fed(who)) && done
            }),
            Action::Third(i) => {
                let units = (unit8(US, *b"07"), unit8(THIRD, *b"11"));
                self.view(i, 0).0 .0 == HO_NONE
                    && self.write_handoff(i, 0, HandoffOperation::Offer, units)
            }
        };
        self.pump();
        for f in 0..self.flights {
            self.over[f] |= self.alone && self.sides[US_SIDE].ended[f];
        }
        done
    }

    /// A controller's entry; whether it could be made.
    fn enter(&mut self, action: Action) -> bool {
        let now = match action {
            Action::Offer(i, _)
            | Action::Retract(i, _)
            | Action::Accept(i, _)
            | Action::Settle(i, _) => self.clock_ns(i),
            Action::Decide(_) => self.clock_ns(THEM_SIDE),
            _ => self.clock_ns(US_SIDE),
        };
        match action {
            Action::Offer(i, f) => {
                let side = &mut self.sides[i];
                let at = Place {
                    lat_udeg: 45_000_000,
                    lon_udeg: -93_000_000,
                    level_100ft: 350,
                };
                // A refused offer is an action too: it must leave nothing changed.
                let _ = side
                    .ifc
                    .offer_handoff(0, now, key(f), at, *b"42", &mut side.flights);
                true
            }
            Action::Retract(i, f) => {
                let side = &mut self.sides[i];
                side.ifc
                    .retract_handoff(0, now, key(f), &mut side.flights)
                    .is_ok()
            }
            Action::Accept(i, f) => {
                let side = &mut self.sides[i];
                side.ifc
                    .accept_handoff(0, now, key(f), &mut side.flights)
                    .is_ok()
            }
            Action::OfferOther => {
                let side = &mut self.sides[US_SIDE];
                let at = Place {
                    lat_udeg: 45_000_000,
                    lon_udeg: -93_000_000,
                    level_100ft: 350,
                };
                let _ = side
                    .ifc
                    .offer_handoff(1, now, key(0), at, *b"42", &mut side.flights);
                true
            }
            Action::RetractOther => {
                let side = &mut self.sides[US_SIDE];
                side.ifc
                    .retract_handoff(1, now, key(0), &mut side.flights)
                    .is_ok()
            }
            Action::Settle(i, f) => {
                let side = &mut self.sides[i];
                side.ifc
                    .settle_handoff(now, key(f), &mut side.flights)
                    .is_ok()
            }
            Action::PointOut | Action::PointOutElsewhere => {
                let sector = if action == Action::PointOut {
                    *b"42"
                } else {
                    *b"43"
                };
                let side = &mut self.sides[US_SIDE];
                let at = Place {
                    lat_udeg: 45_000_000,
                    lon_udeg: -93_000_000,
                    level_100ft: 350,
                };
                let _ = side
                    .ifc
                    .request_point_out(0, now, key(0), at, sector, &mut side.flights);
                true
            }
            Action::Decide(approve) => {
                let side = &mut self.sides[THEM_SIDE];
                side.ifc
                    .decide_point_out(0, now, key(0), approve, &mut side.flights)
                    .is_ok()
            }
            Action::CancelPointOut => {
                let side = &mut self.sides[US_SIDE];
                side.ifc
                    .cancel_point_out(0, now, key(0), &mut side.flights)
                    .is_ok()
            }
            _ => false,
        }
    }

    /// What is wrong still has time to show itself; then the wire is healed and everything runs
    /// out: `cut` seconds before the healing, `healed` after.
    fn settle(&mut self, cut: usize, healed: usize) {
        for _ in 0..cut {
            self.deliver_all();
            self.pass(1);
        }
        for i in 0..self.sides.len() {
            self.bind_again(i);
        }
        self.cut = [false; 4];
        self.lose_exchanges = [false; 4];
        self.healed_s = self.gone_s;
        for _ in 0..healed {
            self.deliver_all();
            self.pass(1);
        }
        self.deliver_all();
    }

    /// A difference no controller, or only one, has been told of, or a mark that does not say what
    /// is so; and whether the tables differ for any flight about the two facilities alone.
    fn judge(&mut self) -> (Option<String>, bool) {
        let mut differ = false;
        let mut wrong = self
            .told_for_nothing
            .then(|| "told with nothing lost and no difference".to_owned());
        for f in 0..self.flights {
            let mut any = false;
            for p in 1..self.sides.len() {
                let [a, b] = self.pair(p, f);
                let units = [US, UNITS[p]];
                if !apart(a, units[0], b, units[1]) {
                    continue;
                }
                any = true;
                // One that has not bound a flight hears of an owner only while the other states it.
                let nobodys = self.alone && a.holder.is_none() && b.holder.is_none();
                if nobodys || self.unchecked[f] {
                    continue;
                }
                // A flight one of us has given to a third facility is no failure of this exchange.
                differ |= [a, b]
                    .iter()
                    .all(|x| x.holder.is_none_or(|unit| units.contains(&unit)));
                let limit = TOLD_BY_S * (1 + usize::from(self.stepped_back));
                let from = self.changed_s[p - 1][f].max(self.healed_s);
                let told = [self.sides[US_SIDE].told[p - 1][f], self.sides[p].told[0][f]]
                    .map(|at| at.map(|at| at.saturating_sub(from)));
                self.longest_s = told.iter().flatten().fold(self.longest_s, |a, &b| a.max(b));
                let told = told.map(|waited| waited.is_some_and(|s| s <= limit));
                let marked = [US_SIDE, p].map(|i| self.marked(i, f));
                if told != [true; 2] || marked != [true; 2] {
                    let show = |x: Belief| {
                        let text = |unit: [u8; 4]| String::from_utf8_lossy(&unit).into_owned();
                        format!("{:?}", (x.holder.map(text), x.offered_by.map(text)))
                    };
                    let (ours, theirs) = (show(a), show(b));
                    wrong.get_or_insert(format!(
                        "ours {ours}, neighbour {p}'s {theirs}: told {told:?}, marked {marked:?}"
                    ));
                }
            }
            for i in 0..self.sides.len() {
                let (raw, doubt) = self.view(i, f);
                let third = [raw.1, raw.2].iter().any(|end| end[..4] == THIRD);
                if third && doubt {
                    wrong.get_or_insert("a third unit's handoff is in doubt".to_owned());
                }
                // With one neighbour a mark can only be of the two.
                let excused = self.sides[i].ended[f] || self.sides[i].marked_before[f];
                if !any && self.sides.len() == 2 && !excused && doubt {
                    wrong.get_or_insert("agreed, and still marked in doubt".to_owned());
                }
            }
        }
        (wrong, differ)
    }

    /// Whether the side's table has the handoff in doubt, where it can: a record that has ended
    /// takes no mark, and a handoff with a third unit is not marked.
    fn marked(&mut self, side: usize, flight: usize) -> bool {
        let (raw, doubt) = self.view(side, flight);
        let third = [raw.1, raw.2].iter().any(|end| end[..4] == THIRD);
        doubt || third || self.sides[side].ended[flight]
    }

    /// As [`Self::judge`], of the point-out books of us and the first neighbour.
    fn judge_points(&mut self) -> (Option<String>, bool) {
        let now = self.now_ms;
        // The sectors asked, still open.
        let open = [US_SIDE, THEM_SIDE].map(|i| {
            let mut asked: Vec<String> = po_open(flight_pointouts(&self.sides[i].flights))
                .filter(|p| !po_due(p, now))
                .map(|p| String::from_utf8_lossy(&p.to[4..6]).into_owned())
                .collect();
            asked.sort_unstable();
            asked
        });
        let differ = open[0] != open[1];
        let told = [US_SIDE, THEM_SIDE].map(|i| self.sides[i].po_told);
        let untold = (differ && !(told[0] && told[1])).then(|| {
            format!(
                "ours open {:?} told {}, theirs open {:?} told {}",
                open[0], told[0], open[1], told[1]
            )
        });
        (untold, differ)
    }
}

/// Whether a frame is the link's own: a probe, its answer, or the opening.
fn of_the_link(frame: &[u8]) -> bool {
    oa_ifc::decode(frame).is_ok_and(|m| {
        matches!(
            m.body.kind(),
            Kind::Alive | Kind::LinkRequest | Kind::LinkAnswer
        ) || probe_ack(&m)
    })
}

/// The flight of a statement that says somebody has it.
fn had_by_somebody(frame: &[u8]) -> Option<usize> {
    let oa_ifc::Body::Holding {
        gufi: named, held, ..
    } = oa_ifc::decode(frame).ok()?.body
    else {
        return None;
    };
    let nobody = matches!(
        held.holder,
        Holder::Nobody | Holder::NotHeld | Holder::Unlike
    );
    (0..CALLSIGNS.len()).find(|&f| gufi(f) == named && !nobody)
}

/// Whether an acknowledgement answers a probe.
fn probe_ack(m: &oa_ifc::Message) -> bool {
    matches!(
        m.body,
        oa_ifc::Body::Ack {
            state: oa_ifc::AckState::Alive,
            ..
        }
    )
}

#[derive(Default)]
struct Tally {
    runs: usize,
    broken: usize,
    /// Runs that ended with the tables differing, told or not.
    differ: usize,
    /// Runs with nothing lost that ended with the tables differing.
    quiet_differ: usize,
    /// The longest a controller waited to be told.
    longest_s: usize,
    /// The first of those found, the shortest kept.
    quiet_shortest: Option<Vec<Action>>,
    /// For each way it was broken, the count and the shortest sequence.
    ways: BTreeMap<String, (usize, Vec<Action>)>,
}

impl Tally {
    fn add(&mut self, other: Self) {
        self.runs += other.runs;
        self.broken += other.broken;
        self.differ += other.differ;
        self.quiet_differ += other.quiet_differ;
        self.longest_s = self.longest_s.max(other.longest_s);
        if let Some(sequence) = other.quiet_shortest {
            if self
                .quiet_shortest
                .as_ref()
                .is_none_or(|kept| sequence.len() < kept.len())
            {
                self.quiet_shortest = Some(sequence);
            }
        }
        for (way, (count, sequence)) in other.ways {
            let entry = self.ways.entry(way).or_insert((0, sequence.clone()));
            entry.0 += count;
            if (sequence.len(), format!("{sequence:?}")) < (entry.1.len(), format!("{:?}", entry.1))
            {
                entry.1 = sequence;
            }
        }
    }
}

/// Runs `prefix` and judges it; whether every action of it could be carried out.
fn run(set: &Set, prefix: &[Action], tally: &mut Tally) -> bool {
    let mut world = World::new(set.flights, set.owner, set.neighbours, set.alone);
    for &action in &set.start {
        assert!(world.act(action), "{action:?}");
    }
    if !prefix.iter().all(|&a| world.act(a)) {
        return false;
    }
    tally.runs += 1;
    let (untold, differ) = if set.points {
        world.settle(2, 20);
        world.judge_points()
    } else {
        world.settle(30, HEALED_S);
        world.judge()
    };
    tally.differ += usize::from(differ);
    tally.longest_s = tally.longest_s.max(world.longest_s);
    // Nothing lost: the tables must agree. With each side its own owner neither can offer.
    let quiet = set.owner != Owner::Split
        && prefix.iter().all(|a| {
            matches!(
                a,
                Action::Offer(..)
                    | Action::Retract(..)
                    | Action::Accept(..)
                    | Action::Deliver(_)
                    | Action::Twice(_)
                    | Action::Amend(..)
                    | Action::ClockBack
                    | Action::OfferOther
                    | Action::RetractOther
                    | Action::PointOut
                    | Action::PointOutElsewhere
                    | Action::Decide(_)
                    | Action::CancelPointOut
            )
        });
    if differ && quiet {
        tally.add(Tally {
            quiet_differ: 1,
            quiet_shortest: Some(prefix.to_vec()),
            ..Tally::default()
        });
    }
    if let Some(way) = untold {
        tally.broken += 1;
        let mut one = Tally::default();
        one.ways.insert(way, (1, prefix.to_vec()));
        tally.add(one);
    }
    true
}

/// Every sequence that starts with `prefix`, to `depth`. Where the set starts with
/// nothing done, the first action is our offer: before it there is no handoff to disagree about.
fn explore(set: &Set, depth: usize, prefix: &mut Vec<Action>, tally: &mut Tally) {
    for &action in &set.actions {
        if prefix.iter().filter(|&&a| a == action).count() >= limit(action) {
            continue;
        }
        prefix.push(action);
        if run(set, prefix, tally) && prefix.len() < depth {
            explore(set, depth, prefix, tally);
        }
        prefix.pop();
    }
}

fn explore_all(set: &Set, depth: usize) -> Tally {
    let firsts = if set.start.is_empty() {
        vec![set.first]
    } else {
        set.actions.clone()
    };
    // Each thread takes the next pair of first actions.
    let pairs: Vec<[Action; 2]> = firsts
        .iter()
        .flat_map(|&first| set.actions.iter().map(move |&second| [first, second]))
        .filter(|&[first, second]| first != second || limit(first) > 1)
        .collect();
    let next = AtomicUsize::new(0);
    let total = Mutex::new(Tally::default());
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut tally = Tally::default();
                while let Some(pair) = pairs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut prefix = pair.to_vec();
                    if run(set, &prefix, &mut tally) {
                        explore(set, depth, &mut prefix, &mut tally);
                    }
                }
                total.lock().expect("no thread failed").add(tally);
            });
        }
    });
    let mut total = total.into_inner().expect("no thread failed");
    for first in firsts {
        run(set, &[first], &mut total);
    }
    total
}

fn report(name: &'static str) -> (usize, usize) {
    let depth = std::env::var("OA_IFC_DEPTH")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEPTH);
    let depth = match name {
        "owner" | "unowned" | "alone" | "served" => depth - 1,
        "crowd" => depth - 2,
        _ => depth,
    };
    report_to(name, depth)
}

fn report_to(name: &'static str, depth: usize) -> (usize, usize) {
    let set = set(name);
    let started = std::time::Instant::now();
    let tally = explore_all(&set, depth);
    println!(
        "{}, depth {depth}: {} runs, {} broken, {} differ, {} quiet differ, told in {} s, {:.1} s",
        set.name,
        tally.runs,
        tally.broken,
        tally.differ,
        tally.quiet_differ,
        tally.longest_s,
        started.elapsed().as_secs_f64()
    );
    for (way, (count, sequence)) in &tally.ways {
        println!("  {way}: {count} runs, the shortest {sequence:?}");
    }
    if let Some(sequence) = &tally.quiet_shortest {
        println!("  quiet and differing, the shortest {sequence:?}");
    }
    (tally.broken, tally.quiet_differ)
}

// REQ: OA-IFC-026, OA-IFC-032
#[test]
fn at_rest_the_two_facilities_agree_or_both_controllers_have_been_told() {
    let found = [
        "wire",
        "two",
        "records",
        "back",
        "after",
        "split",
        "cancel",
        "owner",
        "third",
        "clock",
        "neighbours",
        "feed",
        "unowned",
        "crowd",
        "alone",
        "served",
        "points",
    ]
    .map(report);
    assert_eq!(
        found.map(|f| f.0),
        [0; 17],
        "runs that left a controller untold"
    );
    assert_eq!(
        found.map(|f| f.1),
        [0; 17],
        "runs with nothing lost that left the tables differing"
    );
}

/// The actions a random order is drawn from.
fn any_action(flights: usize, neighbours: usize) -> Vec<Action> {
    let mut all = [handoffs(flights, &[US_SIDE, THEM_SIDE]), faults()].concat();
    all.extend([
        Action::Unheard,
        Action::Long,
        Action::Talk,
        Action::ClockBack,
        Action::Stall,
    ]);
    for d in 0..2 {
        all.push(Action::Step(d));
        for f in 0..flights {
            all.extend([
                Action::Amend(d, f),
                Action::Cancel(d, f),
                Action::CancelAndOffer(d, f),
                Action::Settle(d, f),
                Action::TakeOn(d, f),
                Action::End(d, f),
            ]);
        }
        all.push(Action::Third(d));
    }
    for side in 0..=neighbours {
        for f in 0..flights {
            all.extend((0..FEED.len()).map(|who| Action::Feed(side, f, who)));
        }
    }
    if neighbours == 2 {
        // A neighbour restarts only in a world of two facilities.
        all.retain(|a| !matches!(a, Action::Restart(_)));
        all.extend([
            Action::OfferOther,
            Action::RetractOther,
            Action::Accept(2, 0),
            Action::Deliver(2),
            Action::Deliver(3),
            Action::LoseExchanges(3),
        ]);
    } else {
        all.push(Action::Restart(US_SIDE));
        for d in 0..2 {
            all.extend([Action::RestartUnbound(d), Action::Bind(d)]);
        }
    }
    all
}

/// One random order: what was done of it, what is wrong at rest, and the longest wait to be told,
/// the second of the two where the clock stepped back.
fn random_order(seed: u64) -> (Vec<Action>, Option<String>, [usize; 2]) {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut below = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) as usize % n
    };
    let (flights, neighbours) = [(1, 1), (2, 1), (1, 2), (FLIGHTS, 1)][below(4)];
    let mut actions = any_action(flights, neighbours);
    if flights == FLIGHTS {
        // As often as what is done to one flight.
        let all = (0..2).flat_map(|d| (0..FEED.len()).map(move |who| Action::FeedAll(d, who)));
        actions.extend(all.cycle().take(4 * FLIGHTS * FEED.len()));
    }
    let owner = match below(8) {
        0 => Owner::Split,
        1..=3 => Owner::Feed,
        4 => Owner::Nobody,
        _ => Owner::Ours,
    };
    let alone = neighbours == 1 && below(4) == 0;
    let mut world = World::new(flights, owner, neighbours, alone);
    let mut done = Vec::new();
    // A draw that cannot be carried out is no action of the order.
    for _ in 0..LENGTH * 40 {
        if done.len() == LENGTH {
            break;
        }
        // Half of the draws carry a frame: else few exchanges get anywhere.
        let action = if below(2) == 0 {
            Action::Deliver(below(2 * neighbours))
        } else {
            actions[below(actions.len())]
        };
        // The wire is healed and cut again as the order goes on.
        if below(12) == 0 {
            world.cut = [false; 4];
            world.lose_exchanges = [false; 4];
        }
        if world.act(action) {
            done.push(action);
        }
    }
    world.settle(30, HEALED_S);
    let wrong = world.judge().0;
    let mut longest = [0; 2];
    longest[usize::from(world.stepped_back)] = world.longest_s;
    (done, wrong, longest)
}

fn random_orders(seeds: u64) {
    let started = std::time::Instant::now();
    let next = AtomicUsize::new(0);
    let longest = [0; 2].map(AtomicUsize::new);
    let found: Mutex<Vec<(u64, String, Vec<Action>)>> = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let seed = next.fetch_add(1, Ordering::Relaxed) as u64;
                if seed >= seeds {
                    return;
                }
                let (done, wrong, waited) = random_order(seed);
                for (all, one) in longest.iter().zip(waited) {
                    all.fetch_max(one, Ordering::Relaxed);
                }
                if let Some(wrong) = wrong {
                    let mut found = found.lock().expect("no thread failed");
                    found.push((seed, wrong, done));
                }
            });
        }
    });
    let mut found = found.into_inner().expect("no thread failed");
    found.sort_by_key(|(seed, _, done)| (done.len(), *seed));
    println!(
        "{seeds} seeds of {LENGTH} actions: {} broken, told in {longest:?} s, {:.1} s",
        found.len(),
        started.elapsed().as_secs_f64()
    );
    for (seed, wrong, done) in found.iter().take(8) {
        println!("  seed {seed}: {wrong}: {done:?}");
    }
    assert!(found.is_empty(), "{} seeds broken", found.len());
}

// REQ: OA-IFC-026, OA-IFC-032
#[test]
fn after_long_random_orders_no_difference_is_left_untold() {
    random_orders(SEEDS);
}

// REQ: OA-IFC-026, OA-IFC-032
#[test]
#[ignore = "a long search; run by name in release mode"]
fn at_rest_one_action_deeper_no_difference_is_left_untold() {
    let found = [
        ("wire", 7),
        ("records", 7),
        ("back", 7),
        ("after", 7),
        ("split", 7),
        ("cancel", 7),
        ("owner", 6),
        ("third", 7),
        ("clock", 7),
        ("neighbours", 7),
        ("feed", 7),
        ("unowned", 6),
        ("crowd", 5),
        ("alone", 6),
        ("served", 6),
        ("points", 7),
    ]
    .map(|(name, depth)| report_to(name, depth));
    assert_eq!(found, [(0, 0); 16]);
}

// REQ: OA-IFC-026, OA-IFC-032
#[test]
#[ignore = "a long search; run by name in release mode"]
fn after_very_many_random_orders_no_difference_is_left_untold() {
    random_orders(LONG_SEEDS);
}
