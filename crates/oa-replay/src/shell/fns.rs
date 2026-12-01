//! The FNS table: the NOTAMs in force, applied from `oa_notam` rows. Core (pure, B1): no I/O, no
//! clock (time is an argument, B4), no allocation after [`new_fns_table`] (C1).
//!
//! **Identity.** A NOTAM is its series, number and year (`A0042/26`). A NOTAM in the local format
//! has no series (47 of the 112 messages of the 2026-11-14 sample) and its number is numbered per
//! location, so its series is taken to be `!` followed by its location code (`!QQA`), which cannot
//! collide with a real series letter. A row with neither a series nor a location has no identity.
//! The identity is (series or `!`+location, number, year) in every format: international and
//! domestic NOTAMs with a series are numbered per series, local ones per location. A local row that
//! cancels or replaces names the referred NOTAM by number and year; the referred series is then
//! `!` + the row's own location. A row with a series and a referred number and year but no
//! referred series names no NOTAM.
//! Rows are applied by type:
//!
//! * new (or no type): stored. A row for a NOTAM already held replaces it unless its `issued`
//!   time is older than the held one's, which is refused whole and counted. An unknown `issued`
//!   (on the row or the held one) never orders: the row is applied, and counted in
//!   `issued_unknown`;
//! * replace: the NOTAM named by the row's referred series, number and year is removed and the
//!   row is stored; a replacement naming nothing held is counted and stored all the same;
//! * cancel: the NOTAM named by the referred series, number and year is removed, unless the held
//!   version was issued after the cancellation (then it is kept and the cancellation counted in
//!   `cancel_stale`); the cancelling NOTAM itself is not stored. A cancellation naming nothing held is counted (it is ordinary
//!   when the target expired first, or was issued before the recording began).
//!
//! **Tombstones.** A cancellation or replacement leaves a tombstone of the NOTAM it removed (or
//! named, if it was not held): its identity and the `issued` time of the cancelling or replacing
//! NOTAM. A new or replacing row whose identity has a tombstone and whose `issued` time is not
//! later than the tombstone's is a redelivery of a NOTAM that was already cancelled or replaced,
//! and is refused and counted (`tomb_refused`; the pipeline counts it as out of order), so a
//! redelivery cannot bring it back; a cancellation that arrives before the NOTAM it cancels works
//! the same way. A tombstone left by a notice with an unknown `issued` time records the replay
//! time its frame was received instead, and refuses any redelivery unless that has a known `issued`
//! time after the receive time; a notice with an unknown `issued` time is not refused by a
//! tombstone that has a known one. A tombstone is kept until the cancelled NOTAM's end time (or cancelled time) if
//! it was held and had one, else for [`FNS_TOMBSTONE_AGE_MS`] of replay time from the
//! cancellation: after that the feed has no reason to redeliver the notice. The table is a fixed
//! size ([`new_fns_table_with`], by default the size of the NOTAM table); when it is full the
//! oldest tombstone is evicted and counted (`tomb_evicted`). Tombstones are hashed, after the
//! NOTAMs, only when there are some or a tombstone counter is not zero. They are not moved by a
//! step of the replay clock when their time is the notice's own; a span of replay time moves with it.
//!
//! A row with no usable identity is not applied. A field that the decoder marked
//! malformed ([`oa_notam::field_error`]) is treated as absent.
//!
//! **What is kept** per NOTAM: the event id, the type, classification, traffic, purpose and scope
//! codes, the issued, start, end and cancelled times, the location, FIR, ICAO location, Q code,
//! the most specific affected feature (kind and designator), airport, runway, navaid and unit,
//! the circle (centre and radius), the altitude limits with their references, and the polygons as
//! a count of polygons and vertices with the bounding box of all vertices (the vertices
//! themselves are not kept: the table has a fixed size and a polygon can have hundreds). The NOTAM
//! text is not kept.
//!
//! **Expiry.** A NOTAM is in force from its start time (a reader asks [`fns_in_force`] at a time)
//! and leaves the table at the first sweep after its end time, or its cancelled time if that is
//! earlier. A permanent end and an estimated end (`EST`) are not end times: a permanent NOTAM
//! leaves only on cancellation or replacement, an estimated one also after [`FNS_OPEN_AGE_NS`] of
//! replay time without an update (`expired_estimated`), and a NOTAM with no usable end likewise
//! (`expired_unknown_end`). [`fns_in_force`] and the sweep read the end from the same function.
//! Sweeps run on the cadence of
//! [`crate::shell::tfms::tfms_due`].
//!
//! The state is hashed by [`fns_hash_into`] in key order.

use oa_notam::{
    code_str, field_error, has_field, polygon_vertices, polygons_of, row_at, Field, Notams,
    ALT_UNLIMITED, FLAG_ESTIMATED, FLAG_PERMANENT, TYPE_CANCEL, TYPE_REPLACE,
};
use oa_sha256::Sha256;

use crate::core::index::hash_bytes;
use crate::core::slots::{new_slots, slot_live, slots_alloc, slots_find, slots_release, Slots};
use crate::shell::hash::stale_hash_into;

/// NOTAMs the table holds: 32,768. The United States has a few thousand NOTAMs in force at any
/// time; this is several times that.
pub const FNS_CAPACITY: usize = 1 << 15;
/// Replay time after which a NOTAM with no end time and no update is dropped: 30 days.
pub const FNS_OPEN_AGE_NS: i64 = 30 * 24 * 3600 * 1_000_000_000;
/// Replay time a tombstone is kept when the NOTAM it records had no end time (or was not held):
/// 7 days. The feed redelivers a notice within minutes to hours of its first delivery; a week
/// is far past any redelivery seen, and a tombstone costs a few dozen bytes.
pub const FNS_TOMBSTONE_AGE_MS: i64 = 7 * 24 * 3600 * 1000;
/// Most polygon vertices of one NOTAM whose longitudes are sorted to find the cover: 32,768, twice
/// what four rings at the decoder's default limit hold. A NOTAM with more has a cover of the whole
/// circle and is counted (`cover_widened`).
pub const FNS_COVER_VERTICES: usize = 1 << 15;
/// Absent time (Unix ms), altitude, latitude and longitude.
pub const FNS_NO_TIME: i64 = i64::MIN;
/// Absent altitude, latitude or longitude in the table's columns.
pub const FNS_NO_NUM: i32 = i32::MIN;

/// Tag and version of the FNS part of the canonical serialisation.
pub const FNS_HASH_TAG: &[u8; 5] = b"OAFN1";
/// Tag of the tombstones in the canonical serialisation.
pub const FNS_TOMB_TAG: &[u8; 5] = b"OAFT1";
/// Tag of the counts of stale cancellations and widened covers, written only when one is not zero.
pub const FNS_STALE_CANCEL_TAG: &[u8; 5] = b"OAFC1";
/// Tag of the open-end evictions and unknown issue times in the canonical serialisation.
pub const FNS_OPEN_TAG: &[u8; 5] = b"OAFO1";

