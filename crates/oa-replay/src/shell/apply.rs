//! Applying decoded feed rows to the flight table. Core (pure, B1): free functions over plain
//! data, time passed in (B4), no allocation (C1).
//!
//! Rules (REQUIREMENTS OA-RPL-*):
//!
//! * **Ordering.** An SFDPS row that carries a position older than the flight's last position
//!   time does not overwrite it: the position, altitude, speeds and position time of that row
//!   are dropped and the row is counted as out of order, while its other fields (amendments,
//!   handoffs) still apply, since a plan message often repeats the last known position. (A
//!   position with no `positionTime` is ordered by the message timestamp.) A TBFM row older than
//!   the flight's last TBFM `msgTime` is refused whole and counted the same way; a refused row
//!   is not an update and does not keep the flight alive.
//! * **Position time.** The position time is written only together with a position: a row whose
//!   position is missing or malformed leaves the held position time as it was, whatever
//!   `positionTime` it carries.
//! * **Source time.** Each flight keeps the timestamp of the newest SFDPS message applied to it
//!   (`flight@timestamp`). A message older than that is a stale amendment, counted: it does not
//!   change the flight's status, controlling unit or computer id and does not claim a flight-plan
//!   identifier (identity fields that only fill an empty column still apply, as does a position
//!   by its own rule above). A claim on a flight-plan identifier another flight holds succeeds
//!   only if that flight's newest message is older than the claiming one; otherwise it is refused
//!   and counted, so a late message of a flight that lost a reused identifier cannot take it
//!   back. A message with no usable timestamp is applied as before and counted separately.
//! * **Identity.** Callsign, departure, arrival and aircraft type fill an empty column. A
//!   different non-empty value is a field conflict: counted, and the value held is kept
//!   (INTERFACES IF-R5: refuse and flag, do not quietly change identity). The computer id is not
//!   identity: each centre's host assigns its own, so SFDPS overwrites it with the latest. TBFM
//!   gives callsign, aircraft type (its `typ` without the `/` suffix) and, only into an empty
//!   column, the computer id; its airports are FAA three-letter codes (`LAX`) where SFDPS uses
//!   ICAO (`KLAX`), so they are not merged.
//! * **Linking TBFM to SFDPS.** The TBFM `gufi` attribute is a 10-character identifier that
//!   equals SFDPS `flightPlan@identifier`, not the SFDPS GUFI (a UUID); on the real feeds it
//!   linked 1,012 of the 1,522 distinct TBFM `gufi` values seen to a flight plan in the SFDPS
//!   recording (the rest are flights SFDPS had not yet published or outside its coverage). So
//!   TBFM rows are linked through the flight-plan index. A TBFM `gufi` that matches nothing
//!   makes a new flight (keyed by the identifier under a `TBFM` tag, flagged [`TBFM_ORIGIN`]);
//!   if SFDPS later reports that flight plan, the flight takes its real GUFI. When `gufi` is
//!   absent the row links through `(centre, tmaId)`, and if that matches nothing it is counted
//!   as unlinked and not applied.
//! * **Metering state is keyed by meter fix.** A flight holds up to [`METER_SLOTS`] meter fixes,
//!   each with its own ETA, STA, runway and frozen state ([`crate::table::Meter`]); a section for
//!   one fix never changes another's. An `mrp`, ETA, STA or schedule section with no fix name
//!   applies to no fix and is counted (`metering_fix_unknown`); a fifth fix is counted
//!   (`metering_overflow`) and overwrites nothing. A schedule-flag word that is neither `YES` nor
//!   `NO` makes the fix's frozen state unknown, not unfrozen.
//! * **TBFM `DEL`.** A `DEL` change type on the `air` clears every fix; on the `mrp` section it
//!   clears that section's fix only. It does not remove the flight, and a `DEL` for a flight the
//!   table does not hold makes none (`delete_unknown`).
//! * **Cleared values.** An empty `eta_mfx` or `sta_mfx` element removes the held ETA or STA of
//!   that fix (`metering_cleared`); each held ETA and STA keeps the `msgTime` of the message that
//!   gave it.
//! * **Contradiction.** A TBFM row that sets or deletes metering for a flight whose callsign it
//!   contradicts is not applied (`conflict_refused`); a row of identity alone (`flt`) applies as
//!   before and the conflict is counted.
//! * **Future source time.** A TBFM `msgTime` more than 300 s after the frame's receive time is
//!   refused whole and counted (`source_time_future`); it does not raise the held newest time.
//! * **Heard again.** A row marked stale by a step of the replay clock stays stale until an
//!   accepted update carries what the row shows. For SFDPS that is an update whose position was
//!   not refused as older and that carries a position or a flight status; a refused older
//!   position, or an amendment with neither, updates the other fields and the update time but does
//!   not clear the mark. For TBFM it is an update that carries metering state (a `DEL`, a meter
//!   fix, a runway, a time, or a freeze flag); a row of identity alone (callsign, type) does not.
//!   A row refused whole as older is not an update at all.
//! * **Full table.** A new flight with no free slot is refused and counted; nothing is evicted
//!   to make room.
//! * **Flight state.** An SFDPS row that carries a flight status sets the flight's state class
//!   (`flags` bits [`CLASS_MASK`]: active, proposed, finished; none until one is seen), which
//!   the sweep reads for how long the flight may stay silent ([`crate::TableConfig`]). A row
//!   without a status leaves the class as it was.
//! * **Update time.** `last_update_ns` is the largest replay time applied and `last_source` the
//!   source at that time (ties broken by the larger source), so the table state does not depend
//!   on the order in which commuting updates arrive.
//!
//! An empty element is read as clearing the value it names (docs/TBFM_SURVEY.md, open question 2
//! leaves this unconfirmed); only the ETA and STA are acted on, and the clear is counted.

