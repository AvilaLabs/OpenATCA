//! The TFMS tables: the latest flow-management view of every flight (keyed by TFMS flight
//! reference) and of every traffic management programme (restriction, advisory, FCA/FEA, airport
//! configuration), applied from `oa_tfms` rows. Core (pure, B1): no I/O, no clock (time is an
//! argument, B4), no allocation after [`new_tfms_table`] and [`new_flow_table`] (C1).
//!
//! **Flights.** One slot per distinct `flightRef`. A row fills the values it carries and leaves
//! the others, so each time (estimated departure and arrival, actual, scheduled, original,
//! runway, gate, fix and TMI times) is the latest message that had it. A row whose
//! `sourceTimeStamp` is older than the flight's latest is refused whole and counted, the same
//! rule as TBFM (OA-RPL-004); an equal time applies. One more than 300 s after the frame's receive
//! time is refused whole too (`source_time_future`) and raises nothing. A row that carries times,
//! status or other content for a flight whose acid or `gufi` it contradicts is refused whole
//! (`conflict_refused`); a row of identity alone is not. A time a row replaces takes the row's
//! type and estimate flag, or none if it has none. Identity (acid, departure, arrival, the
//! 10-character identifier) fills an empty column and a different value is a counted conflict;
//! a TMI flight list entry gives its airports as FAA identifiers (`IAD`, where every other message
//! has `KIAD`), so its airports are not merged (on the 2026-11-14 sample, merging them
//! made nearly all of the identity disagreements).
//! A row with no `flightRef` is not applied.
//!
//! **Link to SFDPS.** `oa_tfms::link` finds that the TFMS `gufi` equals SFDPS
//! `flightPlan@identifier`, which the flight table indexes, so a flight with a `gufi` is linked
//! through [`find_plan`]; only a flight with no `gufi` falls back to acid, departure and arrival,
//! linked when exactly one flight in the flight table has them (a key that names several is
//! counted as ambiguous and left unlinked). Matching text is not identity, so a link made that
//! way ([`LINK_ACID`]) is re-checked on every row once the flight holds a `gufi`: a `gufi` that
//! names the linked flight makes it an identifier link, one that names another flight, or a
//! linked flight that holds a different identifier, drops the link (`link_text_disagree`) and
//! the identifier link is made instead. That fallback scans the flight table (at most
//! [`crate::DEFAULT_CAPACITY`] comparisons) on the flight's 1st, 2nd, 4th, 8th ... row while it is
//! not linked, and only for flights that never carry a `gufi`. The link is the SFDPS GUFI, not a slot, so it survives the
//! flight table recycling slots; it is retried when the linked flight has been evicted.
//!
//! **Programmes.** One slot per `(kind, program, id, number, title, element)` of a flow row, so
//! the latest row for a restriction, advisory, FCA or airport configuration replaces the held
//! one. The key holds the first 24 bytes of title and element inline. The decoder bounds these
//! strings only by the size of its text table, so a longer one is kept whole in a fixed pool
//! of cells made at init ([`FLOW_LONG_CELLS`] cells, each holding the full title and element up to
//! [`FLOW_LONG_BYTES`] bytes each) and compared whole on lookup: two programmes whose strings
//! differ after byte 24 are two programmes. A new programme that needs a cell when none is free,
//! or whose title or element is over [`FLOW_LONG_BYTES`], is refused and counted
//! (`refused_long`, reported as a full table); a programme held is never merged with another.
//!
//! **Expiry.** A sweep on the replay-time cadence evicts a flight silent for
//! [`TFMS_FLIGHT_MAX_AGE_NS`] and a programme whose end time has passed (a programme with no
//! end time goes after [`TFMS_FLOW_MAX_AGE_NS`] of silence).
//!
//! The state is hashed by [`tfms_hash_into`] in key order, so it does not depend on the order in
//! which flights were first seen.

use oa_sha256::Sha256;
use oa_tfms::rows::flag;
use oa_tfms::{flag_get, flight_at, flow_at, text, FlightRow, Rows, StrRef, NO_NUM, NO_TIME};

use crate::core::index::{hash_bytes, mix64};
use crate::core::slots::{new_slots, slot_live, slots_alloc, slots_find, slots_release, Slots};
use crate::core::table::{
    find_plan, is_occupied, slot_of_gufi, source_time_future, FlightTable, Slot,
};
use crate::shell::hash::stale_hash_into;

/// Flights the TFMS table holds: 65,536. A day of the NAS is about 50,000 flights with a TFMS
/// reference, and a flight is evicted six hours after its last message.
pub const TFMS_CAPACITY: usize = 1 << 16;
/// Programmes the flow table holds: 4,096. The 2026-11-14 sample has one or two live per
/// restriction, FCA or airport and a few hundred in all.
pub const FLOW_CAPACITY: usize = 4096;
/// Silence after which a TFMS flight is evicted: six hours of replay time.
pub const TFMS_FLIGHT_MAX_AGE_NS: i64 = 6 * 3600 * 1_000_000_000;
/// Cells of the pool that holds the full title and element of a programme whose either is longer
/// than the 24 bytes of the inline key. Real programmes have ids under 20 bytes; this is for the
/// few that do not.
pub const FLOW_LONG_CELLS: usize = 1024;
/// Bytes a cell holds for each of the title and the element: a programme with either longer is
/// refused.
pub const FLOW_LONG_BYTES: usize = 512;
/// Tag of the long identities in the canonical serialisation.
pub const FLOW_LONG_TAG: &[u8; 5] = b"OAFL1";
/// No pool cell.
const NO_CELL: u32 = u32::MAX;

/// Silence after which a programme with no end time is evicted: 24 hours of replay time.
pub const TFMS_FLOW_MAX_AGE_NS: i64 = 24 * 3600 * 1_000_000_000;
/// Replay-time spacing of the sweeps: one minute.
pub const TFMS_SWEEP_NS: i64 = 60 * 1_000_000_000;

/// Tag and version of the TFMS flight part of the canonical serialisation.
pub const TFMS_HASH_TAG: &[u8; 5] = b"OATF1";
/// Tag of the refusal counters of the TFMS flight part, written after the totals and only when one
/// of them is not zero, so a replay with none hashes as it did before they existed.
pub const TFMS_REFUSAL_TAG: &[u8; 5] = b"OATX1";
/// Tag and version of the TFMS programme part.
pub const FLOW_HASH_TAG: &[u8; 5] = b"OATW1";