/// Running totals of the table, kept for the whole run.
// A7.2: cold struct, size guard waived
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FnsStats {
    /// Rows applied (stored, or a cancellation that removed a NOTAM).
    pub applied: u64,
    /// NOTAMs added.
    pub created: u64,
    /// Rows that replaced a held NOTAM with the same identity.
    pub reissued: u64,
    /// Held NOTAMs removed by a replacement.
    pub replaced: u64,
    /// Replacements that named no held NOTAM.
    pub replace_unmatched: u64,
    /// Held NOTAMs removed by a cancellation.
    pub cancelled: u64,
    /// Cancellations that named no held NOTAM.
    pub cancel_unmatched: u64,
    /// Rows refused because they were issued before the held NOTAM of the same identity.
    pub out_of_order: u64,
    /// Rows refused because the table was full.
    pub refused_full: u64,
    /// Rows with no usable identity (series or location, number, year).
    pub no_key: u64,
    /// NOTAMs evicted after their (known, not estimated) end time or their cancelled time.
    pub expired: u64,
    /// NOTAMs with an estimated end (`EST`) evicted at [`FNS_OPEN_AGE_NS`] without an update: an
    /// estimated end is not a hard end, so it never evicts by itself.
    pub expired_estimated: u64,
    /// NOTAMs with no known end (and not permanent) evicted at [`FNS_OPEN_AGE_NS`] without an
    /// update.
    pub expired_unknown_end: u64,
    /// Rows with a usable identity and an unknown issue time. Each is also counted by what became
    /// of it; an unknown issue time never takes part in an ordering comparison.
    pub issued_unknown: u64,
    /// Sweeps run.
    pub sweeps: u64,
    /// New or replacing rows refused because a tombstone shows the NOTAM was already cancelled
    /// or replaced by a notice issued no earlier.
    pub tomb_refused: u64,
    /// Cancellations refused whole because the held NOTAM of that identity was issued after
    /// them; each still leaves its tombstone.
    pub cancel_stale: u64,
    /// NOTAMs with more polygon vertices than [`FNS_COVER_VERTICES`] whose longitude cover was
    /// widened to the whole circle.
    pub cover_widened: u64,
    /// Tombstones evicted, oldest first, because the tombstone table was full.
    pub tomb_evicted: u64,
    /// Tombstones dropped at their retention time.
    pub tomb_expired: u64,
}

/// What became of one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FnsApplied {
    /// Stored; the NOTAM was new.
    New,
    /// Stored over a held NOTAM of the same identity.
    Reissued,
    /// Stored, and the NOTAM it names was removed.
    Replaced,
    /// A cancellation: the NOTAM it names was removed.
    Cancelled,
    /// A cancellation that names no held NOTAM; nothing changed.
    CancelUnmatched,
    /// Issued before the held NOTAM of the same identity; refused whole.
    OutOfOrder,
    /// The table is full; refused.
    TableFull,
    /// No usable identity; not applied.
    NoKey,
    /// The row index was outside the rows (cannot happen from the pipeline).
    BadRow,
}

/// A NOTAM's identity: series, number, year.
pub type FnsKey = ([u8; 12], u32, u16);

/// The NOTAM table. Plain data (A1); every column has length `slots.capacity`.
// A7.2: cold struct, size guard waived (one per pipeline)
#[derive(Clone, Debug)]
pub struct FnsTable {
    /// Slot bookkeeping, keyed by [`FnsKey`].
    pub slots: Slots,
    /// Totals.
    pub stats: FnsStats,
    /// Series.
    pub series: Vec<[u8; 12]>,
    /// Number.
    pub number: Vec<u32>,
    /// Year.
    pub year: Vec<u16>,
    /// The event's UUID.
    pub event_id: Vec<[u8; 16]>,
    /// `oa_notam::TYPE_NEW` and its neighbours; 0 if absent.
    pub ntype: Vec<u8>,
    /// Classification, traffic, purpose, scope (`oa_notam::CLASS_*` and so on); 0 if absent.
    pub codes: Vec<[u8; 4]>,
    /// `oa_notam::FLAG_PERMANENT` and `FLAG_ESTIMATED`.
    pub flags: Vec<u32>,
    /// Issued, start, end and cancelled time, Unix ms; [`FNS_NO_TIME`] if absent.
    pub times: Vec<[i64; 4]>,
    /// Replay time of the last applied row, ns.
    pub last_update_ns: Vec<i64>,
    /// Whether the row was last updated before a confirmed step of the replay clock and has not
    /// been updated since: its age is the time since the step, not since it was heard.
    pub stale: Vec<bool>,
    /// Location, affected FIR, ICAO location.
    pub location: Vec<[u8; 4]>,
    /// See `location`.
    pub fir: Vec<[u8; 4]>,
    /// See `location`.
    pub icao: Vec<[u8; 4]>,
    /// The Q code.
    pub selection: Vec<[u8; 5]>,
    /// The most specific affected feature kind (`oa_notam::FEAT_*`), 0 for none, and designator.
    pub feat_kind: Vec<u8>,
    /// See `feat_kind`.
    pub feat_desig: Vec<[u8; 12]>,
    /// Airport, runway, navaid, unit designators.
    pub apt: Vec<[u8; 8]>,
    /// See `apt`.
    pub rwy: Vec<[u8; 12]>,
    /// See `apt`.
    pub navaid: Vec<[u8; 8]>,
    /// See `apt`.
    pub unit: Vec<[u8; 8]>,
    /// Circle centre latitude and longitude (1e-7 degree, [`FNS_NO_NUM`] if no circle) and radius
    /// (m, 0 if none).
    pub circle: Vec<[i32; 3]>,
    /// Altitude floor and ceiling, feet ([`FNS_NO_NUM`] if absent, `ALT_UNLIMITED` for UNL).
    pub alt_ft: Vec<[i32; 2]>,
    /// Their references (`oa_notam::REF_*`), 0 if absent.
    pub alt_ref: Vec<[u8; 2]>,
    /// Polygons and vertices of the NOTAM.
    pub polys: Vec<[u32; 2]>,
    /// Bounding box of all polygon vertices: minimum latitude, west longitude, maximum
    /// latitude, east longitude, 1e-7 degree; [`FNS_NO_NUM`] when there is no polygon. The
    /// longitudes are the smallest interval covering the vertices; west larger than east means
    /// it runs east through 180 degrees.
    pub bbox: Vec<[i32; 4]>,
    /// Tombstone bookkeeping, keyed by [`FnsKey`].
    pub tomb: Slots,
    /// Tombstone key.
    pub tomb_key: Vec<FnsKey>,
    /// Issued time (Unix ms, [`FNS_NO_TIME`] if absent) of the cancelling or replacing notice.
    pub tomb_issued: Vec<i64>,
    /// Receive time (replay time, Unix ms) of the frame that left the tombstone, the latest if it
    /// was refreshed: the bound a redelivery's own issue time must pass when `tomb_issued` is
    /// unknown.
    pub tomb_recv_ms: Vec<i64>,
    /// Time (Unix ms) after which the tombstone is dropped.
    pub tomb_until: Vec<i64>,
    /// Whether `tomb_until` is a span of replay time (the notice had no end of its own), so a step
    /// of the replay clock moves it; false when it is the notice's own end or cancelled time.
    pub tomb_replay: Vec<bool>,
    /// Order of creation, for evicting the oldest.
    pub tomb_seq: Vec<u64>,
    /// The next creation number.
    pub tomb_next_seq: u64,
    /// Scratch for sorting the longitudes of one NOTAM's polygons, [`FNS_COVER_VERTICES`] long.
    pub cover_buf: Vec<i64>,
}