use oa_fixm::{has_field, Events, Field};
use oa_tbfm::rows::{change, pt, sch_flag, section};
use oa_tbfm::{is_cleared, row_at, sch_get, Field as TField, Row, Rows, NO_TIME};

use crate::core::table::{
    claim_plan, claim_tma, class_of_status, create_flight, find_gufi, find_plan, find_tma,
    meter_clear, meter_slot, rekey_flight, slot_mut, slot_ref, source_time_future, FlightTable,
    Meter, MeterSlot, Slot, SlotMut, BLANK_METER, CLASS_MASK, FEED_SFDPS, FEED_TBFM, HAS_ALT,
    HAS_GS, HAS_POS, HAS_VEL, METER_SLOTS, TBFM_ORIGIN,
};

/// What applying one row did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    /// The row changed (or confirmed) the flight state.
    Applied,
    /// SFDPS only: the row's position was older than the flight's, so it was not applied, and
    /// counted out of order; the rest of the row was applied.
    AppliedStalePosition,
    /// Refused: older than what the flight already holds. Counted.
    OutOfOrder,
    /// Refused: the table is full and the flight is new. Counted.
    TableFull,
    /// TBFM row with no usable key: not applied. Counted.
    Unlinked,
    /// The row index is out of range, or the table failed an internal check. Not applied; the
    /// caller counts it as an error.
    BadRow,
    /// Refused: its message time is more than [`crate::table::MAX_FUTURE_NS`] after the frame's
    /// receive time. Counted.
    SourceFuture,
    /// TBFM only: the row sets or deletes metering for a flight whose callsign it contradicts.
    /// Counted.
    ConflictRefused,
    /// TBFM only: a `DEL` for a flight the table does not hold. No flight is made. Counted.
    DeleteUnknown,
}

/// The tag that marks a TBFM-first flight's key: ASCII `TBFM` in the top 32 bits, the 12-byte
/// identifier below. A real GUFI is a random UUID, so it carries this tag with probability 2^-32;
/// such a collision would merely make the two flights one, which the plan index would anyway.
const TBFM_TAG: u128 = 0x5442_464d << 96;

fn tbfm_key(id: &[u8; 12]) -> u128 {
    let mut v = 0u128;
    for &b in id {
        v = (v << 8) | u128::from(b);
    }
    TBFM_TAG | v
}

/// `src` copied into an `N`-byte zero-padded array, cut if longer.
fn fit<const N: usize>(src: &[u8]) -> [u8; N] {
    let mut o = [0u8; N];
    let n = src.len().min(N);
    if let (Some(d), Some(s)) = (o.get_mut(..n), src.get(..n)) {
        d.copy_from_slice(s);
    }
    o
}

/// Identity merge: empty fills, equal confirms, different is a conflict (the held value stays).
/// Returns 1 for a conflict, else 0.
fn ident<const N: usize>(held: &mut [u8; N], new: &[u8; N], conflicts: &mut u32) -> u64 {
    if new.iter().all(|&b| b == 0) {
        return 0;
    }
    if held.iter().all(|&b| b == 0) {
        *held = *new;
        return 0;
    }
    if held != new {
        *conflicts = conflicts.saturating_add(1);
        return 1;
    }
    0
}