/// Time columns of a flight, the index into [`TfmsTable::times`].
pub mod tcol {
    /// `eta@timeValue`.
    pub const ETA: usize = 0;
    /// `etd@timeValue`.
    pub const ETD: usize = 1;
    /// `timeOfDeparture`.
    pub const TOD: usize = 2;
    /// `timeOfArrival`.
    pub const TOA: usize = 3;
    /// `flightTimeData@originalDeparture`.
    pub const ORIG_DEP: usize = 4;
    /// `flightTimeData@originalArrival`.
    pub const ORIG_ARR: usize = 5;
    /// `runwayDeparture`.
    pub const RWY_DEP: usize = 6;
    /// `runwayArrival`.
    pub const RWY_ARR: usize = 7;
    /// `gateDeparture`.
    pub const GATE_DEP: usize = 8;
    /// `gateArrival`.
    pub const GATE_ARR: usize = 9;
    /// `airlineOutTime`.
    pub const OUT: usize = 10;
    /// `airlineOffTime`.
    pub const OFF: usize = 11;
    /// `airlineOnTime`.
    pub const ON: usize = 12;
    /// `airlineInTime`.
    pub const IN: usize = 13;
    /// `arrivalFixAndTime@arrTime`.
    pub const ARR_FIX: usize = 14;
    /// `departureFixAndTime@arrTime`.
    pub const DEP_FIX: usize = 15;
    /// `coordinationTime`.
    pub const COORD: usize = 16;
    /// `tmi@lastUpdateTime`.
    pub const TMI: usize = 17;
    /// Number of time columns.
    pub const COUNT: usize = 18;
}

/// [`TfmsTable::link_kind`]: not linked.
pub const LINK_NONE: u8 = 0;
/// Linked through the identifier equal to the SFDPS flight-plan identifier.
pub const LINK_PLAN: u8 = 1;
/// Linked through acid, departure and arrival (the flight has no identifier).
pub const LINK_ACID: u8 = 2;

/// Running totals of the flight table, kept for the whole run.
// A7.2: cold struct, size guard waived
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TfmsStats {
    /// Flight rows applied.
    pub applied: u64,
    /// Flights added.
    pub created: u64,
    /// Rows refused because they were older than the flight's latest.
    pub out_of_order: u64,
    /// Rows refused because the table was full and the flight is new.
    pub refused_full: u64,
    /// Rows with no flight reference: not applied.
    pub no_ref: u64,
    /// Identity fields that disagreed with a value already held (the held value is kept).
    pub conflicts: u64,
    /// Links made through the flight-plan identifier.
    pub linked_plan: u64,
    /// Links made through acid, departure and arrival.
    pub linked_acid: u64,
    /// Flights whose acid, departure and arrival named several SFDPS flights (left unlinked).
    pub ambiguous: u64,
    /// Flights evicted by age.
    pub evicted: u64,
    /// Sweeps run.
    pub sweeps: u64,
    /// Rows refused because their `sourceTimeStamp` is more than [`crate::table::MAX_FUTURE_NS`] after the
    /// frame's receive time.
    pub source_time_future: u64,
    /// Rows with time, status or flow content refused because their acid or identifier
    /// contradicts the flight's.
    pub conflict_refused: u64,
    /// Links made by acid, departure and arrival that the flight's identifier, once held,
    /// disagreed with: the link was dropped.
    pub link_text_disagree: u64,
}

/// What became of one flight row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TfmsApplied {
    /// Applied; the flight was new.
    New,
    /// Applied to a known flight.
    Updated,
    /// Older than the flight's latest message; refused whole.
    OutOfOrder,
    /// New flight and the table is full; refused.
    TableFull,
    /// The row has no flight reference.
    NoRef,
    /// The row index was outside the rows (cannot happen from the pipeline).
    BadRow,
    /// Refused whole: its `sourceTimeStamp` is more than [`crate::table::MAX_FUTURE_NS`] after the frame's
    /// receive time.
    SourceFuture,
    /// Refused whole: it carries content for a flight whose acid or identifier it contradicts.
    ConflictRefused,
}

/// The flight table. Plain data (A1); every column has length `slots.capacity`.
// A7.2: cold struct, size guard waived (one per pipeline)
#[derive(Clone, Debug)]
pub struct TfmsTable {
    /// Slot bookkeeping, keyed by flight reference.
    pub slots: Slots,
    /// Replay time of the next sweep, or `i64::MIN` before the first frame has scheduled one.
    pub next_sweep_ns: i64,
    /// Totals.
    pub stats: TfmsStats,
    /// Flight reference.
    pub flight_ref: Vec<u64>,
    /// Largest `sourceTimeStamp` applied, Unix ms.
    pub last_src_ms: Vec<i64>,
    /// Replay time of the last applied row, ns.
    pub last_update_ns: Vec<i64>,
    /// Whether the row was last updated before a confirmed step of the replay clock and has not
    /// been updated since: its age is the time since the step, not since it was heard.
    pub stale: Vec<bool>,
    /// The 10-character identifier (equal to the SFDPS flight-plan identifier); all zero if none.
    pub gufi: Vec<[u8; 16]>,
    /// Aircraft identification.
    pub acid: Vec<[u8; 8]>,
    /// Departure airport.
    pub dep: Vec<[u8; 8]>,
    /// Arrival airport.
    pub arr: Vec<[u8; 8]>,
    /// Latest value of each time column ([`tcol`]); `NO_TIME` if never seen.
    pub times: Vec<[i64; tcol::COUNT]>,
    /// `etaType` and `etdType` of the held estimates, 0 if none.
    pub eta_type: Vec<u8>,
    /// See `eta_type`.
    pub etd_type: Vec<u8>,
    /// `flightStatus`, 0 if never seen.
    pub status: Vec<u8>,
    /// `tmi@updateType` of the latest TMI flight list entry, 0 if none.
    pub tmi_update: Vec<u8>,
    /// The tri-state estimate flags of `timeOfDeparture` and `timeOfArrival` (`oa_tfms::flag`).
    pub flags: Vec<u16>,
    /// `fxaFlight` entries of the latest TMI flight list entry.
    pub n_fxa: Vec<u16>,
    /// The first FCA of the latest TMI flight list entry, first 16 bytes; all zero if none.
    pub fca: Vec<[u8; 16]>,
    /// The arrival fix and departure fix names.
    pub arr_fix: Vec<[u8; 8]>,
    /// See `arr_fix`.
    pub dep_fix: Vec<[u8; 8]>,
    /// The SFDPS GUFI of the linked flight; meaningful when `link_kind` is not [`LINK_NONE`].
    pub link: Vec<u128>,
    /// [`LINK_NONE`], [`LINK_PLAN`] or [`LINK_ACID`].
    pub link_kind: Vec<u8>,
    /// Rows applied to this flight.
    pub rows: Vec<u32>,
    /// Rows for this flight refused as older.
    pub out_of_order: Vec<u32>,
}