/// An empty table of `capacity` NOTAMs (use [`FNS_CAPACITY`]) and as many tombstones.
pub fn new_fns_table(capacity: usize) -> FnsTable {
    new_fns_table_with(capacity, capacity)
}

/// An empty table of `capacity` NOTAMs and `tombstones` tombstones.
pub fn new_fns_table_with(capacity: usize, tombstones: usize) -> FnsTable {
    let n = capacity;
    FnsTable {
        slots: new_slots(n),
        stats: FnsStats::default(),
        series: vec![[0; 12]; n],
        number: vec![0; n],
        year: vec![0; n],
        event_id: vec![[0; 16]; n],
        ntype: vec![0; n],
        codes: vec![[0; 4]; n],
        flags: vec![0; n],
        times: vec![[FNS_NO_TIME; 4]; n],
        last_update_ns: vec![0; n],
        stale: vec![false; n],
        location: vec![[0; 4]; n],
        fir: vec![[0; 4]; n],
        icao: vec![[0; 4]; n],
        selection: vec![[0; 5]; n],
        feat_kind: vec![0; n],
        feat_desig: vec![[0; 12]; n],
        apt: vec![[0; 8]; n],
        rwy: vec![[0; 12]; n],
        navaid: vec![[0; 8]; n],
        unit: vec![[0; 8]; n],
        circle: vec![[FNS_NO_NUM, FNS_NO_NUM, 0]; n],
        alt_ft: vec![[FNS_NO_NUM; 2]; n],
        alt_ref: vec![[0; 2]; n],
        polys: vec![[0; 2]; n],
        bbox: vec![[FNS_NO_NUM; 4]; n],
        tomb: new_slots(tombstones),
        tomb_key: vec![([0; 12], 0, 0); tombstones],
        tomb_issued: vec![FNS_NO_TIME; tombstones],
        tomb_recv_ms: vec![FNS_NO_TIME; tombstones],
        tomb_until: vec![FNS_NO_TIME; tombstones],
        tomb_replay: vec![false; tombstones],
        tomb_seq: vec![0; tombstones],
        tomb_next_seq: 0,
        cover_buf: vec![0; FNS_COVER_VERTICES],
    }
}

fn key_hash(k: &FnsKey) -> u64 {
    let mut b = [0u8; 18];
    b[..12].copy_from_slice(&k.0);
    b[12..16].copy_from_slice(&k.1.to_le_bytes());
    b[16..18].copy_from_slice(&k.2.to_le_bytes());
    hash_bytes(&b)
}

fn key_of(t: &FnsTable, s: usize) -> Option<FnsKey> {
    Some((*t.series.get(s)?, *t.number.get(s)?, *t.year.get(s)?))
}

/// The slot of NOTAM `k`, if held.
pub fn fns_slot_of(t: &FnsTable, k: &FnsKey) -> Option<usize> {
    slots_find(&t.slots, key_hash(k), |s| key_of(t, s).as_ref() == Some(k))
}

/// The tombstone slot of NOTAM `k`, if any.
fn tomb_of(t: &FnsTable, k: &FnsKey) -> Option<usize> {
    slots_find(&t.tomb, key_hash(k), |s| t.tomb_key.get(s) == Some(k))
}

/// Number of tombstones held.
pub fn fns_tombstones(t: &FnsTable) -> usize {
    t.tomb.live
}

/// The `issued` time (Unix ms) of the latest notice that cancelled or replaced NOTAM `k`, if a
/// tombstone of it is held.
pub fn fns_tombstone_issued(t: &FnsTable, k: &FnsKey) -> Option<i64> {
    tomb_of(t, k).and_then(|s| t.tomb_issued.get(s).copied())
}

/// Records that NOTAM `k` was cancelled or replaced by a notice issued at `issued_ms` (possibly
/// [`FNS_NO_TIME`]) and received at `recv_ms`, to be kept until `until_ms` (a span of replay time
/// if `replay`, see [`tomb_until`]). A tombstone already held for `k` keeps the later of each
/// time; an unknown issue time is the smallest, so a known one always replaces it.
fn tomb_put(
    t: &mut FnsTable,
    k: FnsKey,
    (issued_ms, recv_ms): (i64, i64),
    (until_ms, replay): (i64, bool),
) {
    if let Some(s) = tomb_of(t, &k) {
        if let Some(v) = t.tomb_issued.get_mut(s) {
            *v = (*v).max(issued_ms);
        }
        if let Some(v) = t.tomb_recv_ms.get_mut(s) {
            *v = (*v).max(recv_ms);
        }
        if let Some(v) = t.tomb_until.get_mut(s) {
            if until_ms > *v {
                *v = until_ms;
                set(&mut t.tomb_replay, s, replay);
            }
        }
        return;
    }
    if t.tomb.free.is_empty() {
        // Full: the oldest goes (the lowest creation number; slot order breaks no ties, as
        // numbers are unique).
        let oldest = (0..t.tomb.capacity)
            .filter(|&s| slot_live(&t.tomb, s))
            .min_by_key(|&s| t.tomb_seq.get(s).copied().unwrap_or(u64::MAX));
        if let Some(o) = oldest {
            slots_release(&mut t.tomb, o);
            t.stats.tomb_evicted += 1;
        }
    }
    let Some(s) = slots_alloc(&mut t.tomb, key_hash(&k)) else {
        return;
    };
    set(&mut t.tomb_key, s, k);
    set(&mut t.tomb_issued, s, issued_ms);
    set(&mut t.tomb_recv_ms, s, recv_ms);
    set(&mut t.tomb_until, s, until_ms);
    set(&mut t.tomb_replay, s, replay);
    set(&mut t.tomb_seq, s, t.tomb_next_seq);
    t.tomb_next_seq += 1;
}

/// Whether a tombstone shows that a notice of identity `k` issued at `issued_ms` is a redelivery
/// of one already cancelled or replaced.
/// * A tombstone with a known issue time refuses a notice with a known issue time not later than
///   it. A notice with an unknown issue time is not compared (an unknown never orders).
/// * A tombstone with an unknown issue time has only its receive time: it refuses every notice
///   but one with a known issue time after that receive time.
fn tomb_refuses(t: &FnsTable, k: &FnsKey, issued_ms: i64) -> bool {
    let Some(s) = tomb_of(t, k) else {
        return false;
    };
    let tomb_issued = t.tomb_issued.get(s).copied().unwrap_or(FNS_NO_TIME);
    if tomb_issued != FNS_NO_TIME {
        return issued_ms != FNS_NO_TIME && issued_ms <= tomb_issued;
    }
    let recv = t.tomb_recv_ms.get(s).copied().unwrap_or(FNS_NO_TIME);
    !(issued_ms != FNS_NO_TIME && issued_ms > recv)
}