/// Records an applied update: count, last update time and source (largest time wins). The stale
/// mark is cleared only when the update `heard` the row, that is, carried what the row shows.
fn touch(c: &mut SlotMut<'_>, now_ns: i64, feed: u8, source: [u8; 2], heard: bool) {
    let newer = *c.last_feed == 0
        || now_ns > *c.last_update_ns
        || (now_ns == *c.last_update_ns && (feed, source) > (*c.last_feed, *c.last_source));
    if newer {
        *c.last_update_ns = now_ns;
        *c.last_feed = feed;
        *c.last_source = source;
    }
    *c.updates = c.updates.saturating_add(1);
    if heard {
        *c.stale = false;
    }
}

fn refuse_out_of_order(t: &mut FlightTable, s: Slot) -> Applied {
    if let Some(c) = slot_mut(t, s) {
        *c.out_of_order = c.out_of_order.saturating_add(1);
    }
    t.stats.out_of_order += 1;
    Applied::OutOfOrder
}

/// Applies row `i` of `ev` (an SFDPS flight event) at replay time `now_ns`.
pub fn apply_sfdps(t: &mut FlightTable, ev: &Events, i: usize, now_ns: i64) -> Applied {
    if i >= ev.len {
        return Applied::BadRow;
    }
    let (Some(&gufi), Some(&ts_ms)) = (ev.gufi.get(i), ev.ts_ms.get(i)) else {
        return Applied::BadRow;
    };
    let plan = if has_field(ev, i, Field::FlightPlanId) {
        ev.plan_id.get(i).copied()
    } else {
        None
    };
    let slot = match find_gufi(t, gufi) {
        Some(s) => s,
        None => {
            let first_seen_by_tbfm = plan
                .and_then(|p| find_plan(t, &p))
                .filter(|&s| slot_ref(t, s).is_some_and(|c| c.flags & TBFM_ORIGIN != 0));
            match first_seen_by_tbfm {
                Some(s) => {
                    if !rekey_flight(t, s, gufi) {
                        return Applied::BadRow;
                    }
                    if let Some(c) = slot_mut(t, s) {
                        *c.flags &= !TBFM_ORIGIN;
                    }
                    t.stats.promoted += 1;
                    s
                }
                None => match create_flight(t, gufi) {
                    Some(s) => s,
                    None => {
                        t.stats.refused_full += 1;
                        return Applied::TableFull;
                    }
                },
            }
        }
    };

    let has_pos = has_field(ev, i, Field::Position);
    // The position time travels with a position: a row whose position is missing or malformed
    // has no position time either, so it cannot make a later, older but valid position stale.
    let ptime = if !has_pos {
        None
    } else if has_field(ev, i, Field::PositionTime) {
        ev.pos_time_ms.get(i).copied()
    } else {
        Some(ts_ms)
    };
    // A position older than the one held is not applied; the rest of the row still is.
    let stale = match (ptime, slot_ref(t, slot)) {
        (Some(pt), Some(c)) => *c.pos_time_ms != NO_TIME && pt < *c.pos_time_ms,
        _ => false,
    };
    // The message's own timestamp orders SFDPS messages for one flight. A message older than the
    // newest one applied to the flight must not roll back its status, controlling unit, computer
    // id or flight-plan ownership.
    let src_ms = if ts_ms > 0 { ts_ms } else { NO_TIME };
    let stale_amend = src_ms != NO_TIME
        && slot_ref(t, slot).is_some_and(|c| *c.src_ms != NO_TIME && src_ms < *c.src_ms);
    if src_ms == NO_TIME {
        t.stats.no_source_time += 1;
    }
    if stale_amend {
        t.stats.stale_amendments += 1;
    }
    if let (Some(p), false) = (plan, stale_amend) {
        claim_plan(t, slot, &p, src_ms);
    }

    let mut conflicts = 0u64;
    {
        let Some(mut c) = slot_mut(t, slot) else {
            return Applied::BadRow;
        };
        let mut conf = *c.conflicts;
        if let (true, Some(v)) = (has_field(ev, i, Field::Callsign), ev.callsign.get(i)) {
            conflicts += ident(c.callsign, v, &mut conf);
        }
        if let (true, false, Some(v)) = (
            has_field(ev, i, Field::ComputerId),
            stale_amend,
            ev.computer_id.get(i),
        ) {
            // Each centre's host assigns its own id, so a flight's id changes as it crosses
            // centres: the latest is kept, and a change is not a conflict.
            *c.computer_id = *v;
        }
        if let (true, Some(v)) = (has_field(ev, i, Field::Departure), ev.departure.get(i)) {
            conflicts += ident(c.departure, v, &mut conf);
        }
        if let (true, Some(v)) = (has_field(ev, i, Field::Arrival), ev.arrival.get(i)) {
            conflicts += ident(c.arrival, v, &mut conf);
        }
        if let (true, Some(v)) = (
            has_field(ev, i, Field::AircraftType),
            ev.aircraft_type.get(i),
        ) {
            conflicts += ident(c.aircraft_type, v, &mut conf);
        }
        *c.conflicts = conf;
        if has_pos && !stale {
            if let (Some(&la), Some(&lo)) = (ev.lat_e7.get(i), ev.lon_e7.get(i)) {
                *c.lat_e7 = la;
                *c.lon_e7 = lo;
                *c.flags |= HAS_POS;
                if let Some(pt) = ptime {
                    *c.pos_time_ms = pt;
                }
            }
        }
        if let (true, false, Some(&v)) = (
            has_field(ev, i, Field::ReportedAlt),
            stale,
            ev.reported_ft.get(i),
        ) {
            *c.alt_ft = v;
            *c.flags |= HAS_ALT;
        }
        if let (true, false, Some(&v)) = (
            has_field(ev, i, Field::GroundSpeed),
            stale,
            ev.gs_dkt.get(i),
        ) {
            *c.gs_dkt = v;
            *c.flags |= HAS_GS;
        }
        if let (true, false, Some(&x), Some(&y)) = (
            has_field(ev, i, Field::Velocity),
            stale,
            ev.vx_dkt.get(i),
            ev.vy_dkt.get(i),
        ) {
            *c.vx_dkt = x;
            *c.vy_dkt = y;
            *c.flags |= HAS_VEL;
        }
        if stale {
            *c.out_of_order = c.out_of_order.saturating_add(1);
        }
        if let (true, false, Some(v)) = (
            has_field(ev, i, Field::ControllingUnit),
            stale_amend,
            ev.ctrl.get(i),
        ) {
            *c.ctrl = *v;
        }
        let status = has_field(ev, i, Field::Status) && !stale_amend;
        if let (true, Some(&st)) = (status, ev.status.get(i)) {
            *c.flags = (*c.flags & !CLASS_MASK) | class_of_status(st);
        }
        if src_ms != NO_TIME && src_ms > *c.src_ms {
            *c.src_ms = src_ms;
        }
        let source = if has_field(ev, i, Field::Source) {
            ev.source.get(i).copied().unwrap_or([0; 2])
        } else {
            [0; 2]
        };
        let heard = !stale && (has_pos || status);
        touch(&mut c, now_ns, FEED_SFDPS, source, heard);
    }
    t.stats.conflicts += conflicts;
    t.stats.sfdps_applied += 1;
    if stale {
        t.stats.out_of_order += 1;
        return Applied::AppliedStalePosition;
    }
    Applied::Applied
}