/// An empty flight table of `capacity` flights (use [`TFMS_CAPACITY`]).
pub fn new_tfms_table(capacity: usize) -> TfmsTable {
    let n = capacity;
    TfmsTable {
        slots: new_slots(n),
        next_sweep_ns: i64::MIN,
        stats: TfmsStats::default(),
        flight_ref: vec![0; n],
        last_src_ms: vec![NO_TIME; n],
        last_update_ns: vec![0; n],
        stale: vec![false; n],
        gufi: vec![[0; 16]; n],
        acid: vec![[0; 8]; n],
        dep: vec![[0; 8]; n],
        arr: vec![[0; 8]; n],
        times: vec![[NO_TIME; tcol::COUNT]; n],
        eta_type: vec![0; n],
        etd_type: vec![0; n],
        status: vec![0; n],
        tmi_update: vec![0; n],
        flags: vec![0; n],
        n_fxa: vec![0; n],
        fca: vec![[0; 16]; n],
        arr_fix: vec![[0; 8]; n],
        dep_fix: vec![[0; 8]; n],
        link: vec![0; n],
        link_kind: vec![LINK_NONE; n],
        rows: vec![0; n],
        out_of_order: vec![0; n],
    }
}

fn ref_hash(r: u64) -> u64 {
    mix64(r)
}

/// The slot of flight reference `r`, if held.
pub fn tfms_slot_of(t: &TfmsTable, r: u64) -> Option<usize> {
    slots_find(&t.slots, ref_hash(r), |s| t.flight_ref.get(s) == Some(&r))
}

/// Number of flights held.
pub fn tfms_live(t: &TfmsTable) -> usize {
    t.slots.live
}

/// Flights that carry a link to an SFDPS flight.
pub fn tfms_linked(t: &TfmsTable) -> usize {
    (0..t.slots.capacity)
        .filter(|&i| {
            slot_live(&t.slots, i) && t.link_kind.get(i).copied().unwrap_or(LINK_NONE) != LINK_NONE
        })
        .count()
}

/// Flights whose link is of `kind` ([`LINK_PLAN`] or [`LINK_ACID`]): the link by identifier is
/// identity, the link by text is not, so they are counted apart.
pub fn tfms_linked_by(t: &TfmsTable, kind: u8) -> usize {
    (0..t.slots.capacity)
        .filter(|&i| slot_live(&t.slots, i) && t.link_kind.get(i).copied() == Some(kind))
        .count()
}

fn set<T>(col: &mut [T], slot: usize, v: T) {
    if let Some(c) = col.get_mut(slot) {
        *c = v;
    }
}

/// `src` zero-padded (or cut) to `N` bytes.
pub(crate) fn pad<const N: usize>(src: &[u8]) -> [u8; N] {
    let mut out = [0u8; N];
    for (o, s) in out.iter_mut().zip(src) {
        *o = *s;
    }
    out
}

fn blank_flight(t: &mut TfmsTable, s: usize) {
    set(&mut t.flight_ref, s, 0);
    set(&mut t.last_src_ms, s, NO_TIME);
    set(&mut t.last_update_ns, s, 0);
    set(&mut t.stale, s, false);
    set(&mut t.gufi, s, [0; 16]);
    set(&mut t.acid, s, [0; 8]);
    set(&mut t.dep, s, [0; 8]);
    set(&mut t.arr, s, [0; 8]);
    set(&mut t.times, s, [NO_TIME; tcol::COUNT]);
    set(&mut t.eta_type, s, 0);
    set(&mut t.etd_type, s, 0);
    set(&mut t.status, s, 0);
    set(&mut t.tmi_update, s, 0);
    set(&mut t.flags, s, 0);
    set(&mut t.n_fxa, s, 0);
    set(&mut t.fca, s, [0; 16]);
    set(&mut t.arr_fix, s, [0; 8]);
    set(&mut t.dep_fix, s, [0; 8]);
    set(&mut t.link, s, 0);
    set(&mut t.link_kind, s, LINK_NONE);
    set(&mut t.rows, s, 0);
    set(&mut t.out_of_order, s, 0);
}

/// Fills an empty identity column from `v`; a different non-empty value is a conflict (counted,
/// held value kept).
fn fill_name<const N: usize>(col: &mut [[u8; N]], s: usize, v: &[u8], conflicts: &mut u64) {
    if v.iter().all(|&b| b == 0) {
        return;
    }
    let new: [u8; N] = pad(v);
    if let Some(c) = col.get_mut(s) {
        if *c == [0; N] {
            *c = new;
        } else if *c != new {
            *conflicts += 1;
        }
    }
}

/// Whether `held` and `v` are both set and differ.
fn name_differs<const N: usize>(col: &[[u8; N]], s: usize, v: &[u8]) -> bool {
    let new: [u8; N] = pad(v);
    new != [0; N] && col.get(s).is_some_and(|h| *h != [0; N] && *h != new)
}

/// How many of the row's acid and identifier contradict the ones the flight holds. These are the
/// evidence the row is about this flight; the airports are not (FAA and ICAO forms differ).
fn identity_contradictions(t: &TfmsTable, s: usize, r: &FlightRow) -> u64 {
    u64::from(name_differs(&t.acid, s, &r.acid)) + u64::from(name_differs(&t.gufi, s, &r.gufi))
}

/// The row's time columns, in [`tcol`] order.
fn row_times(r: &FlightRow) -> [i64; tcol::COUNT] {
    [
        r.eta_ms,
        r.etd_ms,
        r.tod_ms,
        r.toa_ms,
        r.orig_dep_ms,
        r.orig_arr_ms,
        r.rwy_dep_ms,
        r.rwy_arr_ms,
        r.gate_dep_ms,
        r.gate_arr_ms,
        r.out_ms,
        r.off_ms,
        r.on_ms,
        r.in_ms,
        r.arrfix_ms,
        r.depfix_ms,
        r.coord_ms,
        r.tmi_ms,
    ]
}

/// Whether the row carries anything beyond identity: a time, a type, a status, a TMI entry, an
/// estimate flag or a fix name.
fn has_payload(r: &FlightRow) -> bool {
    row_times(r).iter().any(|&v| v != NO_TIME)
        || r.eta_type != 0
        || r.etd_type != 0
        || r.status != 0
        || r.tmi_update != 0
        || [flag::TOD_EST, flag::TOA_EST]
            .iter()
            .any(|&pos| flag_get(r.flags, pos) != flag::ABSENT)
        || r.arr_fix != [0; 8]
        || r.dep_fix != [0; 8]
}