/// Number of NOTAMs held.
pub fn fns_live(t: &FnsTable) -> usize {
    t.slots.live
}

/// NOTAMs held whose start time is at or before `now_ms` and that have not ended or been
/// cancelled by then (an absent start counts as started). The end is the one [`leaves_at`]
/// uses: a permanent or estimated end is no end, so such a NOTAM is in force until it is
/// cancelled or evicted.
pub fn fns_in_force(t: &FnsTable, now_ms: i64) -> usize {
    (0..t.slots.capacity)
        .filter(|&s| slot_live(&t.slots, s))
        .filter(|&s| {
            let start = t.times.get(s).map_or(FNS_NO_TIME, |x| x[1]);
            let (end, canc) = hard_end(t, s);
            (start == FNS_NO_TIME || start <= now_ms)
                && end.is_none_or(|e| now_ms <= e)
                && canc.is_none_or(|c| now_ms < c)
        })
        .count()
}

fn set<T>(col: &mut [T], slot: usize, v: T) {
    if let Some(c) = col.get_mut(slot) {
        *c = v;
    }
}

fn blank(t: &mut FnsTable, s: usize) {
    set(&mut t.series, s, [0; 12]);
    set(&mut t.number, s, 0);
    set(&mut t.year, s, 0);
    set(&mut t.event_id, s, [0; 16]);
    set(&mut t.ntype, s, 0);
    set(&mut t.codes, s, [0; 4]);
    set(&mut t.flags, s, 0);
    set(&mut t.times, s, [FNS_NO_TIME; 4]);
    set(&mut t.last_update_ns, s, 0);
    set(&mut t.stale, s, false);
    set(&mut t.location, s, [0; 4]);
    set(&mut t.fir, s, [0; 4]);
    set(&mut t.icao, s, [0; 4]);
    set(&mut t.selection, s, [0; 5]);
    set(&mut t.feat_kind, s, 0);
    set(&mut t.feat_desig, s, [0; 12]);
    set(&mut t.apt, s, [0; 8]);
    set(&mut t.rwy, s, [0; 12]);
    set(&mut t.navaid, s, [0; 8]);
    set(&mut t.unit, s, [0; 8]);
    set(&mut t.circle, s, [FNS_NO_NUM, FNS_NO_NUM, 0]);
    set(&mut t.alt_ft, s, [FNS_NO_NUM; 2]);
    set(&mut t.alt_ref, s, [0; 2]);
    set(&mut t.polys, s, [0; 2]);
    set(&mut t.bbox, s, [FNS_NO_NUM; 4]);
}

fn remove(t: &mut FnsTable, s: usize) {
    slots_release(&mut t.slots, s);
    blank(t, s);
}

/// Whether field `f` of row `i` is present and not marked malformed.
fn usable(n: &Notams, i: usize, f: Field) -> bool {
    has_field(n, i, f) && !field_error(n, i, f)
}

/// Applies row `i` of `n` at replay time `now_ns`.
pub fn apply_fns(t: &mut FnsTable, n: &Notams, i: usize, now_ns: i64) -> FnsApplied {
    let Some(r) = row_at(n, i) else {
        return FnsApplied::BadRow;
    };
    let series: [u8; 12] = if usable(n, i, Field::Series) {
        r.series
    } else if usable(n, i, Field::Location) {
        let mut s = [0u8; 12];
        s[0] = b'!';
        for (d, b) in s.iter_mut().skip(1).zip(r.location) {
            *d = b;
        }
        s
    } else {
        [0; 12]
    };
    if series == [0; 12] || !usable(n, i, Field::Number) || !usable(n, i, Field::Year) {
        t.stats.no_key += 1;
        return FnsApplied::NoKey;
    }
    let key: FnsKey = (series, r.number, r.year);
    let issued = issued_of(n, i, &r);
    if issued == FNS_NO_TIME {
        t.stats.issued_unknown += 1;
    }
    // The tombstone's pair: the notice's issue time and when its frame was received.
    let stamp = (issued, now_ns.div_euclid(1_000_000));
    // The referred NOTAM: its own series if given. A local-format row names a NOTAM by number and
    // year alone, and that is one of its own location (FAA NOTAM format: the cancelled or replaced
    // NOTAM is of the same accountability location), so its series is `!` + this row's location.
    let target: Option<FnsKey> = if !usable(n, i, Field::Ref) {
        None
    } else if r.ref_series != [0; 12] {
        Some((r.ref_series, r.ref_number, r.ref_year))
    } else if series.first() == Some(&b'!') {
        Some((series, r.ref_number, r.ref_year))
    } else {
        None
    };
    let ntype = if usable(n, i, Field::Type) {
        r.ntype
    } else {
        0
    };
    if ntype == TYPE_CANCEL {
        let hit = target.as_ref().and_then(|k| fns_slot_of(t, k));
        if let Some(k) = target {
            let until = tomb_until(t, hit, now_ns);
            tomb_put(t, k, stamp, until);
        }
        // A held version issued after the cancellation is not the one it cancels.
        let hit = match hit {
            Some(s) if issued_after(t, s, issued) => {
                t.stats.cancel_stale += 1;
                return FnsApplied::OutOfOrder;
            }
            other => other,
        };
        return match hit {
            Some(s) => {
                remove(t, s);
                t.stats.cancelled += 1;
                t.stats.applied += 1;
                FnsApplied::Cancelled
            }
            None => {
                t.stats.cancel_unmatched += 1;
                FnsApplied::CancelUnmatched
            }
        };
    }
    if tomb_refuses(t, &key, issued) {
        t.stats.tomb_refused += 1;
        return FnsApplied::OutOfOrder;
    }
    let held = fns_slot_of(t, &key);
    if let Some(s) = held {
        let held_issued = t
            .times
            .get(s)
            .map_or(FNS_NO_TIME, |x| x.first().copied().unwrap_or(FNS_NO_TIME));
        // An unknown issue time on either side leaves the order undecided; the row applies.
        if issued != FNS_NO_TIME && held_issued != FNS_NO_TIME && issued < held_issued {
            t.stats.out_of_order += 1;
            return FnsApplied::OutOfOrder;
        }
    }
    let mut out = if held.is_some() {
        FnsApplied::Reissued
    } else {
        FnsApplied::New
    };
    if ntype == TYPE_REPLACE {
        match target.as_ref().and_then(|k| fns_slot_of(t, k)) {
            Some(old) if Some(old) != held => {
                let until = tomb_until(t, Some(old), now_ns);
                if let Some(k) = target {
                    tomb_put(t, k, stamp, until);
                }
                remove(t, old);
                t.stats.replaced += 1;
                out = FnsApplied::Replaced;
            }
            Some(_) => {}
            None => {
                t.stats.replace_unmatched += 1;
                if let Some(k) = target {
                    let until = tomb_until(t, None, now_ns);
                    tomb_put(t, k, stamp, until);
                }
            }
        }
    }
    let s = match held {
        Some(s) => s,
        None => {
            let Some(s) = slots_alloc(&mut t.slots, key_hash(&key)) else {
                t.stats.refused_full += 1;
                return FnsApplied::TableFull;
            };
            blank(t, s);
            set(&mut t.series, s, key.0);
            set(&mut t.number, s, key.1);
            set(&mut t.year, s, key.2);
            t.stats.created += 1;
            s
        }
    };
    if held.is_some() {
        t.stats.reissued += 1;
    }
    store(t, s, n, i, now_ns, ntype);
    t.stats.applied += 1;
    out
}