/// Whether the row deletes metering: its `air` or its `mrp` section says `DEL`.
fn is_delete(row: &Row) -> bool {
    row.air_type == change::DEL || (row.section == section::MRP && row.sect_type == change::DEL)
}

/// The flight a TBFM row belongs to: found by `gufi` (the flight-plan identifier) or by
/// `(centre, tmaId)`, or made for an unknown `gufi`. A delete never makes a flight.
fn tbfm_flight(t: &mut FlightTable, row: &Row, delete: bool) -> Result<Slot, Applied> {
    if row.gufi == [0; 12] {
        if row.tma_id == [0; 8] || row.center == [0; 4] {
            t.stats.tbfm_unlinked += 1;
            return Err(Applied::Unlinked);
        }
        return match find_tma(t, &row.center, &row.tma_id) {
            Some(s) => {
                t.stats.tbfm_linked_tma += 1;
                Ok(s)
            }
            None => {
                t.stats.tbfm_unlinked += 1;
                Err(Applied::Unlinked)
            }
        };
    }
    let key = tbfm_key(&row.gufi);
    if let Some(s) = find_plan(t, &row.gufi).or_else(|| find_gufi(t, key)) {
        t.stats.tbfm_linked_gufi += 1;
        return Ok(s);
    }
    if delete {
        // Deleting what the table does not hold makes nothing.
        t.stats.delete_unknown += 1;
        return Err(Applied::DeleteUnknown);
    }
    let Some(s) = create_flight(t, key) else {
        t.stats.refused_full += 1;
        return Err(Applied::TableFull);
    };
    if let Some(c) = slot_mut(t, s) {
        *c.flags |= TBFM_ORIGIN;
    }
    claim_plan(t, s, &row.gufi, NO_TIME);
    t.stats.tbfm_created += 1;
    Ok(s)
}