/// Applies flight row `i` of `rows` at replay time `now_ns`. `flights` is the SFDPS flight table
/// the link is resolved against.
pub fn apply_tfms_flight(
    t: &mut TfmsTable,
    flights: &FlightTable,
    rows: &Rows,
    i: usize,
    now_ns: i64,
) -> TfmsApplied {
    let Some(r) = flight_at(&rows.flights, i) else {
        return TfmsApplied::BadRow;
    };
    if r.flight_ref == 0 {
        t.stats.no_ref += 1;
        return TfmsApplied::NoRef;
    }
    // A time ahead of the frame that carries it is refused before it can make a flight or raise
    // the held newest time.
    if source_time_future(r.src_ms, now_ns) {
        t.stats.source_time_future += 1;
        return TfmsApplied::SourceFuture;
    }
    let (s, is_new) = match tfms_slot_of(t, r.flight_ref) {
        Some(s) => (s, false),
        None => {
            let Some(s) = slots_alloc(&mut t.slots, ref_hash(r.flight_ref)) else {
                t.stats.refused_full += 1;
                return TfmsApplied::TableFull;
            };
            blank_flight(t, s);
            set(&mut t.flight_ref, s, r.flight_ref);
            t.stats.created += 1;
            (s, true)
        }
    };
    if !is_new && t.last_src_ms.get(s).is_some_and(|&held| r.src_ms < held) {
        t.stats.out_of_order += 1;
        if let Some(c) = t.out_of_order.get_mut(s) {
            *c = c.saturating_add(1);
        }
        return TfmsApplied::OutOfOrder;
    }
    // Content for a flight whose acid or identifier the row contradicts is not applied. A row of
    // identity alone is, and the conflict is counted below.
    let contradictions = identity_contradictions(t, s, &r);
    if contradictions > 0 && has_payload(&r) {
        t.stats.conflicts += contradictions;
        t.stats.conflict_refused += 1;
        return TfmsApplied::ConflictRefused;
    }
    if t.last_src_ms.get(s).is_some_and(|&held| r.src_ms > held) {
        set(&mut t.last_src_ms, s, r.src_ms);
    }
    set(&mut t.last_update_ns, s, now_ns);
    set(&mut t.stale, s, false);
    let mut conflicts = 0;
    fill_name(&mut t.gufi, s, &r.gufi, &mut conflicts);
    fill_name(&mut t.acid, s, &r.acid, &mut conflicts);
    // A TMI flight list names its airports by FAA identifier (`IAD`), every other message by ICAO
    // (`KIAD`): they are not merged (the same split as TBFM and SFDPS, OA-RPL-005).
    if r.kind != oa_tfms::rows::kind::TMI_LIST {
        fill_name(&mut t.dep, s, &r.dep, &mut conflicts);
        fill_name(&mut t.arr, s, &r.arr, &mut conflicts);
    }
    t.stats.conflicts += conflicts;
    store_payload(t, s, &r, rows);
    if let Some(c) = t.rows.get_mut(s) {
        *c = c.saturating_add(1);
    }
    link_flight(t, s, flights);
    t.stats.applied += 1;
    if is_new {
        TfmsApplied::New
    } else {
        TfmsApplied::Updated
    }
}

/// Stores what the row carries beyond identity. A time the row replaces takes the row's type and
/// estimate flag, or none: the old value's type does not describe the new one (OA-TFMS-032).
fn store_payload(t: &mut TfmsTable, s: usize, r: &FlightRow, rows: &Rows) {
    if let Some(held) = t.times.get_mut(s) {
        for (c, v) in held.iter_mut().zip(row_times(r)) {
            if v != NO_TIME {
                *c = v;
            }
        }
    }
    if r.eta_ms != NO_TIME {
        set(&mut t.eta_type, s, r.eta_type);
    }
    if r.etd_ms != NO_TIME {
        set(&mut t.etd_type, s, r.etd_type);
    }
    if r.status != 0 {
        set(&mut t.status, s, r.status);
    }
    if r.tmi_update != 0 {
        set(&mut t.tmi_update, s, r.tmi_update);
        set(&mut t.n_fxa, s, r.n_fxa);
        set(&mut t.fca, s, pad(fca_bytes(rows, r.fca)));
    }
    if let Some(f) = t.flags.get_mut(s) {
        for (pos, time) in [(flag::TOD_EST, r.tod_ms), (flag::TOA_EST, r.toa_ms)] {
            let v = flag_get(r.flags, pos);
            if v != flag::ABSENT || time != NO_TIME {
                *f = (*f & !(3 << pos)) | (v << pos);
            }
        }
    }
    if r.arr_fix != [0; 8] {
        set(&mut t.arr_fix, s, r.arr_fix);
    }
    if r.dep_fix != [0; 8] {
        set(&mut t.dep_fix, s, r.dep_fix);
    }
}

fn fca_bytes(rows: &Rows, s: StrRef) -> &[u8] {
    text(rows, s).as_bytes()
}

/// The 12-byte flight-plan identifier the flight's `gufi` spells; none if it has none, or if it is
/// longer than 12 bytes and so cannot equal one.
fn plan_of(t: &TfmsTable, s: usize) -> Option<[u8; 12]> {
    let gufi = t.gufi.get(s).copied().unwrap_or([0; 16]);
    let fits = gufi
        .get(12..)
        .is_some_and(|rest| rest.iter().all(|&b| b == 0));
    (gufi != [0; 16] && fits).then(|| pad(&gufi))
}

/// Re-checks a link made by acid, departure and arrival against the identifier the flight holds
/// now (a text match is not identity, OA-TFMS-031). The identifier agrees if it names the linked
/// flight, which makes the link an identifier link; it disagrees if it names another flight, or
/// if the linked flight holds a different identifier. With no evidence either way the link stays.
/// Returns whether the link stays.
fn text_link_holds(t: &mut TfmsTable, s: usize, flights: &FlightTable, linked: usize) -> bool {
    let Some(plan) = plan_of(t, s) else {
        return true;
    };
    let held_plan = flights.plan_id.get(linked).copied().unwrap_or([0; 12]);
    match find_plan(flights, &plan).map(|f| f.0 as usize) {
        Some(f) if f == linked => {
            set(&mut t.link_kind, s, LINK_PLAN);
            t.stats.linked_plan += 1;
            true
        }
        Some(_) => false,
        None => held_plan == [0; 12] || held_plan == plan,
    }
}