/// Whether the NOTAM in slot `s` was issued after `at_ms`; false when either time is absent.
fn issued_after(t: &FnsTable, s: usize, at_ms: i64) -> bool {
    let held = t.times.get(s).map_or(FNS_NO_TIME, |x| x[0]);
    held != FNS_NO_TIME && at_ms != FNS_NO_TIME && held > at_ms
}

/// The `issued` time of row `i`, or [`FNS_NO_TIME`] when absent or malformed.
fn issued_of(n: &Notams, i: usize, r: &oa_notam::Row) -> i64 {
    if usable(n, i, Field::Issued) {
        r.issued_ms
    } else {
        FNS_NO_TIME
    }
}

/// When the tombstone of a NOTAM held in `hit` (if it was) may be dropped, Unix ms: its end or
/// cancelled time if it has one (feed time, false), else [`FNS_TOMBSTONE_AGE_MS`] after the
/// replay time `now_ns` (replay time, true: a step of the clock moves it).
fn tomb_until(t: &FnsTable, hit: Option<usize>, now_ns: i64) -> (i64, bool) {
    match hit.and_then(|s| leaves_at(t, s)) {
        Some(at) => (at, false),
        None => (
            now_ns
                .div_euclid(1_000_000)
                .saturating_add(FNS_TOMBSTONE_AGE_MS),
            true,
        ),
    }
}

/// Writes the row's values to slot `s` (the key is already there). Values the row lacks are
/// blanked, so a re-issue replaces the held NOTAM whole.
fn store(t: &mut FnsTable, s: usize, n: &Notams, i: usize, now_ns: i64, ntype: u8) {
    let Some(r) = row_at(n, i) else { return };
    let time = |f: Field, v: i64| if usable(n, i, f) { v } else { FNS_NO_TIME };
    let code = |f: Field, v: u8| if usable(n, i, f) { v } else { 0 };
    set(&mut t.event_id, s, r.event_id);
    set(&mut t.ntype, s, ntype);
    set(
        &mut t.codes,
        s,
        [
            code(Field::Classification, r.class),
            code(Field::Traffic, r.traffic),
            code(Field::Purpose, r.purpose),
            code(Field::Scope, r.scope),
        ],
    );
    set(&mut t.flags, s, r.flags);
    set(
        &mut t.times,
        s,
        [
            time(Field::Issued, r.issued_ms),
            time(Field::Start, r.start_ms),
            time(Field::End, r.end_ms),
            time(Field::Canceled, r.canceled_ms),
        ],
    );
    set(&mut t.last_update_ns, s, now_ns);
    set(&mut t.stale, s, false);
    let name = |f: Field| usable(n, i, f);
    let cp = |name_ok: bool, v: &[u8]| -> Vec<u8> {
        if name_ok {
            v.to_vec()
        } else {
            Vec::new()
        }
    };
    set(
        &mut t.location,
        s,
        pad4(&cp(name(Field::Location), &r.location)),
    );
    set(&mut t.fir, s, pad4(&cp(name(Field::Fir), &r.fir)));
    set(
        &mut t.icao,
        s,
        pad4(&cp(name(Field::IcaoLocation), &r.icao_location)),
    );
    set(
        &mut t.selection,
        s,
        crate::shell::tfms::pad(&cp(name(Field::Selection), &r.selection)),
    );
    set(&mut t.feat_kind, s, r.feat_kind);
    set(&mut t.feat_desig, s, r.feat_desig);
    set(
        &mut t.apt,
        s,
        crate::shell::tfms::pad(&cp(name(Field::Airport), &r.apt)),
    );
    set(
        &mut t.rwy,
        s,
        crate::shell::tfms::pad(&cp(name(Field::Runway), &r.rwy)),
    );
    set(
        &mut t.navaid,
        s,
        crate::shell::tfms::pad(&cp(name(Field::Navaid), &r.navaid)),
    );
    set(
        &mut t.unit,
        s,
        crate::shell::tfms::pad(&cp(name(Field::Unit), &r.unit)),
    );
    let circle = usable(n, i, Field::Centre) && usable(n, i, Field::Radius);
    set(
        &mut t.circle,
        s,
        if circle {
            [
                r.lat_e7,
                r.lon_e7,
                i32::try_from(r.radius_m).unwrap_or(i32::MAX),
            ]
        } else {
            [FNS_NO_NUM, FNS_NO_NUM, 0]
        },
    );
    let alt = |f: Field, v: i32| if usable(n, i, f) { v } else { FNS_NO_NUM };
    set(
        &mut t.alt_ft,
        s,
        [
            alt(Field::Floor, r.floor_ft),
            alt(Field::Ceiling, r.ceil_ft),
        ],
    );
    set(
        &mut t.alt_ref,
        s,
        [
            code(Field::Floor, r.floor_ref),
            code(Field::Ceiling, r.ceil_ref),
        ],
    );
    let (mut polys, mut verts) = (0u32, 0u32);
    let (mut min_lat, mut max_lat) = (i32::MAX, i32::MIN);
    if usable(n, i, Field::Polygons) {
        for p in polygons_of(n, i) {
            polys += 1;
            let (lat, lon) = polygon_vertices(n, p);
            for (&la, _) in lat.iter().zip(lon) {
                min_lat = min_lat.min(la);
                max_lat = max_lat.max(la);
            }
            verts = verts.saturating_add(lat.len().min(lon.len()) as u32);
        }
    }
    let cover = if verts == 0 {
        None
    } else {
        let mut work = CoverWork::default();
        let c = lon_cover(
            polygons_of(n, i).map(|p| polygon_vertices(n, p).1),
            &mut t.cover_buf,
            &mut work,
        );
        if work.widened {
            t.stats.cover_widened += 1;
        }
        c
    };
    set(&mut t.polys, s, [polys, verts]);
    set(
        &mut t.bbox,
        s,
        match cover {
            Some((west, east)) if verts != 0 => [min_lat, west, max_lat, east],
            _ => [FNS_NO_NUM; 4],
        },
    );
}