/// What a row's metering content did, beyond the columns it set.
#[derive(Clone, Copy, Default)]
struct MeterOut {
    /// The row carried metering state, so it says the row is current.
    heard: bool,
    fix_unknown: u64,
    overflow: u64,
    cleared: u64,
}

fn put_at<T>(a: &mut [T; METER_SLOTS], i: usize, v: T) {
    if let Some(x) = a.get_mut(i) {
        *x = v;
    }
}

/// A held ETA or STA of one fix: set from the row (with the row's message time), or removed
/// when the element came empty. A row that has neither leaves it.
fn meter_time(
    val: &mut [i64; METER_SLOTS],
    msg: &mut [i64; METER_SLOTS],
    i: usize,
    v: i64,
    cleared: bool,
    msg_ms: i64,
    o: &mut MeterOut,
) {
    if v != NO_TIME {
        put_at(val, i, v);
        put_at(msg, i, msg_ms);
    } else if cleared {
        put_at(val, i, NO_TIME);
        put_at(msg, i, NO_TIME);
        o.cleared += 1;
    }
}

/// Sets the frozen state of slot `i` from a schedule-flag word: `YES` and `NO` are known, any
/// other word is unknown (the frozen bit is cleared and the unknown bit set, so it is never read
/// as unfrozen); no word leaves it.
fn meter_frozen(m: &mut Meter, i: usize, word: u8) {
    let bit = 1u8 << i;
    match word {
        sch_flag::YES => {
            m.frozen |= bit;
            m.frozen_unknown &= !bit;
        }
        sch_flag::NO => {
            m.frozen &= !bit;
            m.frozen_unknown &= !bit;
        }
        sch_flag::UNKNOWN => {
            m.frozen &= !bit;
            m.frozen_unknown |= bit;
        }
        _ => {}
    }
}

/// Applies one row's metering content to the flight's [`Meter`], keyed by the row's meter fix. A
/// whole-`air` delete clears every fix; an `mrp` delete clears its own fix; an ETA, STA, schedule
/// or `mrp` section with no fix name applies to none (counted).
fn apply_metering(m: &mut Meter, row: &Row) -> MeterOut {
    let mut o = MeterOut::default();
    if row.air_type == change::DEL {
        *m = BLANK_METER;
        o.heard = true;
        return o;
    }
    let sect = row.section;
    if !matches!(
        sect,
        section::MRP | section::ETA | section::STA | section::SCH
    ) {
        return o;
    }
    if row.mfx == [0; 8] {
        o.fix_unknown = 1;
        return o;
    }
    let slot = meter_slot(m, &row.mfx);
    if sect == section::MRP && row.sect_type == change::DEL {
        if let MeterSlot::Held(i) = slot {
            meter_clear(m, i);
        }
        o.heard = true;
        return o;
    }
    let i = match slot {
        MeterSlot::Held(i) | MeterSlot::Free(i) => i,
        MeterSlot::Full => {
            o.overflow = 1;
            return o;
        }
    };
    // A row that names a fix says the flight is metered at it.
    put_at(&mut m.fix, i, row.mfx);
    o.heard = true;
    let eta = row.eta_ms.get(pt::MFX).copied().unwrap_or(NO_TIME);
    // Preserve the source point: an STA for SFX is not an MFX STA. The public FAA example
    // documents this distinction, and no substitution is made when the MFX value is absent.
    let sta = row.sta_ms.get(pt::MFX).copied().unwrap_or(NO_TIME);
    match sect {
        section::MRP => {
            if row.rwy != [0; 4] {
                put_at(&mut m.runway, i, row.rwy);
            }
        }
        section::ETA => {
            let c = is_cleared(row.cleared, TField::EtaMfx);
            meter_time(
                &mut m.eta_ms,
                &mut m.eta_msg_ms,
                i,
                eta,
                c,
                row.msg_ms,
                &mut o,
            );
        }
        section::STA => {
            let c = is_cleared(row.cleared, TField::StaMfx);
            meter_time(
                &mut m.sta_ms,
                &mut m.sta_msg_ms,
                i,
                sta,
                c,
                row.msg_ms,
                &mut o,
            );
        }
        _ => meter_frozen(m, i, sch_get(row.sch, sch_flag::SFZ)),
    }
    o
}