/// Resolves slot `s`'s link to the SFDPS flight table (see the module comment).
fn link_flight(t: &mut TfmsTable, s: usize, flights: &FlightTable) {
    let held = t.link_kind.get(s).copied().unwrap_or(LINK_NONE);
    if held != LINK_NONE {
        let g = t.link.get(s).copied().unwrap_or(0);
        if let Some(linked) = slot_of_gufi(flights, g) {
            if held != LINK_ACID || text_link_holds(t, s, flights, linked) {
                return;
            }
            t.stats.link_text_disagree += 1;
        }
        set(&mut t.link_kind, s, LINK_NONE);
    }
    let gufi = t.gufi.get(s).copied().unwrap_or([0; 16]);
    if gufi != [0; 16] {
        let plan: [u8; 12] = pad(&gufi);
        // A longer identifier cannot equal a 12-byte plan identifier.
        if gufi
            .get(12..)
            .is_some_and(|rest| rest.iter().all(|&b| b == 0))
        {
            if let Some(f) = find_plan(flights, &plan) {
                if let Some(&g) = flights.gufi.get(f.0 as usize) {
                    set(&mut t.link, s, g);
                    set(&mut t.link_kind, s, LINK_PLAN);
                    t.stats.linked_plan += 1;
                }
            }
        }
        return;
    }
    let acid = t.acid.get(s).copied().unwrap_or([0; 8]);
    let dep = t.dep.get(s).copied().unwrap_or([0; 8]);
    let arr = t.arr.get(s).copied().unwrap_or([0; 8]);
    if acid == [0; 8] || dep == [0; 8] || arr == [0; 8] {
        return;
    }
    // The scan visits the whole flight table, so it is tried on the flight's 1st, 2nd, 4th, 8th
    // ... row only (at most log2(rows) + 1 scans per flight), and not at all while the flight
    // table is empty.
    let n = t.rows.get(s).copied().unwrap_or(0);
    if flights.live == 0 || n & n.wrapping_sub(1) != 0 {
        return;
    }
    let (dep, arr): ([u8; 12], [u8; 12]) = (pad(&dep), pad(&arr));
    let mut found: Option<usize> = None;
    for i in 0..flights.capacity {
        if !is_occupied(flights, Slot(i as u32)) {
            continue;
        }
        if flights.callsign.get(i) == Some(&acid)
            && flights.departure.get(i) == Some(&dep)
            && flights.arrival.get(i) == Some(&arr)
        {
            if found.is_some() {
                t.stats.ambiguous += 1;
                return;
            }
            found = Some(i);
        }
    }
    if let Some(&g) = found.and_then(|i| flights.gufi.get(i)) {
        set(&mut t.link, s, g);
        set(&mut t.link_kind, s, LINK_ACID);
        t.stats.linked_acid += 1;
    }
}

/// Evicts every flight silent for more than [`TFMS_FLIGHT_MAX_AGE_NS`] before `now_ns`; returns
/// the number evicted.
pub fn tfms_sweep(t: &mut TfmsTable, now_ns: i64) -> usize {
    let mut n = 0;
    for i in 0..t.slots.capacity {
        if !slot_live(&t.slots, i) {
            continue;
        }
        let last = t.last_update_ns.get(i).copied().unwrap_or(0);
        if now_ns.saturating_sub(last) > TFMS_FLIGHT_MAX_AGE_NS {
            slots_release(&mut t.slots, i);
            blank_flight(t, i);
            t.stats.evicted += 1;
            n += 1;
        }
    }
    t.stats.sweeps += 1;
    n
}

/// Moves the last-update time of every flight by `delta_ns`, for a step of the replay clock (the
/// time since each was heard stays what it was). Every flight is marked stale until it is
/// updated; returns the number marked.
pub fn tfms_shift_times(t: &mut TfmsTable, delta_ns: i64) -> usize {
    let mut n = 0;
    for i in 0..t.slots.capacity {
        if slot_live(&t.slots, i) {
            if let Some(v) = t.last_update_ns.get_mut(i) {
                *v = v.saturating_add(delta_ns);
            }
            if let Some(v) = t.stale.get_mut(i) {
                *v = true;
                n += 1;
            }
        }
    }
    n
}

/// The number of rows that are stale: last updated before a confirmed step of the replay clock
/// and not updated since.
pub fn tfms_stale_count(t: &TfmsTable) -> usize {
    (0..t.slots.capacity)
        .filter(|&i| slot_live(&t.slots, i) && t.stale.get(i).copied().unwrap_or(false))
        .count()
}

/// The same for the programme table.
pub fn flow_shift_times(t: &mut FlowTable, delta_ns: i64) -> usize {
    let mut n = 0;
    for i in 0..t.slots.capacity {
        if slot_live(&t.slots, i) {
            if let Some(v) = t.last_update_ns.get_mut(i) {
                *v = v.saturating_add(delta_ns);
            }
            if let Some(v) = t.stale.get_mut(i) {
                *v = true;
                n += 1;
            }
        }
    }
    n
}

/// The number of rows that are stale: last updated before a confirmed step of the replay clock
/// and not updated since.
pub fn flow_stale_count(t: &FlowTable) -> usize {
    (0..t.slots.capacity)
        .filter(|&i| slot_live(&t.slots, i) && t.stale.get(i).copied().unwrap_or(false))
        .count()
}

fn next_boundary(now: i64, step: i64) -> i64 {
    now.div_euclid(step).saturating_add(1).saturating_mul(step)
}

/// Whether a sweep is due at replay time `now_ns` on the cadence `next_sweep_ns` keeps (the first
/// call only schedules the first). Sweeps fall on multiples of [`TFMS_SWEEP_NS`], so when they
/// run does not depend on when the replay started.
pub fn tfms_due(next_sweep_ns: &mut i64, now_ns: i64) -> bool {
    if *next_sweep_ns == i64::MIN {
        *next_sweep_ns = next_boundary(now_ns, TFMS_SWEEP_NS);
        return false;
    }
    if now_ns < *next_sweep_ns {
        return false;
    }
    *next_sweep_ns = next_boundary(now_ns, TFMS_SWEEP_NS);
    true
}

fn put(h: &mut Sha256, b: &[u8]) {
    // The only failure is a message over 2^61 bytes.
    let _ = h.update(b);
}

/// Writes an identifier that can be ten digits wide. A value below `u32::MAX` is its four bytes
/// little-endian, exactly as when the identifiers were `u32` (so a checkpoint of ordinary data
/// keeps its hash); a larger one is `u32::MAX` as an escape followed by its eight bytes, which
/// keeps the encoding prefix-free (no value can be confused with the start of another).
fn put_id(h: &mut Sha256, v: u64) {
    match u32::try_from(v) {
        Ok(n) if n != u32::MAX => put(h, &n.to_le_bytes()),
        _ => {
            put(h, &u32::MAX.to_le_bytes());
            put(h, &v.to_le_bytes());
        }
    }
}