/// One turn, 1e-7 degree.
const TURN_E7: i64 = 3_600_000_000;

/// Work done by [`lon_cover`], for the tests and the table's totals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CoverWork {
    /// Vertices read, plus probes of the binary search.
    visits: u64,
    /// The cover was too wide to sort in the buffer and was widened to the whole circle.
    widened: bool,
}

/// The smallest longitude interval covering every longitude in `rings`, as (west, east) in
/// 1e-7 degree within [-180, 180] degrees. When it runs through 180 degrees, `west` is larger
/// than `east` (the interval goes east from `west` over the antimeridian to `east`); otherwise
/// `west <= east`. `None` when there is no longitude. A cover over half a turn is found from the
/// sorted longitudes, in `buf` (no allocation); more vertices than `buf` holds give the whole
/// circle and set `work.widened`.
fn lon_cover<'a>(
    rings: impl Iterator<Item = &'a [i32]> + Clone,
    buf: &mut [i64],
    work: &mut CoverWork,
) -> Option<(i32, i32)> {
    let reference = i64::from(*rings.clone().find_map(|r| r.first())?);
    // Longitudes placed within half a turn of the first one.
    let unwrap = |l: i32| {
        reference + (i64::from(l) - reference + TURN_E7 / 2).rem_euclid(TURN_E7) - TURN_E7 / 2
    };
    let all = || rings.clone().flat_map(|r| r.iter().copied());
    let lo = all().map(unwrap).min()?;
    let hi = all().map(unwrap).max()?;
    let (west, east) = if hi - lo <= TURN_E7 / 2 {
        // Every gap between neighbours is within the span, and the empty arc is over half a
        // turn, so this is the smallest cover.
        (lo, hi)
    } else {
        // Wide: the cover is the whole circle less the largest gap between neighbours.
        let mut n = 0usize;
        for v in all() {
            work.visits += 1;
            match buf.get_mut(n) {
                Some(b) => *b = i64::from(v),
                None => {
                    work.widened = true;
                    return Some((-1_800_000_000, 1_800_000_000));
                }
            }
            n += 1;
        }
        let sorted = buf.get_mut(..n)?;
        sorted.sort_unstable();
        let sorted: &[i64] = sorted;
        // The gap above `x` to the next larger longitude, wrapping from the largest to the smallest.
        let first = *sorted.first()?;
        let above = |x: i64, probes: &mut u64| {
            let k = sorted.partition_point(|&y| {
                *probes += 1;
                y <= x
            });
            match sorted.get(k) {
                Some(&y) => y - x,
                None => first + TURN_E7 - x,
            }
        };
        let mut probes = 0u64;
        let mut widest = 0i64;
        for &x in sorted.iter() {
            work.visits += 1;
            widest = widest.max(above(x, &mut probes));
        }
        // The first vertex in ring order with that gap, as the pairwise method took it.
        let mut gap = (-1i64, lo, hi);
        for v in all().map(i64::from) {
            work.visits += 1;
            let d = above(v, &mut probes);
            if d == widest {
                gap = (d, v + d, v);
                break;
            }
        }
        work.visits += probes;
        (gap.1, gap.2)
    };
    let fold = |x: i64| {
        let x = if x > TURN_E7 / 2 {
            x - TURN_E7
        } else if x < -TURN_E7 / 2 {
            x + TURN_E7
        } else {
            x
        };
        i32::try_from(x).ok()
    };
    Some((fold(west)?, fold(east)?))
}

fn pad4(v: &[u8]) -> [u8; 4] {
    crate::shell::tfms::pad(v)
}

/// The hard end and the cancelled time of slot `s`, Unix ms, each if it has one. The end is
/// absent for a permanent NOTAM and for one with an estimated end: neither is a time at which the
/// NOTAM stops, and an estimate that passes is not evidence that it has.
fn hard_end(t: &FnsTable, s: usize) -> (Option<i64>, Option<i64>) {
    let [_, _, end, canc] = t.times.get(s).copied().unwrap_or([FNS_NO_TIME; 4]);
    let flags = t.flags.get(s).copied().unwrap_or(0);
    let open = flags & (FLAG_PERMANENT | FLAG_ESTIMATED) != 0;
    (
        (end != FNS_NO_TIME && !open).then_some(end),
        (canc != FNS_NO_TIME).then_some(canc),
    )
}

/// The time, Unix ms, at which slot `s` leaves the table, if it has one.
fn leaves_at(t: &FnsTable, s: usize) -> Option<i64> {
    match hard_end(t, s) {
        (Some(end), Some(canc)) => Some(end.min(canc)),
        (end, canc) => end.or(canc),
    }
}

/// How a NOTAM with no time at which it leaves is held.
enum Open {
    /// Permanent: never evicted for age.
    Permanent,
    /// An estimated end.
    Estimated,
    /// No known end.
    UnknownEnd,
}

fn open_kind(t: &FnsTable, s: usize) -> Open {
    let flags = t.flags.get(s).copied().unwrap_or(0);
    if flags & FLAG_PERMANENT != 0 {
        Open::Permanent
    } else if flags & FLAG_ESTIMATED != 0 {
        Open::Estimated
    } else {
        Open::UnknownEnd
    }
}

/// Evicts every NOTAM past its end or cancelled time at replay time `now_ns`, and every NOTAM
/// with neither that has not been updated for [`FNS_OPEN_AGE_NS`] (never a permanent one);
/// returns the number evicted.
pub fn fns_sweep(t: &mut FnsTable, now_ns: i64) -> usize {
    let now_ms = now_ns.div_euclid(1_000_000);
    let mut n = 0;
    for i in 0..t.slots.capacity {
        if !slot_live(&t.slots, i) {
            continue;
        }
        let aged =
            now_ns.saturating_sub(t.last_update_ns.get(i).copied().unwrap_or(0)) > FNS_OPEN_AGE_NS;
        match leaves_at(t, i) {
            Some(at) if now_ms > at => t.stats.expired += 1,
            Some(_) => continue,
            None => match open_kind(t, i) {
                Open::Permanent => continue,
                _ if !aged => continue,
                Open::Estimated => t.stats.expired_estimated += 1,
                Open::UnknownEnd => t.stats.expired_unknown_end += 1,
            },
        }
        remove(t, i);
        n += 1;
    }
    for i in 0..t.tomb.capacity {
        if slot_live(&t.tomb, i) && t.tomb_until.get(i).is_some_and(|&u| now_ms > u) {
            slots_release(&mut t.tomb, i);
            t.stats.tomb_expired += 1;
        }
    }
    t.stats.sweeps += 1;
    n
}