/// Whether the row's callsign differs from the flight's held, non-empty one.
fn callsign_conflicts(t: &FlightTable, s: Slot, row: &Row) -> bool {
    let new: [u8; 8] = fit(&row.aid);
    new != [0; 8] && slot_ref(t, s).is_some_and(|c| *c.callsign != [0; 8] && *c.callsign != new)
}

/// Counts a callsign conflict of a row whose payload is refused, and the refusal.
fn refuse_conflict(t: &mut FlightTable, s: Slot) -> Applied {
    if let Some(c) = slot_mut(t, s) {
        *c.conflicts = c.conflicts.saturating_add(1);
    }
    t.stats.conflicts += 1;
    t.stats.conflict_refused += 1;
    Applied::ConflictRefused
}

/// Applies row `i` of `rows` (a TBFM metering row) at replay time `now_ns`.
pub fn apply_tbfm(t: &mut FlightTable, rows: &Rows, i: usize, now_ns: i64) -> Applied {
    let Some(row) = row_at(rows, i) else {
        return Applied::BadRow;
    };
    if source_time_future(row.msg_ms, now_ns) {
        t.stats.source_time_future += 1;
        return Applied::SourceFuture;
    }
    let delete = is_delete(&row);
    let slot = match tbfm_flight(t, &row, delete) {
        Ok(s) => s,
        Err(a) => return a,
    };
    if let Some(c) = slot_ref(t, slot) {
        if row.msg_ms != NO_TIME && *c.tbfm_msg_ms != NO_TIME && row.msg_ms < *c.tbfm_msg_ms {
            return refuse_out_of_order(t, slot);
        }
    }
    // A row that sets or deletes metering for a flight whose callsign it contradicts is not
    // applied: the callsign is the only evidence the row is about this flight. A row of identity
    // alone (the `flt` section) is applied as before and the conflict counted.
    let payload = delete || row.section != section::FLT;
    if payload && callsign_conflicts(t, slot, &row) {
        return refuse_conflict(t, slot);
    }
    if row.tma_id != [0; 8] && row.center != [0; 4] {
        claim_tma(t, slot, &row.center, &row.tma_id);
    }
    let mut conflicts = 0u64;
    let out = {
        let Some(mut c) = slot_mut(t, slot) else {
            return Applied::BadRow;
        };
        let mut conf = *c.conflicts;
        conflicts += ident(c.callsign, &fit::<8>(&row.aid), &mut conf);
        // `cid` is the TBFM centre's host id: it only fills an empty column (SFDPS owns it).
        // `apt` and `dap` are FAA three-letter identifiers (LAX) where SFDPS has ICAO (KLAX), so
        // they are not merged into the airport columns.
        if c.computer_id.iter().all(|&b| b == 0) {
            *c.computer_id = fit::<4>(&row.cid);
        }
        if row.section == section::FLT {
            // `typ` is the type with an equipment suffix (`A320/L`); keep the designator.
            let end = row
                .typ
                .iter()
                .position(|&b| b == b'/')
                .unwrap_or(row.typ.len());
            let ty = row.typ.get(..end).unwrap_or(&[]);
            conflicts += ident(c.aircraft_type, &fit::<4>(ty), &mut conf);
        }
        *c.conflicts = conf;
        let out = apply_metering(c.meter, &row);
        if row.msg_ms != NO_TIME && row.msg_ms > *c.tbfm_msg_ms {
            *c.tbfm_msg_ms = row.msg_ms;
        }
        touch(&mut c, now_ns, FEED_TBFM, [0; 2], out.heard);
        out
    };
    t.stats.conflicts += conflicts;
    t.stats.metering_fix_unknown += out.fix_unknown;
    t.stats.metering_overflow += out.overflow;
    t.stats.metering_cleared += out.cleared;
    t.stats.tbfm_applied += 1;
    Applied::Applied
}