/// Writes the flight table's canonical serialisation to the hasher: the tag, the live count, the
/// totals, then every flight in ascending flight-reference order with every column, integers
/// little-endian at fixed width. Independent of slot assignment. Sorting allocates; this runs at
/// checkpoints only (C6).
pub fn tfms_hash_into(h: &mut Sha256, t: &TfmsTable) {
    let mut order: Vec<(u64, usize)> = (0..t.slots.capacity)
        .filter(|&s| slot_live(&t.slots, s))
        .filter_map(|s| t.flight_ref.get(s).map(|&k| (k, s)))
        .collect();
    order.sort_unstable();
    put(h, TFMS_HASH_TAG);
    put(h, &(order.len() as u64).to_le_bytes());
    let st = &t.stats;
    for v in [
        st.applied,
        st.created,
        st.out_of_order,
        st.refused_full,
        st.no_ref,
        st.conflicts,
        st.linked_plan,
        st.linked_acid,
        st.ambiguous,
        st.evicted,
    ] {
        put(h, &v.to_le_bytes());
    }
    if st.source_time_future + st.conflict_refused + st.link_text_disagree > 0 {
        put(h, TFMS_REFUSAL_TAG);
        for v in [
            st.source_time_future,
            st.conflict_refused,
            st.link_text_disagree,
        ] {
            put(h, &v.to_le_bytes());
        }
    }
    for &(k, s) in &order {
        put_id(h, k);
        if let Some(v) = t.last_src_ms.get(s) {
            put(h, &v.to_le_bytes());
        }
        if let Some(v) = t.last_update_ns.get(s) {
            put(h, &v.to_le_bytes());
        }
        if let Some(v) = t.gufi.get(s) {
            put(h, v);
        }
        for col in [&t.acid, &t.dep, &t.arr, &t.arr_fix, &t.dep_fix] {
            if let Some(v) = col.get(s) {
                put(h, v);
            }
        }
        if let Some(v) = t.times.get(s) {
            for x in v {
                put(h, &x.to_le_bytes());
            }
        }
        for col in [
            &t.eta_type,
            &t.etd_type,
            &t.status,
            &t.tmi_update,
            &t.link_kind,
        ] {
            if let Some(v) = col.get(s) {
                put(h, &[*v]);
            }
        }
        if let Some(v) = t.flags.get(s) {
            put(h, &v.to_le_bytes());
        }
        if let Some(v) = t.n_fxa.get(s) {
            put(h, &v.to_le_bytes());
        }
        if let Some(v) = t.fca.get(s) {
            put(h, v);
        }
        if let Some(v) = t.link.get(s) {
            put(h, &v.to_le_bytes());
        }
        if let Some(v) = t.rows.get(s) {
            put(h, &v.to_le_bytes());
        }
        if let Some(v) = t.out_of_order.get(s) {
            put(h, &v.to_le_bytes());
        }
    }
    if tfms_stale_count(t) > 0 {
        stale_hash_into(h, &t.stale, order.iter().map(|&(_, s)| s));
    }
}

// ---- programmes -------------------------------------------------------------------------------

/// Running totals of the programme table.
// A7.2: cold struct, size guard waived
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlowStats {
    /// Programme rows applied.
    pub applied: u64,
    /// Programmes added.
    pub created: u64,
    /// Rows refused because they were older than the held programme row.
    pub out_of_order: u64,
    /// Rows refused because the table was full and the programme is new.
    pub refused_full: u64,
    /// Programmes evicted at or after their end time (or by age when they have none).
    pub evicted: u64,
    /// Sweeps run.
    pub sweeps: u64,
    /// Rows refused because the programme's title or element was too long for a pool cell, or
    /// no cell was free.
    pub refused_long: u64,
    /// Applied rows by `oa_tfms::rows::prog` program type.
    pub by_program: [u64; oa_tfms::rows::prog::COUNT],
}

/// What became of one programme row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowApplied {
    /// Applied; the programme was new.
    New,
    /// Applied, replacing the held row of the same programme.
    Updated,
    /// Older than the held row; refused whole.
    OutOfOrder,
    /// New programme and the table is full; refused.
    TableFull,
    /// The row index was outside the rows (cannot happen from the pipeline).
    BadRow,
}

/// The programme table. Plain data (A1); every column has length `slots.capacity`.
// A7.2: cold struct, size guard waived (one per pipeline)
#[derive(Clone, Debug)]
pub struct FlowTable {
    /// Slot bookkeeping, keyed by the programme key.
    pub slots: Slots,
    /// Totals.
    pub stats: FlowStats,
    /// Key: message kind, program type, restriction id, number.
    pub key_kind: Vec<u8>,
    /// See `key_kind`.
    pub key_program: Vec<u8>,
    /// See `key_kind`.
    pub key_id: Vec<u64>,
    /// See `key_kind`.
    pub key_number: Vec<u64>,
    /// Key: title and element text, first 24 bytes each, zero padded.
    pub title: Vec<[u8; 24]>,
    /// See `title`.
    pub element: Vec<[u8; 24]>,
    /// `sourceTimeStamp` of the held row, Unix ms.
    pub src_ms: Vec<i64>,
    /// Start, end and event time, Unix ms; `NO_TIME` if absent.
    pub start_ms: Vec<i64>,
    /// See `start_ms`.
    pub end_ms: Vec<i64>,
    /// See `start_ms`.
    pub event_ms: Vec<i64>,
    /// Replay time of the last applied row, ns.
    pub last_update_ns: Vec<i64>,
    /// Whether the row was last updated before a confirmed step of the replay clock and has not
    /// been updated since: its age is the time since the step, not since it was heard.
    pub stale: Vec<bool>,
    /// `rate`, `rate_dep`, `rate_strat`; `NO_NUM` if absent.
    pub rates: Vec<[i32; 3]>,
    /// `referenceRestrictionId`.
    pub ref_id: Vec<u64>,
    /// `action`.
    pub action: Vec<u16>,
    /// `scope`, `status`, `flags` (`oa_tfms::rows::fflag`).
    pub state: Vec<[u8; 3]>,
    /// `sourceFacility`.
    pub facility: Vec<[u8; 8]>,
    /// Airports text, first 24 bytes.
    pub airports: Vec<[u8; 24]>,
    /// Rows applied to this programme.
    pub rows: Vec<u32>,
    /// The pool cell holding the full title and element, or `NO_CELL` when both fit the key.
    pub long_cell: Vec<u32>,
    /// Free pool cells, a stack.
    pub long_free: Vec<u32>,
    /// Lengths of the full title and element in each cell.
    pub long_len: Vec<[u16; 2]>,
    /// Full titles, `FLOW_LONG_BYTES` per cell.
    pub long_title: Vec<u8>,
    /// Full elements, `FLOW_LONG_BYTES` per cell.
    pub long_element: Vec<u8>,
}

/// An empty programme table of `capacity` programmes (use [`FLOW_CAPACITY`]) with
/// [`FLOW_LONG_CELLS`] pool cells (fewer if `capacity` is smaller: a cell is used by a programme).
pub fn new_flow_table(capacity: usize) -> FlowTable {
    new_flow_table_with(capacity, FLOW_LONG_CELLS.min(capacity))
}