/// Moves the last-update time of every NOTAM by `delta_ns`, for a step of the replay clock, and
/// marks each stale until it is updated; returns the number marked. A tombstone held for a span
/// of replay time moves with the clock, so a step never shortens it; one held to the notice's own
/// end or cancelled time (feed time) stays.
pub fn fns_shift_times(t: &mut FnsTable, delta_ns: i64) -> usize {
    let delta_ms = delta_ns.div_euclid(1_000_000);
    for i in 0..t.tomb.capacity {
        if !slot_live(&t.tomb, i) {
            continue;
        }
        // The receive time is replay time, so it moves with the clock.
        if let Some(v) = t.tomb_recv_ms.get_mut(i) {
            *v = v.saturating_add(delta_ms);
        }
        if t.tomb_replay.get(i).copied().unwrap_or(false) {
            if let Some(v) = t.tomb_until.get_mut(i) {
                *v = v.saturating_add(delta_ms);
            }
        }
    }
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
pub fn fns_stale_count(t: &FnsTable) -> usize {
    (0..t.slots.capacity)
        .filter(|&i| slot_live(&t.slots, i) && t.stale.get(i).copied().unwrap_or(false))
        .count()
}

fn put(h: &mut Sha256, b: &[u8]) {
    // The only failure is a message over 2^61 bytes.
    let _ = h.update(b);
}

/// Writes the table's canonical serialisation to the hasher: the tag, the live count, the totals,
/// then every NOTAM in ascending (series, number, year) order with every column, integers
/// little-endian at fixed width. Independent of slot assignment. Sorting allocates; this runs at
/// checkpoints only (C6).
pub fn fns_hash_into(h: &mut Sha256, t: &FnsTable) {
    let mut order: Vec<(FnsKey, usize)> = (0..t.slots.capacity)
        .filter(|&s| slot_live(&t.slots, s))
        .filter_map(|s| key_of(t, s).map(|k| (k, s)))
        .collect();
    order.sort_unstable();
    put(h, FNS_HASH_TAG);
    put(h, &(order.len() as u64).to_le_bytes());
    let st = &t.stats;
    for v in [
        st.applied,
        st.created,
        st.reissued,
        st.replaced,
        st.replace_unmatched,
        st.cancelled,
        st.cancel_unmatched,
        st.out_of_order,
        st.refused_full,
        st.no_key,
        st.expired,
    ] {
        put(h, &v.to_le_bytes());
    }
    for &(k, s) in &order {
        put(h, &k.0);
        put(h, &k.1.to_le_bytes());
        put(h, &k.2.to_le_bytes());
        if let Some(v) = t.event_id.get(s) {
            put(h, v);
        }
        if let Some(v) = t.ntype.get(s) {
            put(h, &[*v]);
        }
        if let Some(v) = t.codes.get(s) {
            put(h, v);
        }
        if let Some(v) = t.flags.get(s) {
            put(h, &v.to_le_bytes());
        }
        if let Some(v) = t.times.get(s) {
            for x in v {
                put(h, &x.to_le_bytes());
            }
        }
        if let Some(v) = t.last_update_ns.get(s) {
            put(h, &v.to_le_bytes());
        }
        for col in [&t.location, &t.fir, &t.icao] {
            if let Some(v) = col.get(s) {
                put(h, v);
            }
        }
        if let Some(v) = t.selection.get(s) {
            put(h, v);
        }
        if let Some(v) = t.feat_kind.get(s) {
            put(h, &[*v]);
        }
        if let Some(v) = t.feat_desig.get(s) {
            put(h, v);
        }
        for col in [&t.apt, &t.navaid, &t.unit] {
            if let Some(v) = col.get(s) {
                put(h, v);
            }
        }
        if let Some(v) = t.rwy.get(s) {
            put(h, v);
        }
        if let Some(v) = t.circle.get(s) {
            for x in v {
                put(h, &x.to_le_bytes());
            }
        }
        if let Some(v) = t.alt_ft.get(s) {
            for x in v {
                put(h, &x.to_le_bytes());
            }
        }
        if let Some(v) = t.alt_ref.get(s) {
            put(h, v);
        }
        if let Some(v) = t.polys.get(s) {
            for x in v {
                put(h, &x.to_le_bytes());
            }
        }
        if let Some(v) = t.bbox.get(s) {
            for x in v {
                put(h, &x.to_le_bytes());
            }
        }
    }
    hash_tombs(h, t);
    let st = &t.stats;
    if st.cancel_stale + st.cover_widened > 0 {
        put(h, FNS_STALE_CANCEL_TAG);
        put(h, &st.cancel_stale.to_le_bytes());
        put(h, &st.cover_widened.to_le_bytes());
    }
    if st.expired_estimated + st.expired_unknown_end + st.issued_unknown > 0 {
        put(h, FNS_OPEN_TAG);
        for v in [
            st.expired_estimated,
            st.expired_unknown_end,
            st.issued_unknown,
        ] {
            put(h, &v.to_le_bytes());
        }
    }
    if fns_stale_count(t) > 0 {
        stale_hash_into(h, &t.stale, order.iter().map(|&(_, s)| s));
    }
}

/// Writes the tombstones and their counters to the hasher, when there are any or a counter is
/// not zero.
fn hash_tombs(h: &mut Sha256, t: &FnsTable) {
    let st = &t.stats;
    if t.tomb.live > 0 || st.tomb_refused + st.tomb_evicted + st.tomb_expired > 0 {
        put(h, FNS_TOMB_TAG);
        for v in [st.tomb_refused, st.tomb_evicted, st.tomb_expired] {
            put(h, &v.to_le_bytes());
        }
        let mut tombs: Vec<(FnsKey, usize)> = (0..t.tomb.capacity)
            .filter(|&s| slot_live(&t.tomb, s))
            .filter_map(|s| t.tomb_key.get(s).map(|&k| (k, s)))
            .collect();
        tombs.sort_unstable();
        put(h, &(tombs.len() as u64).to_le_bytes());
        for &(k, s) in &tombs {
            put(h, &k.0);
            put(h, &k.1.to_le_bytes());
            put(h, &k.2.to_le_bytes());
            put(
                h,
                &t.tomb_issued
                    .get(s)
                    .copied()
                    .unwrap_or(FNS_NO_TIME)
                    .to_le_bytes(),
            );
            put(
                h,
                &t.tomb_until
                    .get(s)
                    .copied()
                    .unwrap_or(FNS_NO_TIME)
                    .to_le_bytes(),
            );
            put(h, &t.tomb_seq.get(s).copied().unwrap_or(0).to_le_bytes());
            // The receive time decides refusals only when the issue time is unknown.
            if t.tomb_issued.get(s).copied().unwrap_or(FNS_NO_TIME) == FNS_NO_TIME {
                put(
                    h,
                    &t.tomb_recv_ms
                        .get(s)
                        .copied()
                        .unwrap_or(FNS_NO_TIME)
                        .to_le_bytes(),
                );
            }
        }
    }
}

/// Writes, for the replay state digest, the basis of every live tombstone's time (a span of replay
/// time, or the notice's own end) in ascending key order. Nothing is written without tombstones.
/// The basis decides whether a step of the replay clock moves the tombstone, so it is state, but
/// not content: [`fns_hash_into`] does not hold it.
pub fn fns_tomb_basis_into(h: &mut Sha256, t: &FnsTable) {
    let mut tombs: Vec<(FnsKey, bool)> = (0..t.tomb.capacity)
        .filter(|&s| slot_live(&t.tomb, s))
        .filter_map(|s| {
            let k = t.tomb_key.get(s).copied()?;
            Some((k, t.tomb_replay.get(s).copied().unwrap_or(false)))
        })
        .collect();
    if tombs.is_empty() {
        return;
    }
    tombs.sort_unstable();
    put(h, b"OATSB");
    put(h, &(tombs.len() as u64).to_le_bytes());
    for (k, replay) in tombs {
        put(h, &k.0);
        put(h, &k.1.to_le_bytes());
        put(h, &k.2.to_le_bytes());
        put(h, &[u8::from(replay)]);
    }
}

/// The ICAO location text of slot `s` (for readers and reports), empty when absent.
pub fn fns_icao_str(t: &FnsTable, s: usize) -> &str {
    t.icao.get(s).map_or("", |c| code_str(c))
}

/// Whether the NOTAM in slot `s` has unlimited ceiling.
pub fn fns_ceiling_unlimited(t: &FnsTable, s: usize) -> bool {
    t.alt_ft.get(s).is_some_and(|a| a[1] == ALT_UNLIMITED)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    const DEG: i32 = 10_000_000;

    // REQ: OA-RPL-052
    #[test]
    fn the_longitude_cover_is_the_smallest_interval_and_wraps_over_the_antimeridian() {
        let buf = vec![0i64; 64];
        let cover = |a: &[i32]| {
            lon_cover(
                core::iter::once(a),
                &mut buf.clone(),
                &mut CoverWork::default(),
            )
        };
        let d = |x: i32| x * DEG;
        assert_eq!(cover(&[d(-90), d(-87)]), Some((d(-90), d(-87))));
        assert_eq!(cover(&[d(179), d(-179)]), Some((d(179), d(-179))));
        assert_eq!(cover(&[d(-179), d(179), d(180)]), Some((d(179), d(-179))));
        // 200 degrees wide, so the interval is found from the gaps: 10 east to 150 west.
        assert_eq!(cover(&[d(10), d(110), d(-150)]), Some((d(10), d(-150))));
        assert_eq!(cover(&[]), None);
    }

    /// The pairwise method the sorted one replaced: for every vertex, the next larger longitude
    /// round the circle, by a scan of every vertex. Returns the cover and the comparisons made.
    fn pairwise_cover(rings: &[&[i32]]) -> (Option<(i32, i32)>, u64) {
        let reference = i64::from(*rings.iter().find_map(|r| r.first()).unwrap());
        let unwrap = |l: i32| {
            reference + (i64::from(l) - reference + TURN_E7 / 2).rem_euclid(TURN_E7) - TURN_E7 / 2
        };
        let all = || rings.iter().flat_map(|r| r.iter().copied());
        let lo = all().map(unwrap).min().unwrap();
        let hi = all().map(unwrap).max().unwrap();
        let mut compared = 0u64;
        let (west, east) = if hi - lo <= TURN_E7 / 2 {
            (lo, hi)
        } else {
            let mut gap = (-1i64, lo, hi);
            for v in all().map(i64::from) {
                let next = all()
                    .map(i64::from)
                    .inspect(|_| compared += 1)
                    .map(|w| (w - v).rem_euclid(TURN_E7))
                    .filter(|&d| d > 0)
                    .min();
                if let Some(d) = next {
                    if d > gap.0 {
                        gap = (d, v + d, v);
                    }
                }
            }
            (gap.1, gap.2)
        };
        let fold = |x: i64| {
            let x = if x > TURN_E7 / 2 {
                x - TURN_E7
            } else if x < -TURN_E7 / 2 {
                x + TURN_E7
            } else {
                x
            };
            i32::try_from(x).ok()
        };
        (Some((fold(west).unwrap(), fold(east).unwrap())), compared)
    }

    // REQ: OA-RPL-274
    #[test]
    fn the_sorted_longitude_cover_equals_the_pairwise_one_on_random_polygons() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut buf = vec![0i64; 64];
        let mut wide = 0;
        for _ in 0..4000 {
            let rings: Vec<Vec<i32>> = (0..1 + next() % 3)
                .map(|_| {
                    (0..1 + next() % 6)
                        .map(|_| {
                            // Few distinct values, so ties between gaps occur, over the whole circle.
                            let k = (next() % 12) as i32;
                            (k * 30 - 180) * DEG + (next() % 3) as i32 * DEG / 7
                        })
                        .collect()
                })
                .collect();
            let refs: Vec<&[i32]> = rings.iter().map(Vec::as_slice).collect();
            let want = pairwise_cover(&refs).0;
            let got = lon_cover(refs.iter().copied(), &mut buf, &mut CoverWork::default());
            let (lo, hi) = refs
                .iter()
                .flat_map(|r| r.iter())
                .fold((i32::MAX, i32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
            if i64::from(hi) - i64::from(lo) > TURN_E7 / 2 {
                wide += 1;
            }
            // Narrow covers are the same code; the wide ones are the point.
            assert_eq!(got, want, "{refs:?}");
        }
        assert!(wide > 500, "{wide} wide cases");
    }

    // REQ: OA-RPL-274
    #[test]
    fn the_longitude_cover_of_four_big_rings_takes_near_linearithmic_work() {
        // Four rings of 4,095 vertices alternating between two far-apart longitudes round the
        // circle, so the cover is wide: the pairwise method compared about 268 million pairs.
        let ring = |off: i32| -> Vec<i32> {
            (0..4095)
                .map(|k| ((k * 7919) % 3_600_000 - 1_800_000) * 1000 + off)
                .collect()
        };
        let rings = [ring(0), ring(1), ring(2), ring(3)];
        let refs: Vec<&[i32]> = rings.iter().map(Vec::as_slice).collect();
        let n = 4 * 4095u64;
        let mut buf = vec![0i64; FNS_COVER_VERTICES];
        let mut work = CoverWork::default();
        let got = lon_cover(refs.iter().copied(), &mut buf, &mut work);
        let (want, compared) = pairwise_cover(&refs);
        assert_eq!(got, want);
        assert_eq!(compared, n * n);
        // Linear passes (3 n) plus two binary searches per vertex (2 n log2 n).
        let bound = 3 * n + 2 * n * (64 - n.leading_zeros() as u64);
        assert!(
            work.visits <= bound,
            "{} visits, bound {bound}",
            work.visits
        );
        assert!(
            work.visits * 100 < compared,
            "{} vs {compared}",
            work.visits
        );
        assert!(!work.widened);
        // More vertices than the buffer holds: the whole circle, counted.
        let mut small = vec![0i64; 100];
        let mut w2 = CoverWork::default();
        let c = lon_cover(refs.iter().copied(), &mut small, &mut w2);
        assert_eq!(c, Some((-1_800_000_000, 1_800_000_000)));
        assert!(w2.widened);
    }
}