/// An empty programme table of `capacity` programmes and `cells` pool cells.
pub fn new_flow_table_with(capacity: usize, cells: usize) -> FlowTable {
    let n = capacity;
    FlowTable {
        slots: new_slots(n),
        stats: FlowStats::default(),
        key_kind: vec![0; n],
        key_program: vec![0; n],
        key_id: vec![0; n],
        key_number: vec![0; n],
        title: vec![[0; 24]; n],
        element: vec![[0; 24]; n],
        src_ms: vec![NO_TIME; n],
        start_ms: vec![NO_TIME; n],
        end_ms: vec![NO_TIME; n],
        event_ms: vec![NO_TIME; n],
        last_update_ns: vec![0; n],
        stale: vec![false; n],
        rates: vec![[NO_NUM; 3]; n],
        ref_id: vec![0; n],
        action: vec![0; n],
        state: vec![[0; 3]; n],
        facility: vec![[0; 8]; n],
        airports: vec![[0; 24]; n],
        rows: vec![0; n],
        long_cell: vec![NO_CELL; n],
        long_free: (0..cells as u32).rev().collect(),
        long_len: vec![[0; 2]; cells],
        long_title: vec![0; cells * FLOW_LONG_BYTES],
        long_element: vec![0; cells * FLOW_LONG_BYTES],
    }
}

/// The programme key as held inline: kind, program, id, number, and the first 24 bytes of title
/// and element. It is the sort and hash key; a programme with a longer title or element is told
/// apart by the full strings in the pool.
type FlowKey = (u8, u8, u64, u64, [u8; 24], [u8; 24]);

fn flow_hash(k: &FlowKey) -> u64 {
    let mut b = [0u8; 66];
    b[0] = k.0;
    b[1] = k.1;
    b[2..10].copy_from_slice(&k.2.to_le_bytes());
    b[10..18].copy_from_slice(&k.3.to_le_bytes());
    b[18..42].copy_from_slice(&k.4);
    b[42..66].copy_from_slice(&k.5);
    hash_bytes(&b)
}

fn flow_key_of(t: &FlowTable, s: usize) -> Option<FlowKey> {
    Some((
        *t.key_kind.get(s)?,
        *t.key_program.get(s)?,
        *t.key_id.get(s)?,
        *t.key_number.get(s)?,
        *t.title.get(s)?,
        *t.element.get(s)?,
    ))
}

/// The first `len` bytes of cell `c` of a pool column.
fn long_part(col: &[u8], c: usize, len: u16) -> &[u8] {
    col.get(c * FLOW_LONG_BYTES..c * FLOW_LONG_BYTES + usize::from(len))
        .unwrap_or(&[])
}

/// The full title and element of slot `s`: the pool cell's if it has one, else the inline key's
/// (text has no zero bytes, so the padding is trimmed).
fn flow_full(t: &FlowTable, s: usize) -> (&[u8], &[u8]) {
    let trim = |v: &[u8]| -> usize { v.iter().position(|&b| b == 0).unwrap_or(v.len()) };
    let cell = t.long_cell.get(s).copied().unwrap_or(NO_CELL);
    if cell != NO_CELL {
        let c = cell as usize;
        let [tl, el] = t.long_len.get(c).copied().unwrap_or([0; 2]);
        return (
            long_part(&t.long_title, c, tl),
            long_part(&t.long_element, c, el),
        );
    }
    let title = t
        .title
        .get(s)
        .map_or(&[][..], |v| v.get(..trim(v)).unwrap_or(&[]));
    let element = t
        .element
        .get(s)
        .map_or(&[][..], |v| v.get(..trim(v)).unwrap_or(&[]));
    (title, element)
}

/// The slot of the programme with this key and these full strings, if held.
fn flow_find(t: &FlowTable, k: &FlowKey, title: &[u8], element: &[u8]) -> Option<usize> {
    slots_find(&t.slots, flow_hash(k), |s| {
        flow_key_of(t, s).as_ref() == Some(k) && flow_full(t, s) == (title, element)
    })
}

/// The slot of the programme with this key, if held, whose title and element fit the key.
pub fn flow_slot_of(t: &FlowTable, k: &FlowKey) -> Option<usize> {
    let trim = |v: &[u8]| -> usize { v.iter().position(|&b| b == 0).unwrap_or(v.len()) };
    let (title, element) = (
        k.4.get(..trim(&k.4)).unwrap_or(&[]),
        k.5.get(..trim(&k.5)).unwrap_or(&[]),
    );
    flow_find(t, k, title, element)
}

/// Number of programmes held.
pub fn flow_live(t: &FlowTable) -> usize {
    t.slots.live
}

fn blank_flow(t: &mut FlowTable, s: usize) {
    set(&mut t.key_kind, s, 0);
    set(&mut t.key_program, s, 0);
    set(&mut t.key_id, s, 0);
    set(&mut t.key_number, s, 0);
    set(&mut t.title, s, [0; 24]);
    set(&mut t.element, s, [0; 24]);
    set(&mut t.src_ms, s, NO_TIME);
    set(&mut t.start_ms, s, NO_TIME);
    set(&mut t.end_ms, s, NO_TIME);
    set(&mut t.event_ms, s, NO_TIME);
    set(&mut t.last_update_ns, s, 0);
    set(&mut t.stale, s, false);
    set(&mut t.rates, s, [NO_NUM; 3]);
    set(&mut t.ref_id, s, 0);
    set(&mut t.action, s, 0);
    set(&mut t.state, s, [0; 3]);
    set(&mut t.facility, s, [0; 8]);
    set(&mut t.airports, s, [0; 24]);
    set(&mut t.rows, s, 0);
    if let Some(c) = t.long_cell.get_mut(s) {
        if *c != NO_CELL {
            t.long_free.push(*c);
            *c = NO_CELL;
        }
    }
}

/// Applies flow row `i` of `rows` at replay time `now_ns`.
pub fn apply_tfms_flow(t: &mut FlowTable, rows: &Rows, i: usize, now_ns: i64) -> FlowApplied {
    let Some(r) = flow_at(&rows.flows, i) else {
        return FlowApplied::BadRow;
    };
    let (title, element) = (
        text(rows, r.title).as_bytes(),
        text(rows, r.element).as_bytes(),
    );
    let key: FlowKey = (r.kind, r.program, r.id, r.number, pad(title), pad(element));
    let (s, is_new) = match flow_find(t, &key, title, element) {
        Some(s) => (s, false),
        None => {
            let long = title.len() > 24 || element.len() > 24;
            if long && (title.len() > FLOW_LONG_BYTES || element.len() > FLOW_LONG_BYTES) {
                t.stats.refused_long += 1;
                return FlowApplied::TableFull;
            }
            if long && t.long_free.is_empty() {
                t.stats.refused_long += 1;
                return FlowApplied::TableFull;
            }
            let Some(s) = slots_alloc(&mut t.slots, flow_hash(&key)) else {
                t.stats.refused_full += 1;
                return FlowApplied::TableFull;
            };
            blank_flow(t, s);
            let cell = if long { t.long_free.pop() } else { None };
            if let Some(c) = cell {
                let at = c as usize * FLOW_LONG_BYTES;
                for (col, v) in [(&mut t.long_title, title), (&mut t.long_element, element)] {
                    if let Some(d) = col.get_mut(at..at + v.len()) {
                        d.copy_from_slice(v);
                    }
                }
                set(
                    &mut t.long_len,
                    c as usize,
                    [title.len() as u16, element.len() as u16],
                );
                set(&mut t.long_cell, s, c);
            }
            set(&mut t.key_kind, s, key.0);
            set(&mut t.key_program, s, key.1);
            set(&mut t.key_id, s, key.2);
            set(&mut t.key_number, s, key.3);
            set(&mut t.title, s, key.4);
            set(&mut t.element, s, key.5);
            t.stats.created += 1;
            (s, true)
        }
    };
    if !is_new && t.src_ms.get(s).is_some_and(|&held| r.src_ms < held) {
        t.stats.out_of_order += 1;
        return FlowApplied::OutOfOrder;
    }
    set(&mut t.src_ms, s, r.src_ms);
    set(&mut t.last_update_ns, s, now_ns);
    set(&mut t.stale, s, false);
    for (col, v) in [
        (&mut t.start_ms, r.start_ms),
        (&mut t.end_ms, r.end_ms),
        (&mut t.event_ms, r.event_ms),
    ] {
        if v != NO_TIME {
            set(col, s, v);
        }
    }
    if let Some(rates) = t.rates.get_mut(s) {
        for (h, v) in rates.iter_mut().zip([r.rate, r.rate_dep, r.rate_strat]) {
            if v != NO_NUM {
                *h = v;
            }
        }
    }
    if r.ref_id != 0 {
        set(&mut t.ref_id, s, r.ref_id);
    }
    if r.action != 0 {
        set(&mut t.action, s, r.action);
    }
    set(&mut t.state, s, [r.scope, r.status, r.flags]);
    if r.facility != [0; 8] {
        set(&mut t.facility, s, r.facility);
    }
    let airports = text(rows, r.airports);
    if !airports.is_empty() {
        set(&mut t.airports, s, pad(airports.as_bytes()));
    }
    if let Some(c) = t.rows.get_mut(s) {
        *c = c.saturating_add(1);
    }
    t.stats.applied += 1;
    if let Some(c) = t.stats.by_program.get_mut(r.program as usize) {
        *c += 1;
    }
    if is_new {
        FlowApplied::New
    } else {
        FlowApplied::Updated
    }
}

/// Evicts every programme whose end time is before `now_ns` (or, with no end time, that has been
/// silent for [`TFMS_FLOW_MAX_AGE_NS`]); returns the number evicted.
pub fn flow_sweep(t: &mut FlowTable, now_ns: i64) -> usize {
    let now_ms = now_ns.div_euclid(1_000_000);
    let mut n = 0;
    for i in 0..t.slots.capacity {
        if !slot_live(&t.slots, i) {
            continue;
        }
        let end = t.end_ms.get(i).copied().unwrap_or(NO_TIME);
        let last = t.last_update_ns.get(i).copied().unwrap_or(0);
        let gone = if end != NO_TIME {
            now_ms > end
        } else {
            now_ns.saturating_sub(last) > TFMS_FLOW_MAX_AGE_NS
        };
        if gone {
            slots_release(&mut t.slots, i);
            blank_flow(t, i);
            t.stats.evicted += 1;
            n += 1;
        }
    }
    t.stats.sweeps += 1;
    n
}

/// Writes the programme table's canonical serialisation to the hasher, in key order.
pub fn flow_hash_into(h: &mut Sha256, t: &FlowTable) {
    let mut order: Vec<(FlowKey, usize)> = (0..t.slots.capacity)
        .filter(|&s| slot_live(&t.slots, s))
        .filter_map(|s| flow_key_of(t, s).map(|k| (k, s)))
        .collect();
    // Programmes alike in the inline key are told apart by their full strings.
    order.sort_unstable_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| flow_full(t, a.1).cmp(&flow_full(t, b.1)))
    });
    put(h, FLOW_HASH_TAG);
    put(h, &(order.len() as u64).to_le_bytes());
    let st = &t.stats;
    for v in [
        st.applied,
        st.created,
        st.out_of_order,
        st.refused_full,
        st.evicted,
    ] {
        put(h, &v.to_le_bytes());
    }
    for v in st.by_program {
        put(h, &v.to_le_bytes());
    }
    for &(k, s) in &order {
        put(h, &[k.0, k.1]);
        put_id(h, k.2);
        put_id(h, k.3);
        put(h, &k.4);
        put(h, &k.5);
        for col in [
            &t.src_ms,
            &t.start_ms,
            &t.end_ms,
            &t.event_ms,
            &t.last_update_ns,
        ] {
            if let Some(v) = col.get(s) {
                put(h, &v.to_le_bytes());
            }
        }
        if let Some(v) = t.rates.get(s) {
            for x in v {
                put(h, &x.to_le_bytes());
            }
        }
        if let Some(&v) = t.ref_id.get(s) {
            put_id(h, v);
        }
        if let Some(v) = t.action.get(s) {
            put(h, &v.to_le_bytes());
        }
        if let Some(v) = t.state.get(s) {
            put(h, v);
        }
        if let Some(v) = t.facility.get(s) {
            put(h, v);
        }
        if let Some(v) = t.airports.get(s) {
            put(h, v);
        }
        if let Some(v) = t.rows.get(s) {
            put(h, &v.to_le_bytes());
        }
    }
    let any_long = order
        .iter()
        .any(|&(_, s)| t.long_cell.get(s).is_some_and(|&c| c != NO_CELL));
    if any_long || st.refused_long > 0 {
        put(h, FLOW_LONG_TAG);
        put(h, &st.refused_long.to_le_bytes());
        for &(_, s) in &order {
            if t.long_cell.get(s).is_some_and(|&c| c != NO_CELL) {
                let (title, element) = flow_full(t, s);
                put(h, &(title.len() as u32).to_le_bytes());
                put(h, title);
                put(h, &(element.len() as u32).to_le_bytes());
                put(h, element);
            }
        }
    }
    if flow_stale_count(t) > 0 {
        stale_hash_into(h, &t.stale, order.iter().map(|&(_, s)| s));
    }
}
