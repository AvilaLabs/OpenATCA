//! Separate radar-only tracks per radar, joined on evidence (a prototype, off everywhere).
//!
//! With [`fusion_set_local_tracks`] on, a radar-only track has an owner radar (the radar whose
//! candidate confirmed it) and at most [`LOCAL_JOINED`] joined radars, and an anonymous plot of
//! radar `r` is offered only to the radar-only tracks that `r` owns or has joined; the others are
//! withheld on the same path as [`split_frees`]. Plots not offered start their own candidate by
//! the ordinary rules. Two tracks with different owners are joined, the older keeping its key and
//! the other ending through the tracker's drop path, only when [`LOCAL_PERSIST`] observations in
//! a row show the same aircraft: no differing stable discrete Mode 3/A codes, no conflicting
//! altitudes, and either each radar's own recent plots, fitted as [`crate::radar_split`] fits
//! them, agree within `join_m` after 3 sigma of their difference, or both tracks hold the same
//! discrete code and their paths are not apart (a statistic under `SPLIT_RAISE_CHI2`). A joined
//! radar whose plots the splits detector later finds apart from the owner's is unjoined again; the
//! owner keeps the key. Code 1200 and other non-discrete codes are never evidence.
//!
//! Bounded: one fixed table of at most [`SPLIT_RECORDS_MAX`] tracks, a pass at most once a second
//! of plot time that sorts the tracks by east position and tests only neighbours inside the
//! window, with at most [`LOCAL_TESTS_MAX`] pair tests a pass. A full table, a full joined set or
//! a pass out of tests is counted in [`LocalStats::refused`].
//!
//! The may-be-two group ([`fusion_set_local_maybe`], on top of the calibrated join): two local
//! tracks of different radars that are neither joined nor latched distinct, and whose latest
//! window is consistent with one aircraft, are shown as one target. Both tracks stay live and keep
//! their plots; the lowest key of a group presents it (its rows carry `O_CODE_CONFLICT`) and the
//! others carry `O_SHOWN_UNDER`. A pair is a candidate only if the younger track was born within
//! the pair gate of the older, and a pair seen clearly apart (latched distinct, or between one and
//! two gates apart while both were confirmed) is latched distinct while both live, which also
//! refuses its join. Bounded: [`MAYBE_EDGES_MAX`] pairs, groups of at most [`MAYBE_GROUP_MAX`].

use super::*;
use crate::code_conflict::TrackCodes as Codes;
use crate::fixed_map::TableKey;
use crate::fusion_params::REG_MIN_REFS;
use crate::pair_cal::{
    chi2_limit, pair_obs, test_stats, PairCal, WinEval, WinFit, WIN_MIN_PLOTS, WIN_PLOTS,
};
use crate::radar_split::{bias_cov, bias_cov_sigma, cross_fit, SPLIT_BIAS, SPLIT_RAISE_CHI2};

const SPLIT_BIAS_RANGE_M: f64 = SPLIT_BIAS.range_m;
const SPLIT_BIAS_AZ_DEG: f64 = SPLIT_BIAS.az_deg;

/// Radars joined to a track besides its owner.
pub const LOCAL_JOINED: usize = 3;
/// Observations in a row that join two tracks.
pub const LOCAL_PERSIST: u8 = 3;
/// Pair tests at most in one pass.
pub const LOCAL_TESTS_MAX: usize = 4096;
/// Plot time between passes.
const LOCAL_PASS_NS: i64 = NS_PER_S;
/// Older tracks a track remembers as near at its birth.
const BIRTH_NEAR_MAX: usize = 4;
/// Pairs in the may-be-two table at most.
pub const MAYBE_EDGES_MAX: usize = 256;
/// Tracks in one may-be-two group at most.
pub const MAYBE_GROUP_MAX: usize = 4;
/// Pairs seen apart that are remembered at most.
const APART_MAX: usize = 4096;
/// Ended apart partners remembered at most, and for how long (ns).
const GHOSTS_MAX: usize = 256;
const GHOST_NS: i64 = 60_000_000_000;
/// The marker of a free radar slot.
const NO_RADAR: u16 = u16::MAX;
/// The altitude quantum the vertical test assumes, feet.
const LOCAL_ALT_QUANT_FT: u16 = 100;
const M_PER_DEG: f64 = 111_320.0;

#[derive(Debug, Clone, Copy)]
struct LocalTrack {
    owner: u16,
    joined: [u16; LOCAL_JOINED],
    /// The younger track this one has been seen to match, how many observations in a row, and the
    /// two records' plot counts at the last one counted.
    pend_key: u32,
    pend_run: u8,
    pend_stamp: u64,
    /// Joined by counting ([`fusion_set_local_count`]): a second target near ends it.
    by_count: bool,
    /// The younger track the count is for, the observations in a row, and the two records'
    /// plot counts at the last one counted.
    cnt_key: u32,
    cnt_run: u16,
    cnt_a: u32,
    cnt_b: u32,
    /// The first pass has seen it, and the older tracks within the pair gate of it then (the
    /// may-be-two group only).
    born: bool,
    near_n: u8,
    near: [u32; BIRTH_NEAR_MAX],
    /// Contested (mode 7): another track, not its own twin, was within the pair gate in the last
    /// [`CONTEST_HOLD_NS`].
    contested: bool,
    last_other_ns: i64,
}

impl LocalTrack {
    fn new(owner: u16) -> Self {
        LocalTrack {
            owner,
            joined: [NO_RADAR; LOCAL_JOINED],
            pend_key: NO_ADDR,
            pend_run: 0,
            pend_stamp: 0,
            by_count: false,
            cnt_key: NO_ADDR,
            cnt_run: 0,
            cnt_a: 0,
            cnt_b: 0,
            born: false,
            near_n: 0,
            near: [NO_ADDR; BIRTH_NEAR_MAX],
            contested: false,
            last_other_ns: i64::MIN,
        }
    }

    fn born_near(&self, older: u32) -> bool {
        self.near
            .iter()
            .take(usize::from(self.near_n))
            .any(|k| *k == older)
    }

    fn has(&self, radar: u16) -> bool {
        self.owner == radar || self.joined.contains(&radar)
    }

    fn radars(&self) -> impl Iterator<Item = u16> + '_ {
        core::iter::once(self.owner).chain(self.joined.iter().copied().filter(|r| *r != NO_RADAR))
    }
}

/// The local-tracks table and counters. A7.2: cold, one per fusion, only when on.
pub(super) struct LocalState {
    join_m: f64,
    /// A registered radar's bias covariance in the join test is the filter's own.
    registered: bool,
    table: FixedMap<u32, LocalTrack>,
    /// East, north (m) and key of the tracks of a pass.
    pts: Vec<(f64, f64, u32)>,
    last_pass_ns: i64,
    joins: u64,
    join_log: Vec<(u32, u32)>,
    unjoins: u64,
    refused: u64,
    /// The calibrated join, when on ([`fusion_set_local_calibrated`]).
    cal: Option<Box<Cal>>,
    /// The counting join, when on ([`fusion_set_local_count`]).
    count: Option<Box<Count>>,
    /// The may-be-two group, when on ([`fusion_set_local_maybe`]).
    maybe: Option<Box<Maybe>>,
    /// Plots are split into local tracks only for a calibrated radar pair, and only while live
    /// tracks are under [`GATE_TABLE_SHARE`] of the table ([`fusion_set_local_gated`]).
    gate: bool,
    /// Plots stay fused unless the track is contested ([`fusion_set_local_contested`]).
    contest: bool,
    table_max: usize,
    tests_max: usize,
    contest_c: ContestStats,
    /// Keys with another aircraft's track in the pair gate, this pass.
    near_keys: Vec<u32>,
    /// The pass now running is a forced one (a track was just confirmed): it makes no "apart"
    /// latch, as the new track's few plots would latch a pair of one aircraft distinct for life.
    forcing: bool,
    /// Live tracks at the last pass, for the table guard.
    live: core::cell::Cell<usize>,
    /// Decisions of the gate: split, fused for want of a calibrated pair, fused for the table.
    gate_n: [core::cell::Cell<u64>; 3],
}

#[derive(Clone, Copy)]
struct PairKey(u32, u32);

impl PartialEq for PairKey {
    fn eq(&self, o: &Self) -> bool {
        self.0 == o.0 && self.1 == o.1
    }
}
impl Eq for PairKey {}

impl TableKey for PairKey {
    fn bits(self) -> u64 {
        (u64::from(self.0) << 32) | u64::from(self.1)
    }
}

#[derive(Clone, Copy)]
struct Edge {
    older: u32,
    younger: u32,
    seen: bool,
}

/// The may-be-two pairs, the pairs seen apart and the marks set in the tracker.
struct Maybe {
    edges_max: usize,
    ghosts_max: usize,
    edges: Vec<Edge>,
    /// Pairs seen apart, with the two tracks' owner radars (older high, younger low).
    apart: FixedMap<PairKey, u32>,
    /// A live track whose apart partner ended: (live key, the ended one's radar, time).
    ghosts: Vec<(u32, u16, i64)>,
    /// (key, role, presenter) now marked in the tracker, sorted by key; role 1 presents, 2 is under.
    marks: Vec<(u32, u8, u32)>,
    next: Vec<(u32, u8, u32)>,
    /// Union-find over the keys of the edges.
    keys: Vec<u32>,
    parent: Vec<u16>,
    size: Vec<u8>,
    c: MaybeStats,
}

/// What the may-be-two group counted. All zero while it is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MaybeStats {
    /// Pairs that became may-be-two.
    pub started: u64,
    /// Pairs that stopped being may-be-two.
    pub ended: u64,
    /// Observations judged on the calibrated offset, and on the design-time bias covariance.
    pub obs_calibrated: u64,
    pub obs_design: u64,
    /// Rule 1: consistent pairs refused because the younger track was not born near the older.
    pub birth_refused: u64,
    /// Rule 1: tracks that had more older neighbours at birth than are remembered.
    pub birth_over: u64,
    /// Rule 2: pairs first seen between one and two gates apart (latched distinct).
    pub apart_latched: u64,
    /// Rule 2: observations of a latched-apart pair refused (a join or a may-be-two pair).
    pub apart_refusals: u64,
    /// Rule 2 by the calibrated join's own latch: may-be-two pairs ended by it.
    pub latch_ended: u64,
    /// Pairs refused for want of room in the pair table, and joins into a full group.
    pub edge_refused: u64,
    pub group_refused: u64,
    /// Pairs apart not remembered for want of room.
    pub apart_refused: u64,
    /// Tracks born within the gate of a track whose apart partner of the same radar had just
    /// ended (the re-key gap of the apart latch; counted, not handled).
    pub rekey_births: u64,
    /// Tracks marked now, as presenters and as shown under.
    pub presenting: u64,
    pub under: u64,
}

/// Whether a radar is known to see the place `(lat_e7, lon_e7, alt_ft)`.
pub type CoverFn = fn(radar: usize, lat_e7: i32, lon_e7: i32, alt_ft: i32) -> bool;

/// The counting join's settings and counters.
struct Count {
    scans: u16,
    gate_m: f64,
    cover: CoverFn,
    c: CountStats,
}

/// What the counting join counted. All zero while it is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CountStats {
    /// Observations counted toward a join.
    pub counted: u64,
    /// Counts reset because a radar's coverage was not known at the place.
    pub reset_cover: u64,
    /// Counts reset because another target of either radar lay in the gate.
    pub reset_second: u64,
    /// Counts reset by a code or altitude conflict.
    pub reset_conflict: u64,
    /// Joins undone because a second target of either radar appeared in the gate.
    pub undone: u64,
}

/// Window records (one per track and radar, addressed or radar-only) at most.
pub const CAL_RECORDS_MAX: usize = 8192;
/// Radar pairs calibrated at most (64 radars).
pub const CAL_PAIRS_MAX: usize = 2016;
/// Pair verdict records (runs of distinct observations, latched pairs) at most.
const CAL_VERDICTS_MAX: usize = 512;
/// The pair-test gate of the calibrated join, metres: the two tracks' positions carry each
/// radar's bias, so the neighbour window is wider than the join distance.
const CAL_GATE_M: f64 = 6000.0;
/// Observations in a row that latch two tracks as distinct.
const CAL_DISTINCT_PERSIST: u8 = 3;

/// One radar's window fit of one track, in the frame of its first plot.
#[derive(Clone, Copy)]
struct WinRec {
    fit: WinFit,
    origin_e7: (i32, i32),
    base_ns: i64,
}

#[derive(Clone, Copy)]
struct Verdict {
    older: u32,
    younger: u32,
    run: u8,
    stamp: u64,
    latched: bool,
}

/// The calibrated join: window records of addressed and radar-only tracks, the pair table.
struct Cal {
    recs_max: usize,
    persist_n: u8,
    spacing_mul: u64,
    ref_div: u32,
    window: usize,
    delta_m: f64,
    recs: FixedMap<(u32, u16), WinRec>,
    pairs: FixedMap<u32, PairCal>,
    verdicts: Vec<Verdict>,
    scratch: Vec<(u32, u16, WinRec)>,
    c: CalStats,
}

/// What the calibrated join counted. All zero while it is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CalStats {
    /// Window records refused for want of room.
    pub rec_refused: u64,
    /// Radar pairs refused for want of room.
    pub pair_refused: u64,
    /// References taken into pair tables.
    pub refs_taken: u64,
    /// Observations refused because a fit's own chi-square was above its limit (a turn).
    pub turn_refused: u64,
    /// Observations refused because the pair had fewer than 12 references.
    pub uncal_refused: u64,
    /// Calibrated observations whose bound could not be under delta even with no offset (far).
    pub unmeetable: u64,
    /// Calibrated observations that were neither the same nor distinct.
    pub unresolved: u64,
    /// Observations that were the same.
    pub same_obs: u64,
    /// Pairs latched distinct.
    pub latched: u64,
    /// Pairs refused a join because they were latched.
    pub latched_refusals: u64,
    /// Radar pairs with a table now.
    pub pairs: u64,
    /// Pair tests skipped because too few plots had come since the last counted observation.
    pub stamp_waits: u64,
    /// Same observations that took the first, the second and the third-or-later place in a run.
    pub run1: u64,
    pub run2: u64,
    pub run3: u64,
    /// Same observations dropped because another younger track held the older's count slot.
    pub slot_busy: u64,
}

/// What local tracks have counted. All zero while it is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LocalStats {
    /// Pairs of tracks joined into one.
    pub joins: u64,
    /// Radars taken off a joined track again.
    pub unjoins: u64,
    /// Joins refused for want of room, tracks left without a record, and passes out of tests.
    pub refused: u64,
    /// The calibrated join's counters.
    pub cal: CalStats,
    /// The counting join's counters.
    pub count: CountStats,
    /// The may-be-two group's counters.
    pub maybe: MaybeStats,
    /// The gate's decisions (see [`fusion_set_local_gated`]).
    pub gate: GateStats,
    /// The contested gate's counters (see [`fusion_set_local_contested`]).
    pub contest: ContestStats,
}

/// What the contested gate counted. All zero while it is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContestStats {
    /// Tracks contested after the last pass, and the most at any pass.
    pub now: u64,
    pub peak: u64,
    /// Tracks that became contested, and that stopped being.
    pub entries: u64,
    pub exits: u64,
    /// Decisions: plots withheld (split), left fused because the track was not contested, and
    /// left fused because live tracks were at or over the table share.
    pub split: u64,
    pub fused_uncontested: u64,
    pub refused_table: u64,
    /// Neighbour checks not made because a pass used up its budget.
    pub checks_refused: u64,
}

/// Test-only switch for bisecting the forced pass: bit 0 skips its births step, bit 1 its pair
/// observations and joins, bit 2 its calibration references. Zero in every build that does not
/// set it.
#[doc(hidden)]
pub static FORCED_SKIP: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// Test-only table sizes, read when a table is made (zero keeps the shipped size): the local
/// track table, the window records, the may-be-two pairs, the ended-partner ghosts, the pair tests of a pass, the observations that join (3), the
/// spacing of observations in windows (2), and the share of addressed tracks that keep window
/// records as references (1 in n; 1). For measuring
/// what the shipped sizes cost at 10,500 targets; nothing in the crate sets it.
#[doc(hidden)]
pub static LOCAL_SIZES: [core::sync::atomic::AtomicUsize; 8] = [
    core::sync::atomic::AtomicUsize::new(0),
    core::sync::atomic::AtomicUsize::new(0),
    core::sync::atomic::AtomicUsize::new(0),
    core::sync::atomic::AtomicUsize::new(0),
    core::sync::atomic::AtomicUsize::new(0),
    core::sync::atomic::AtomicUsize::new(0),
    core::sync::atomic::AtomicUsize::new(0),
    core::sync::atomic::AtomicUsize::new(0),
];

fn sized(i: usize, shipped: usize) -> usize {
    match LOCAL_SIZES
        .get(i)
        .map_or(0, |v| v.load(core::sync::atomic::Ordering::Relaxed))
    {
        0 => shipped,
        n => n,
    }
}

/// The time a track stays contested after the last other aircraft's track within the pair gate.
const CONTEST_HOLD_NS: i64 = 10_000_000_000;
/// Neighbour checks at most in one contest sweep.
const CONTEST_CHECKS_MAX: usize = 4_000_000;

/// What the gate decided, per track and radar and bucket in which the radar's plots met a track
/// of another radar. All zero while the gate is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GateStats {
    /// The radar's plots were withheld from the track (split into its own local track).
    pub split: u64,
    /// Not withheld because the pair of radars was not calibrated.
    pub fused_uncalibrated: u64,
    /// Not withheld because live tracks were at or over the table share.
    pub fused_table: u64,
}

/// The share of the table over which no further local track is made: tenths of the table.
pub const GATE_TABLE_TENTHS: usize = 9;

/// Turns local tracks on or off (see the module's text). On, it also turns the radars-split
/// detector on, flagging only, unless it already is. `join_m` is the largest distance between two
/// radars' fits, after 3 sigma, that still counts as one aircraft. Off by default and nothing in
/// the crate turns it on. Call before any plot is fed.
pub fn fusion_set_local_tracks(f: &mut Fusion, on: bool, join_m: f64) {
    let table_max = sized(0, SPLIT_RECORDS_MAX);
    f.local = (on && join_m.is_finite() && join_m > 0.0).then(|| {
        if f.split.is_none() {
            fusion_set_radar_split(f, true, false);
        }
        Box::new(LocalState {
            join_m,
            registered: false,
            table: FixedMap::new(table_max.saturating_mul(2)),
            pts: Vec::with_capacity(table_max),
            last_pass_ns: i64::MIN,
            joins: 0,
            join_log: Vec::new(),
            unjoins: 0,
            refused: 0,
            cal: None,
            count: None,
            maybe: None,
            gate: false,
            contest: false,
            table_max,
            tests_max: sized(4, LOCAL_TESTS_MAX),
            contest_c: ContestStats::default(),
            near_keys: Vec::new(),
            forcing: false,
            live: core::cell::Cell::new(0),
            gate_n: [const { core::cell::Cell::new(0) }; 3],
        })
    });
}

/// Turns the counting join on, after [`fusion_set_local_tracks`]. Two local tracks of different
/// radars, with no code or altitude conflict, join when for `scans` observations in a row (each
/// with new plots from both) both radars are known by `cover` to see the place, each radar has
/// exactly the one track in the gate (`gate_m`, around the pair's midpoint) and no other track of
/// either radar is there. A second track of either radar in the gate afterwards undoes the join.
/// Position is not evidence. Off unless called; the crate never calls it.
pub fn fusion_set_local_count(f: &mut Fusion, scans: u16, gate_m: f64, cover: CoverFn) {
    if let Some(st) = f.local.as_mut() {
        if scans > 0 && gate_m.is_finite() && gate_m > 0.0 {
            st.count = Some(Box::new(Count {
                scans,
                gate_m,
                cover,
                c: CountStats::default(),
            }));
        }
    }
}

/// Turns the may-be-two group on, after [`fusion_set_local_calibrated`] (see the module's text).
/// Off unless called; the crate never calls it.
pub fn fusion_set_local_maybe(f: &mut Fusion) {
    if let Some(st) = f.local.as_mut() {
        if st.cal.is_some() {
            let (edges_max, ghosts_max) = (sized(2, MAYBE_EDGES_MAX), sized(3, GHOSTS_MAX));
            st.maybe = Some(Box::new(Maybe {
                edges_max,
                ghosts_max,
                edges: Vec::with_capacity(edges_max),
                apart: FixedMap::new(APART_MAX * 2),
                ghosts: Vec::with_capacity(ghosts_max),
                marks: Vec::with_capacity(2 * edges_max),
                next: Vec::with_capacity(2 * edges_max),
                keys: Vec::with_capacity(2 * edges_max),
                parent: Vec::with_capacity(2 * edges_max),
                size: Vec::with_capacity(2 * edges_max),
                c: MaybeStats::default(),
            }));
        }
    }
}

/// The key that presents the may-be-two group `key` is in (`key` itself if it presents), or `None`
/// if it is in none.
pub fn fusion_maybe_presenter(f: &Fusion, key: u32) -> Option<u32> {
    let m = f.local.as_ref()?.maybe.as_ref()?;
    let i = m.marks.binary_search_by_key(&key, |e| e.0).ok()?;
    m.marks.get(i).map(|e| e.2)
}

/// The keys of the group `presenter` presents, itself first, into `out`; returns how many.
pub fn fusion_maybe_members(f: &Fusion, presenter: u32, out: &mut [u32]) -> usize {
    let Some(m) = f.local.as_ref().and_then(|l| l.maybe.as_ref()) else {
        return 0;
    };
    let mut n = 0;
    for e in m.marks.iter().filter(|e| e.2 == presenter) {
        let Some(slot) = out.get_mut(n) else {
            break;
        };
        *slot = e.0;
        n += 1;
    }
    n
}

/// The rows of the suspected-split table of the nets, into `out` (cleared first): for each key of
/// `keys` that is in a may-be-two group, `(key, presenter)`, the presenter's own row included, so
/// a group of two is two rows and its group id is the presented track's key. `keys` is read in
/// the order given. Returns the number of groups (distinct presenters) in the rows. Nothing is
/// given with the may-be-two group off. The caller hands the rows to the nets before their cycle.
pub fn fusion_maybe_pairs(f: &Fusion, keys: &[u32], out: &mut Vec<(u32, u32)>) -> u64 {
    out.clear();
    let mut groups = 0u64;
    for &key in keys {
        if let Some(presenter) = fusion_maybe_presenter(f, key) {
            out.push((key, presenter));
            groups += u64::from(key == presenter);
        }
    }
    groups
}

/// Turns the calibrated join on, after [`fusion_set_local_tracks`]: a pair of local tracks of
/// two radars joins only when their window fits ([`WIN_PLOTS`]-plot windows by default,
/// `window` plots here), against the offset measured for that radar pair on addressed aircraft,
/// stay within `delta_m` after 3 sigma on [`LOCAL_PERSIST`] non-overlapping windows. A pair with
/// fewer than 12 references is not calibrated and nothing joins by position; a shared code is
/// never evidence. Off unless called; the crate never calls it.
pub fn fusion_set_local_calibrated(f: &mut Fusion, window: usize, delta_m: f64) {
    if let Some(st) = f.local.as_mut() {
        if delta_m.is_finite() && delta_m > 0.0 {
            let recs_max = sized(1, CAL_RECORDS_MAX);
            st.cal = Some(Box::new(Cal {
                recs_max,
                persist_n: u8::try_from(sized(5, usize::from(LOCAL_PERSIST)))
                    .unwrap_or(LOCAL_PERSIST),
                spacing_mul: sized(6, 2) as u64,
                ref_div: u32::try_from(sized(7, 1)).unwrap_or(1).max(1),
                window: window.clamp(4, 4 * WIN_PLOTS),
                delta_m,
                recs: FixedMap::new(recs_max + recs_max / 4),
                pairs: FixedMap::new(CAL_PAIRS_MAX * 2),
                verdicts: Vec::with_capacity(CAL_VERDICTS_MAX),
                scratch: Vec::new(),
                c: CalStats::default(),
            }));
        }
    }
}

/// Notes a plot of `radar` that the track `key` (an address or a radar-only key) took, into the
/// calibrated join's window records. Reads the plot only.
pub(super) fn local_note_plot(f: &mut Fusion, key: u32, radar: usize, m: &Measurement) {
    let Some(st) = f.local.as_mut() else {
        return;
    };
    let Some(cal) = st.cal.as_mut() else {
        return;
    };
    let Ok(r) = u16::try_from(radar) else {
        return;
    };
    if key == NO_ADDR || (key >= KEY_RADAR_BASE && !st.table.contains_key(&key)) {
        return;
    }
    if key < KEY_RADAR_BASE && key % cal.ref_div != 0 {
        return;
    }
    let k = (key, r);
    if !cal.recs.contains_key(&k) {
        if cal.recs.len() >= cal.recs_max {
            let tracker = &f.tracker;
            cal.recs.retain(|(kk, _), _| tracker_has_key(tracker, *kk));
        }
        let rec = WinRec {
            fit: WinFit::new(cal.window),
            origin_e7: (m.lat_e7, m.lon_e7),
            base_ns: m.toa_ns,
        };
        if cal.recs.len() >= cal.recs_max || !cal.recs.insert(k, rec) {
            cal.c.rec_refused = cal.c.rec_refused.saturating_add(1);
            return;
        }
    }
    let Some(rec) = cal.recs.get_mut(&k) else {
        return;
    };
    let frame = frame_new(
        f64::from(rec.origin_e7.0) / 1.0e7,
        f64::from(rec.origin_e7.1) / 1.0e7,
    );
    let (x, y) = project(
        &frame,
        f64::from(m.lat_e7) / 1.0e7,
        f64::from(m.lon_e7) / 1.0e7,
    );
    let t = (m.toa_ns - rec.base_ns) as f64 / 1.0e9;
    rec.fit.add(t, x, y, cov_f64(m.pos_cov_m2));
}

/// Both radars' fits of two records at the middle of their common span, the second moved into
/// the first's frame.
fn eval_recs(a: &WinRec, b: &WinRec) -> Option<(WinEval, WinEval, (f64, f64))> {
    let dt = (b.base_ns - a.base_ns) as f64 / 1.0e9;
    let (la, ha) = a.fit.span()?;
    let (lb, hb) = b.fit.span()?;
    let (lo, hi) = (la.max(lb + dt), ha.min(hb + dt));
    if hi.is_nan() || hi <= lo {
        return None;
    }
    let tc = 0.5 * (lo + hi);
    let ea = a.fit.eval(tc)?;
    let mut eb = b.fit.eval(tc - dt)?;
    let frame = frame_new(
        f64::from(a.origin_e7.0) / 1.0e7,
        f64::from(a.origin_e7.1) / 1.0e7,
    );
    let shift = project(
        &frame,
        f64::from(b.origin_e7.0) / 1.0e7,
        f64::from(b.origin_e7.1) / 1.0e7,
    );
    eb.pos = [eb.pos[0] + shift.0, eb.pos[1] + shift.1];
    Some((ea, eb, shift))
}

fn site_xy(f: &Fusion, a: &WinRec, radar: u16) -> Option<[f64; 2]> {
    let s = f.sites.get(usize::from(radar))?;
    let frame = frame_new(
        f64::from(a.origin_e7.0) / 1.0e7,
        f64::from(a.origin_e7.1) / 1.0e7,
    );
    let (x, y) = project(&frame, s.lat_deg, s.lon_deg);
    Some([x, y])
}

fn pair_key(i: u16, j: u16) -> u32 {
    (u32::from(i) << 16) | u32::from(j)
}

/// The observation (D and its design) of one track pair's two records: radar `ra` on the first
/// and `rb` on the second, the lower radar number first.
fn pair_view(
    f: &Fusion,
    (ra, a): (u16, &WinRec),
    (rb, b): (u16, &WinRec),
) -> Option<(u32, crate::pair_cal::PairObs, bool, u32)> {
    let ((ri, x), (rj, y)) = if ra < rb {
        ((ra, a), (rb, b))
    } else {
        ((rb, b), (ra, a))
    };
    let (ei, ej, _) = eval_recs(x, y)?;
    let o = pair_obs(&ei, &ej, site_xy(f, x, ri)?, site_xy(f, x, rj)?)?;
    Some((
        pair_key(ri, rj),
        o,
        ei.straight && ej.straight,
        ei.n.min(ej.n),
    ))
}

/// The pass's calibration step: takes each addressed aircraft with straight window fits from two
/// radars as a reference for that radar pair.
fn cal_pass(f: &Fusion, st: &mut LocalState, now_ns: i64) {
    let Some(cal) = st.cal.as_mut() else {
        return;
    };
    let tracker = &f.tracker;
    cal.recs.retain(|(k, _), _| tracker_has_key(tracker, *k));
    cal.verdicts
        .retain(|v| tracker_has_key(tracker, v.older) && tracker_has_key(tracker, v.younger));
    cal.scratch.clear();
    for ((k, r), rec) in cal.recs.iter() {
        if *k < KEY_RADAR_BASE && rec.fit.len() >= WIN_MIN_PLOTS {
            cal.scratch.push((*k, *r, *rec));
        }
    }
    cal.scratch.sort_unstable_by_key(|(k, r, _)| (*k, *r));
    let n = cal.scratch.len();
    let mut i = 0;
    while i < n {
        let mut j = i;
        while j < n && cal.scratch.get(j).map(|e| e.0) == cal.scratch.get(i).map(|e| e.0) {
            j += 1;
        }
        for a in i..j {
            for b in (a + 1)..j {
                let (Some(&(ka, ra, xa)), Some(&(_, rb, xb))) =
                    (cal.scratch.get(a), cal.scratch.get(b))
                else {
                    continue;
                };
                let Some((pk, o, straight, _)) = pair_view(f, (ra, &xa), (rb, &xb)) else {
                    continue;
                };
                if !straight {
                    continue;
                }
                if !cal.pairs.contains_key(&pk)
                    && (cal.pairs.len() >= CAL_PAIRS_MAX || !cal.pairs.insert(pk, PairCal::new()))
                {
                    cal.c.pair_refused = cal.c.pair_refused.saturating_add(1);
                    continue;
                }
                if let Some(p) = cal.pairs.get_mut(&pk) {
                    if p.update(now_ns, ka, &o) {
                        cal.c.refs_taken = cal.c.refs_taken.saturating_add(1);
                    }
                }
            }
        }
        i = j;
    }
    cal.c.pairs = cal.pairs.len() as u64;
}

/// What the calibrated test says of one pair at one observation.
enum CalSay {
    Same,
    Distinct,
    /// Not decided, and not to be counted as a run.
    Unresolved,
}

fn cal_say(
    f: &Fusion,
    cal: &mut Cal,
    (ka, ea): (u32, &LocalTrack),
    (kb, eb): (u32, &LocalTrack),
    now_ns: i64,
) -> Option<(CalSay, u64)> {
    let ra = *cal.recs.get(&(ka, ea.owner))?;
    let rb = *cal.recs.get(&(kb, eb.owner))?;
    let stamp = ra.fit.total.saturating_add(rb.fit.total);
    let half = u32::try_from(cal.window.div_ceil(2)).unwrap_or(13);
    if ra.fit.len() < half || rb.fit.len() < half {
        return None;
    }
    let (pk, o, straight, _) = pair_view(f, (ea.owner, &ra), (eb.owner, &rb))?;
    if !straight {
        cal.c.turn_refused = cal.c.turn_refused.saturating_add(1);
        return Some((CalSay::Unresolved, stamp));
    }
    let pred = cal.pairs.get(&pk).and_then(|p| p.predict(now_ns, &o));
    let Some((t2, u, three_sig)) = pred.as_ref().and_then(test_stats) else {
        cal.c.uncal_refused = cal.c.uncal_refused.saturating_add(1);
        return Some((CalSay::Unresolved, stamp));
    };
    let lim = chi2_limit(2);
    if t2 > lim {
        return Some((CalSay::Distinct, stamp));
    }
    if three_sig >= cal.delta_m {
        cal.c.unmeetable = cal.c.unmeetable.saturating_add(1);
    }
    if u < cal.delta_m {
        cal.c.same_obs = cal.c.same_obs.saturating_add(1);
        Some((CalSay::Same, stamp))
    } else {
        cal.c.unresolved = cal.c.unresolved.saturating_add(1);
        Some((CalSay::Unresolved, stamp))
    }
}

/// The calibrated observation of a pair; true when it has held on [`LOCAL_PERSIST`]
/// non-overlapping windows in a row.
fn cal_try_pair(f: &Fusion, st: &mut LocalState, older: u32, younger: u32, now_ns: i64) -> bool {
    let (Some(&ea), Some(&eb)) = (st.table.get(&older), st.table.get(&younger)) else {
        return false;
    };
    let Some(cal) = st.cal.as_mut() else {
        return false;
    };
    let wnd = cal.window as u64;
    let vi = cal
        .verdicts
        .iter()
        .position(|v| v.older == older && v.younger == younger);
    if vi.is_some_and(|i| cal.verdicts.get(i).is_some_and(|v| v.latched)) {
        cal.c.latched_refusals = cal.c.latched_refusals.saturating_add(1);
        return false;
    }
    if vetoed(f, older, younger, now_ns) {
        return false;
    }
    let stamp_now = {
        let a = cal.recs.get(&(older, ea.owner)).map_or(0, |r| r.fit.total);
        let b = cal
            .recs
            .get(&(younger, eb.owner))
            .map_or(0, |r| r.fit.total);
        a.saturating_add(b)
    };
    // A new observation is one whose plots are all new since the last counted one.
    let (same_run, same_stamp) = st.table.get(&older).map_or((0, 0), |e| {
        (
            if e.pend_key == younger { e.pend_run } else { 0 },
            e.pend_stamp,
        )
    });
    let dv = vi.and_then(|i| cal.verdicts.get(i).copied());
    let d_stamp = dv.map_or(0, |v| v.stamp);
    let d_run = dv.map_or(0, |v| v.run);
    let fresh_same = same_run == 0
        || stamp_now >= same_stamp.saturating_add(cal.spacing_mul.saturating_mul(wnd));
    let fresh_dist = d_run == 0 || stamp_now >= d_stamp.saturating_add(2 * wnd);
    if !(fresh_same && fresh_dist) {
        cal.c.stamp_waits = cal.c.stamp_waits.saturating_add(1);
        return false;
    }
    let Some((say, stamp)) = cal_say(f, cal, (older, &ea), (younger, &eb), now_ns) else {
        return false;
    };
    if let Some(m) = st.maybe.as_mut() {
        // Only counts which path (calibrated or design-time) the observation took; the pair's
        // may-be-two state is kept by `maybe_member` on every pass.
        let _ = maybe_test(f, cal, (&ea, &eb), (older, younger), now_ns, &mut m.c);
    }
    let set_dist = |cal: &mut Cal, run: u8| {
        let latched = run >= CAL_DISTINCT_PERSIST;
        match vi {
            Some(i) => {
                let Some(v) = cal.verdicts.get_mut(i) else {
                    return;
                };
                v.run = run;
                v.stamp = stamp;
                if latched && !v.latched {
                    cal.c.latched = cal.c.latched.saturating_add(1);
                }
                v.latched |= latched;
            }
            None if run > 0 && cal.verdicts.len() < CAL_VERDICTS_MAX => {
                cal.verdicts.push(Verdict {
                    older,
                    younger,
                    run,
                    stamp,
                    latched,
                });
                if latched {
                    cal.c.latched = cal.c.latched.saturating_add(1);
                }
            }
            None => {}
        }
    };
    let Some(e) = st.table.get_mut(&older) else {
        return false;
    };
    match say {
        CalSay::Distinct => {
            if e.pend_key == younger {
                e.pend_run = 0;
            }
            set_dist(cal, d_run.saturating_add(1));
            false
        }
        CalSay::Unresolved => {
            if e.pend_key == younger {
                e.pend_run = 0;
            }
            set_dist(cal, 0);
            false
        }
        CalSay::Same => {
            set_dist(cal, 0);
            if e.pend_key != younger {
                if e.pend_run > 0
                    && e.pend_key != NO_ADDR
                    && tracker_has_key(&f.tracker, e.pend_key)
                {
                    cal.c.slot_busy = cal.c.slot_busy.saturating_add(1);
                    return false;
                }
                e.pend_key = younger;
                e.pend_run = 0;
            }
            e.pend_stamp = stamp;
            e.pend_run = e.pend_run.saturating_add(1);
            match e.pend_run {
                1 => cal.c.run1 = cal.c.run1.saturating_add(1),
                2 => cal.c.run2 = cal.c.run2.saturating_add(1),
                _ => cal.c.run3 = cal.c.run3.saturating_add(1),
            }
            e.pend_run >= cal.persist_n
        }
    }
}

/// Codes and altitudes that say two tracks are two aircraft (no code is ever evidence of one).
fn vetoed(f: &Fusion, ka: u32, kb: u32, now_ns: i64) -> bool {
    let code = |k: u32| f.codes.get(&k).and_then(Codes::stable_code);
    if code(ka).zip(code(kb)).is_some_and(|(x, y)| x != y) {
        return true;
    }
    if let (Ok((ra, _, _)), Ok((rb, _, _))) = (
        tracker_predict_checked(&f.tracker, ka, now_ns),
        tracker_predict_checked(&f.tracker, kb, now_ns),
    ) {
        if ra.flags & O_HAS_ALT != 0 && rb.flags & O_HAS_ALT != 0 {
            let var = ra.alt_var_ft2 + rb.alt_var_ft2;
            let d2 = d2_vertical_values(
                ra.alt_ft,
                var,
                f64::from(rb.alt_ft),
                LOCAL_ALT_QUANT_FT,
                0,
                GATE_VRATE_SIGMA_FPM,
            );
            if d2 > GATE_V_CHI2 {
                return true;
            }
        }
    }
    false
}

/// Makes the join test use, for a radar whose registration filter has [`REG_MIN_REFS`] references
/// or more, that filter's variances as the radar's residual bias instead of the fixed
/// `SPLIT_BIAS`; an unregistered radar keeps the fixed one. Call after
/// [`fusion_set_local_tracks`]; without registration on it changes nothing.
pub fn fusion_set_local_registered(f: &mut Fusion, on: bool) {
    if let Some(st) = f.local.as_mut() {
        st.registered = on;
    }
}

/// The bias covariance the splits detector records for a plot of `radar` (see
/// [`fusion_set_local_registered`]).
pub(super) fn local_bias_cov(f: &Fusion, radar: usize, range_m: f64, az_deg: f64) -> [f64; 3] {
    if f.local.as_ref().is_some_and(|l| l.registered) {
        if let Some(r) = f.reg.get(radar) {
            let ok = r.used >= REG_MIN_REFS as u64
                && r.var_range_m2 > 0.0
                && r.var_az_deg2 > 0.0
                && r.var_range_m2.is_finite()
                && r.var_az_deg2.is_finite();
            if ok {
                return bias_cov_sigma(
                    range_m,
                    az_deg,
                    r.var_range_m2.sqrt(),
                    r.var_az_deg2.sqrt(),
                );
            }
        }
    }
    bias_cov(range_m, az_deg)
}

/// Bytes the local tables hold, from their slot sizes: the local track table, the window records,
/// the pair verdicts and calibrations, and the may-be-two edges, ghosts and apart table. For
/// reporting what a table size costs; zeros with local tracks off.
pub fn fusion_local_bytes(f: &Fusion) -> [usize; 4] {
    let Some(st) = f.local.as_ref() else {
        return [0; 4];
    };
    let table = st.table.slots.len() * core::mem::size_of_val(&st.table.slots[..1])
        + st.pts.capacity() * core::mem::size_of::<(f64, f64, u32)>();
    let cal = st.cal.as_ref().map_or(0, |c| {
        c.recs.slots.len() * core::mem::size_of_val(&c.recs.slots[..1])
            + c.pairs.slots.len() * core::mem::size_of_val(&c.pairs.slots[..1])
    });
    let maybe = st.maybe.as_ref().map_or(0, |m| {
        m.edges.capacity() * core::mem::size_of::<Edge>()
            + m.ghosts.capacity() * core::mem::size_of::<(u32, u16, i64)>()
            + m.apart.slots.len() * core::mem::size_of_val(&m.apart.slots[..1])
    });
    [table, cal, maybe, 0]
}

/// The joins so far as (older key, younger key), up to 200,000. For tests that check them
/// against the truth.
pub fn fusion_local_join_log(f: &Fusion) -> &[(u32, u32)] {
    f.local.as_ref().map_or(&[], |s| &s.join_log)
}

/// Local tracks' counters.
pub fn fusion_local_stats(f: &Fusion) -> LocalStats {
    f.local
        .as_ref()
        .map_or_else(LocalStats::default, |s| LocalStats {
            joins: s.joins,
            unjoins: s.unjoins,
            refused: s.refused,
            cal: s.cal.as_ref().map_or_else(CalStats::default, |c| c.c),
            count: s.count.as_ref().map_or_else(CountStats::default, |c| c.c),
            contest: ContestStats {
                split: s.gate_n[0].get(),
                fused_uncontested: s.gate_n[1].get(),
                refused_table: s.gate_n[2].get(),
                ..s.contest_c
            },
            gate: GateStats {
                split: s.gate_n[0].get(),
                fused_uncalibrated: s.gate_n[1].get(),
                fused_table: s.gate_n[2].get(),
            },
            maybe: s.maybe.as_ref().map_or_else(MaybeStats::default, |m| {
                let mut c = m.c;
                c.presenting = m.marks.iter().filter(|e| e.1 == 1).count() as u64;
                c.under = m.marks.iter().filter(|e| e.1 == 2).count() as u64;
                c
            }),
        })
}

/// Whether anonymous plots of `radar` are withheld from the track `key`.
pub(super) fn local_withholds(f: &Fusion, key: u32, radar: usize) -> bool {
    let Some(st) = f.local.as_ref() else {
        return false;
    };
    if key < KEY_RADAR_BASE || key == NO_ADDR {
        return false;
    }
    let Ok(r) = u16::try_from(radar) else {
        return false;
    };
    let Some(e) = st.table.get(&key) else {
        return false;
    };
    if e.has(r) {
        return false;
    }
    let bump = |i: usize| {
        if let Some(c) = st.gate_n.get(i) {
            c.set(c.get().saturating_add(1));
        }
    };
    if st.contest {
        if !e.contested {
            bump(1);
            return false;
        }
        let limit = f.cfg.tracker.max_tracks;
        if st.live.get().saturating_mul(10) >= limit.saturating_mul(GATE_TABLE_TENTHS) {
            bump(2);
            return false;
        }
        bump(0);
        return true;
    }
    if !st.gate {
        return true;
    }
    // Split only a calibrated pair; until then, and when calibration is lost, fuse as without
    // local tracks.
    let (lo, hi) = if e.owner < r {
        (e.owner, r)
    } else {
        (r, e.owner)
    };
    let calibrated = st
        .cal
        .as_ref()
        .and_then(|c| c.pairs.get(&pair_key(lo, hi)))
        .is_some_and(|p| p.calibrated(st.last_pass_ns));
    if !calibrated {
        bump(1);
        return false;
    }
    // A further local track only while the table has room; a first track is never held by this,
    // as no track of the target exists to withhold from.
    let limit = f.cfg.tracker.max_tracks;
    if st.live.get().saturating_mul(10) >= limit.saturating_mul(GATE_TABLE_TENTHS) {
        bump(2);
        return false;
    }
    bump(0);
    true
}

/// Turns the gate on, after [`fusion_set_local_calibrated`]: a radar's plots are withheld from a
/// local track of another radar (so they start a local track of their own) only while that radar
/// pair is calibrated and live tracks are under nine tenths of the table; otherwise they are
/// fused into the track as without local tracks. Off unless called; the crate never calls it.
pub fn fusion_set_local_gated(f: &mut Fusion, on: bool) {
    if let Some(st) = f.local.as_mut() {
        st.gate = on && st.cal.is_some();
    }
}

/// Turns the contested gate on, after [`fusion_set_local_tracks`] (and, for the join and the
/// may-be-two group, [`fusion_set_local_calibrated`] and [`fusion_set_local_maybe`]): a radar-only
/// track's plots stay fused as without local tracks unless the track is contested, that is, a
/// other track, its own twin included, is within the pair gate, or was in the last 10 s. While contested each radar keeps a local track of its own, as
/// with local tracks on, while live tracks are under nine tenths of the table. The twins are joined
/// by the calibrated join, the oldest key keeping the track; a contest ends only when no track is
/// within the gate. Off unless called.
pub fn fusion_set_local_contested(f: &mut Fusion, on: bool) {
    if let Some(st) = f.local.as_mut() {
        st.contest = on;
    }
}

/// The radar pairs (lower number first) that are calibrated now, into `out` (cleared first), by
/// the time of the last pass. Read only.
pub fn fusion_local_calibrated_pairs(f: &Fusion, out: &mut Vec<(u16, u16)>) {
    out.clear();
    let Some(st) = f.local.as_ref() else {
        return;
    };
    let Some(cal) = st.cal.as_ref() else {
        return;
    };
    for (k, p) in cal.pairs.iter() {
        if p.calibrated(st.last_pass_ns) {
            out.push(((*k >> 16) as u16, (*k & 0xffff) as u16));
        }
    }
}

/// Notes the owner of the radar-only track `key` just confirmed from a candidate of `radar`.
pub(super) fn local_note_owner(f: &mut Fusion, key: u32, radar: usize) {
    let Some(st) = f.local.as_mut() else {
        return;
    };
    let Ok(r) = u16::try_from(radar) else {
        return;
    };
    if st.table.len() >= st.table_max {
        let tracker = &f.tracker;
        st.table.retain(|k, _| tracker_has_key(tracker, *k));
    }
    if st.table.len() >= st.table_max || !st.table.insert(key, LocalTrack::new(r)) {
        st.refused = st.refused.saturating_add(1);
    }
}

/// The pass, at most once in [`LOCAL_PASS_NS`] of plot time.
pub(super) fn local_pass(f: &mut Fusion, now_ns: i64) {
    let Some(mut st) = f.local.take() else {
        return;
    };
    if now_ns.saturating_sub(st.last_pass_ns) >= LOCAL_PASS_NS {
        st.last_pass_ns = now_ns;
        run_pass(f, &mut st, now_ns);
    }
    f.local = Some(st);
}

/// Whether the may-be-two group is on.
pub(super) fn local_has_maybe(st: &LocalState) -> bool {
    st.maybe.is_some()
}

/// A pass now whatever the time since the last, which then counts as the last: the next one is a
/// [`LOCAL_PASS_NS`] after it.
pub(super) fn local_pass_forced(f: &mut Fusion, now_ns: i64) {
    let Some(mut st) = f.local.take() else {
        return;
    };
    st.last_pass_ns = now_ns;
    st.forcing = true;
    run_pass(f, &mut st, now_ns);
    st.forcing = false;
    f.local = Some(st);
}

fn run_pass(f: &mut Fusion, st: &mut LocalState, now_ns: i64) {
    let tracker = &f.tracker;
    let (tentative, confirmed) = crate::tracker_counts(tracker);
    st.live.set(tentative + confirmed);
    st.table.retain(|k, _| tracker_has_key(tracker, *k));
    let skip = if st.forcing {
        FORCED_SKIP.load(core::sync::atomic::Ordering::Relaxed)
    } else {
        0
    };
    if skip & 4 == 0 {
        cal_pass(f, st, now_ns);
    }
    st.pts.clear();
    let mut cos_lat = 0.0;
    let mut lon0 = 0.0;
    // Unjoin: a joined radar the splits detector finds apart from the track's other radars.
    let keys: Vec<u32> = st.table.iter().map(|(k, _)| *k).collect();
    for k in &keys {
        let Some(split) = f.split.as_ref().and_then(|s| s.table.get(k)) else {
            continue;
        };
        let Some(e) = st.table.get_mut(k) else {
            continue;
        };
        for slot in &mut e.joined {
            if *slot != NO_RADAR && split.frees(*slot) {
                *slot = NO_RADAR;
                st.unjoins = st.unjoins.saturating_add(1);
            }
        }
    }
    for k in &keys {
        let Ok((row, _, _)) = tracker_predict_checked(&f.tracker, *k, now_ns) else {
            continue;
        };
        let (lat, lon) = (f64::from(row.lat_e7) / 1.0e7, f64::from(row.lon_e7) / 1.0e7);
        if st.pts.is_empty() {
            lon0 = lon;
            cos_lat = oa_math::cos(lat.to_radians());
        }
        if st.pts.len() < st.table_max {
            st.pts
                .push(((lon - lon0) * M_PER_DEG * cos_lat, lat * M_PER_DEG, *k));
        }
    }
    st.pts.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    if st.contest {
        contest_sweep(st, now_ns);
    }
    if st.maybe.is_some() && skip & 1 == 0 {
        note_births(st, now_ns);
    }
    count_undo(st);
    let window = if st.cal.is_some() {
        CAL_GATE_M
    } else {
        2.0 * st.join_m
    };
    // The may-be-two group looks one more gate out, for pairs that were seen apart.
    let scan = if st.maybe.is_some() {
        2.0 * window
    } else {
        window
    };
    let mut tests = 0usize;
    let mut joins: Vec<(u32, u32)> = Vec::new();
    'scan: for i in 0..(if skip & 2 == 0 { st.pts.len() } else { 0 }) {
        let Some(&(xa, ya, ka)) = st.pts.get(i) else {
            continue;
        };
        for j in (i + 1)..st.pts.len() {
            let Some(&(xb, yb, kb)) = st.pts.get(j) else {
                break;
            };
            if xb - xa > scan {
                break;
            }
            if (yb - ya).abs() > scan {
                continue;
            }
            if xb - xa > window || (yb - ya).abs() > window {
                if !st.forcing {
                    note_apart(st, (ka, kb));
                }
                continue;
            }
            if tests >= st.tests_max {
                st.refused = st.refused.saturating_add(1);
                break 'scan;
            }
            tests += 1;
            let (older, younger) = if ka < kb { (ka, kb) } else { (kb, ka) };
            if try_pair(f, st, older, younger, now_ns) {
                joins.push((older, younger));
            }
        }
    }
    for (older, younger) in joins {
        join(f, st, older, younger);
    }
    if st.maybe.is_some() {
        maybe_finish(f, st, now_ns);
    }
}

/// The contested sweep of a pass over the tracks sorted by east position: marks the tracks with
/// another aircraft's track in the pair gate, sets each track's contested flag (kept
/// [`CONTEST_HOLD_NS`] after the last such neighbour) and counts entries and exits.  A twin (another owner's track within the join distance) is a
/// neighbour like any other, so twins stay split until the calibrated join joins them.
fn contest_sweep(st: &mut LocalState, now_ns: i64) {
    st.near_keys.clear();
    let gate = CAL_GATE_M;
    let mut checks = 0usize;
    'sweep: for i in 0..st.pts.len() {
        let Some(&(xa, ya, ka)) = st.pts.get(i) else {
            continue;
        };
        for j in (i + 1)..st.pts.len() {
            let Some(&(xb, yb, kb)) = st.pts.get(j) else {
                break;
            };
            if xb - xa > gate {
                break;
            }
            checks += 1;
            if checks > CONTEST_CHECKS_MAX {
                st.contest_c.checks_refused = st.contest_c.checks_refused.saturating_add(1);
                break 'sweep;
            }
            if (yb - ya).abs() > gate {
                continue;
            }
            let d = oa_ieee::sqrt((xb - xa) * (xb - xa) + (yb - ya) * (yb - ya));
            if d > gate {
                continue;
            }
            st.near_keys.push(ka);
            st.near_keys.push(kb);
        }
    }
    st.near_keys.sort_unstable();
    st.near_keys.dedup();
    let keys: Vec<u32> = st.pts.iter().map(|p| p.2).collect();
    let mut now_n = 0u64;
    for k in keys {
        let near = st.near_keys.binary_search(&k).is_ok();
        let Some(e) = st.table.get_mut(&k) else {
            continue;
        };
        if near {
            e.last_other_ns = now_ns;
        }
        let contested = now_ns.saturating_sub(e.last_other_ns) <= CONTEST_HOLD_NS;
        if contested && !e.contested {
            st.contest_c.entries = st.contest_c.entries.saturating_add(1);
        }
        if !contested && e.contested {
            st.contest_c.exits = st.contest_c.exits.saturating_add(1);
        }
        e.contested = contested;
        now_n += u64::from(contested);
    }
    st.contest_c.now = now_n;
    if now_n > st.contest_c.peak {
        st.contest_c.peak = now_n;
    }
}

/// Remembers, for each track the pass sees for the first time, the older tracks within the pair
/// gate of it.
fn note_births(st: &mut LocalState, now_ns: i64) {
    let gate = CAL_GATE_M;
    for i in 0..st.pts.len() {
        let Some(&(xa, ya, ka)) = st.pts.get(i) else {
            continue;
        };
        if st.table.get(&ka).is_none_or(|e| e.born) {
            continue;
        }
        let mut near = [NO_ADDR; BIRTH_NEAR_MAX];
        let (mut n, mut over) = (0usize, false);
        for (xb, yb, kb) in st.pts.iter().copied() {
            if kb >= ka || (xb - xa).abs() > gate || (yb - ya).abs() > gate {
                continue;
            }
            match near.get_mut(n) {
                Some(slot) => {
                    *slot = kb;
                    n += 1;
                }
                None => over = true,
            }
        }
        if let Some(e) = st.table.get_mut(&ka) {
            e.born = true;
            e.near = near;
            e.near_n = n as u8;
        }
        let radar = st.table.get(&ka).map_or(NO_RADAR, |e| e.owner);
        if let Some(m) = st.maybe.as_mut() {
            if over {
                m.c.birth_over = m.c.birth_over.saturating_add(1);
            }
            for &kb in near.iter().take(n) {
                let hit = m.ghosts.iter().position(|g| {
                    g.0 == kb && g.1 == radar && now_ns.saturating_sub(g.2) <= GHOST_NS
                });
                if let Some(gi) = hit {
                    m.ghosts.swap_remove(gi);
                    m.c.rekey_births = m.c.rekey_births.saturating_add(1);
                }
            }
        }
    }
}

/// Notes a pair of tracks between one and two gates apart as clearly apart, if of different radars.
fn note_apart(st: &mut LocalState, (ka, kb): (u32, u32)) {
    let (older, younger) = if ka < kb { (ka, kb) } else { (kb, ka) };
    let (Some(ea), Some(eb)) = (st.table.get(&older), st.table.get(&younger)) else {
        return;
    };
    if ea.radars().any(|r| eb.has(r)) {
        return;
    }
    let Some(m) = st.maybe.as_mut() else {
        return;
    };
    let k = PairKey(older, younger);
    if m.apart.contains_key(&k) {
        return;
    }
    let radars = (u32::from(ea.owner) << 16) | u32::from(eb.owner);
    if m.apart.len() >= APART_MAX || !m.apart.insert(k, radars) {
        m.c.apart_refused = m.c.apart_refused.saturating_add(1);
    } else {
        m.c.apart_latched = m.c.apart_latched.saturating_add(1);
    }
}

/// The may-be-two state of a cross-radar pair inside the pair gate, on every pass: a pair of
/// local tracks born near each other, not vetoed and not latched distinct is shown as one target,
/// whatever the latest window says. It ends only when the pair is latched distinct (the join's
/// latch, the apart latch or a veto), is joined, or a track ends.
fn maybe_member(f: &Fusion, st: &mut LocalState, older: u32, younger: u32, now_ns: i64) {
    let latched = st.cal.as_ref().is_some_and(|c| {
        c.verdicts
            .iter()
            .any(|v| v.older == older && v.younger == younger && v.latched)
    });
    let veto = !latched && vetoed(f, older, younger, now_ns);
    let allowed = st.table.get(&younger).is_some_and(|y| y.born_near(older));
    let Some(m) = st.maybe.as_mut() else {
        return;
    };
    if latched || veto {
        if maybe_drop(m, older, younger) && latched {
            m.c.latch_ended = m.c.latch_ended.saturating_add(1);
        }
        return;
    }
    maybe_decide(m, (older, younger), true, allowed);
}

/// Removes the may-be-two pair; whether there was one.
fn maybe_drop(m: &mut Maybe, older: u32, younger: u32) -> bool {
    let before = m.edges.len();
    m.edges
        .retain(|e| !(e.older == older && e.younger == younger));
    let gone = m.edges.len() < before;
    if gone {
        m.c.ended = m.c.ended.saturating_add(1);
    }
    gone
}

/// Puts the pair in or out of the may-be-two table on the latest observation.
fn maybe_decide(m: &mut Maybe, (older, younger): (u32, u32), consistent: bool, allowed: bool) {
    if !consistent {
        maybe_drop(m, older, younger);
        return;
    }
    if !allowed {
        m.c.birth_refused = m.c.birth_refused.saturating_add(1);
        maybe_drop(m, older, younger);
        return;
    }
    if let Some(e) = m
        .edges
        .iter_mut()
        .find(|e| e.older == older && e.younger == younger)
    {
        e.seen = true;
    } else if m.edges.len() < m.edges_max {
        m.edges.push(Edge {
            older,
            younger,
            seen: true,
        });
        m.c.started = m.c.started.saturating_add(1);
    } else {
        m.c.edge_refused = m.c.edge_refused.saturating_add(1);
    }
}

/// Whether the latest window of two records is consistent with one aircraft: the calibrated
/// offset's chi-square under its limit, or with no calibration the chi-square of the plain
/// difference against both fits' covariance and both radars' design-time bias covariance.
fn maybe_test(
    f: &Fusion,
    cal: &Cal,
    (ea, eb): (&LocalTrack, &LocalTrack),
    (older, younger): (u32, u32),
    now_ns: i64,
    c: &mut MaybeStats,
) -> bool {
    let (Some(ra), Some(rb)) = (
        cal.recs.get(&(older, ea.owner)),
        cal.recs.get(&(younger, eb.owner)),
    ) else {
        return false;
    };
    let ((ri, x), (rj, y)) = if ea.owner < eb.owner {
        ((ea.owner, ra), (eb.owner, rb))
    } else {
        ((eb.owner, rb), (ea.owner, ra))
    };
    let Some((ei, ej, _)) = eval_recs(x, y) else {
        return false;
    };
    if !(ei.straight && ej.straight) {
        return false;
    }
    let (Some(si), Some(sj)) = (site_xy(f, x, ri), site_xy(f, x, rj)) else {
        return false;
    };
    let Some(o) = pair_obs(&ei, &ej, si, sj) else {
        return false;
    };
    let pk = pair_key(ri, rj);
    let lim = chi2_limit(2);
    if let Some((t2, _, _)) = cal
        .pairs
        .get(&pk)
        .and_then(|p| p.predict(now_ns, &o))
        .as_ref()
        .and_then(test_stats)
    {
        c.obs_calibrated = c.obs_calibrated.saturating_add(1);
        return t2 <= lim;
    }
    c.obs_design = c.obs_design.saturating_add(1);
    let bias = |e: &WinEval, r: [f64; 2]| {
        let (dx, dy) = (e.pos[0] - r[0], e.pos[1] - r[1]);
        let range = oa_ieee::sqrt(dx * dx + dy * dy);
        if range < 1.0 {
            return [0.0; 3];
        }
        let (s, c) = (dx / range, dy / range);
        let along = SPLIT_BIAS_RANGE_M * SPLIT_BIAS_RANGE_M;
        let across = range * SPLIT_BIAS_AZ_DEG.to_radians();
        let across = across * across;
        [
            along * s * s + across * c * c,
            (along - across) * s * c,
            along * c * c + across * s * s,
        ]
    };
    let (bi, bj) = (bias(&ei, si), bias(&ej, sj));
    let a = ei.cov[0] + ej.cov[0] + bi[0] + bj[0];
    let b = ei.cov[1] + ej.cov[1] + bi[1] + bj[1];
    let d = ei.cov[2] + ej.cov[2] + bi[2] + bj[2];
    let det = a * d - b * b;
    if !(det > 0.0 && a > 0.0) {
        return false;
    }
    let (e0, e1) = (o.d[0], o.d[1]);
    (e0 * e0 * d - 2.0 * e0 * e1 * b + e1 * e1 * a) / det <= lim
}

/// Ends pairs the pass did not see or whose tracks are gone, forgets apart pairs of dead tracks,
/// and sets the tracker's marks from the groups the pairs make.
fn maybe_finish(f: &mut Fusion, st: &mut LocalState, now_ns: i64) {
    let Some(m) = st.maybe.as_mut() else {
        return;
    };
    let tracker = &f.tracker;
    let before = m.edges.len();
    // A coasting track neither presents a group nor sits in one: it is shown as itself, as the
    // join shows it, so a fresh track is never hidden under a target that is no longer fed.
    m.edges.retain(|e| {
        e.seen
            && tracker_has_key(tracker, e.older)
            && tracker_has_key(tracker, e.younger)
            && !tracker_coasting(tracker, e.older, now_ns)
            && !tracker_coasting(tracker, e.younger, now_ns)
    });
    m.c.ended = m.c.ended.saturating_add((before - m.edges.len()) as u64);
    for e in &mut m.edges {
        e.seen = false;
    }
    m.ghosts.retain(|g| now_ns.saturating_sub(g.2) <= GHOST_NS);
    for (k, v) in m.apart.iter() {
        let (a, b) = (tracker_has_key(tracker, k.0), tracker_has_key(tracker, k.1));
        if a != b && m.ghosts.len() < m.ghosts_max {
            // The radar of the ended track: the older's is the high half.
            let (live, dead_radar) = if a {
                (k.0, (*v & 0xffff) as u16)
            } else {
                (k.1, (*v >> 16) as u16)
            };
            m.ghosts.push((live, dead_radar, now_ns));
        }
    }
    m.apart
        .retain(|k, _| tracker_has_key(tracker, k.0) && tracker_has_key(tracker, k.1));
    // Groups: union-find over the keys of the edges, a group of at most MAYBE_GROUP_MAX.
    m.keys.clear();
    for e in &m.edges {
        for k in [e.older, e.younger] {
            if !m.keys.contains(&k) {
                m.keys.push(k);
            }
        }
    }
    m.keys.sort_unstable();
    m.parent.clear();
    m.size.clear();
    for i in 0..m.keys.len() {
        m.parent.push(i as u16);
        m.size.push(1);
    }
    let root = |parent: &[u16], mut i: usize| {
        while let Some(&p) = parent.get(i) {
            if usize::from(p) == i {
                break;
            }
            i = usize::from(p);
        }
        i
    };
    m.edges.sort_unstable_by_key(|e| (e.older, e.younger));
    for e in &m.edges {
        let (Ok(a), Ok(b)) = (
            m.keys.binary_search(&e.older),
            m.keys.binary_search(&e.younger),
        ) else {
            continue;
        };
        let (ra, rb) = (root(&m.parent, a), root(&m.parent, b));
        if ra == rb {
            continue;
        }
        let total = m.size.get(ra).copied().unwrap_or(0) + m.size.get(rb).copied().unwrap_or(0);
        if usize::from(total) > MAYBE_GROUP_MAX {
            m.c.group_refused = m.c.group_refused.saturating_add(1);
            continue;
        }
        // The lower root keeps the group, so the lowest key presents it.
        let (keep, gone) = if ra < rb { (ra, rb) } else { (rb, ra) };
        if let Some(p) = m.parent.get_mut(gone) {
            *p = keep as u16;
        }
        if let Some(sz) = m.size.get_mut(keep) {
            *sz = total;
        }
    }
    m.next.clear();
    for i in 0..m.keys.len() {
        let r = root(&m.parent, i);
        if m.size.get(r).copied().unwrap_or(1) < 2 {
            continue;
        }
        if let (Some(&k), Some(&p)) = (m.keys.get(i), m.keys.get(r)) {
            m.next.push((k, if r == i { 1 } else { 2 }, p));
        }
    }
    // Sorted by key already (keys are sorted). Apply the differences.
    for &(k, role, pres) in &m.next {
        if !m.marks.contains(&(k, role, pres)) {
            tracker_set_maybe_two(&mut f.tracker, k, Some(role == 1));
        }
    }
    for &(k, _, _) in &m.marks {
        if m.next.binary_search_by_key(&k, |e| e.0).is_err() {
            tracker_set_maybe_two(&mut f.tracker, k, None);
        }
    }
    core::mem::swap(&mut m.marks, &mut m.next);
}

/// The observation of the pair; true when it has now held [`LOCAL_PERSIST`] times in a row.
fn try_pair(f: &Fusion, st: &mut LocalState, older: u32, younger: u32, now_ns: i64) -> bool {
    let (Some(&ea), Some(&eb)) = (st.table.get(&older), st.table.get(&younger)) else {
        return false;
    };
    // Two tracks of one radar are two aircraft.
    if ea.radars().any(|r| eb.has(r)) {
        return false;
    }
    if st.cal.is_some() && st.count.is_none() {
        if let Some(m) = st.maybe.as_mut() {
            if let Some(e) = m
                .edges
                .iter_mut()
                .find(|e| e.older == older && e.younger == younger)
            {
                e.seen = true;
            }
            if m.apart.contains_key(&PairKey(older, younger)) {
                m.c.apart_refusals = m.c.apart_refusals.saturating_add(1);
                maybe_drop(m, older, younger);
                return false;
            }
        }
        maybe_member(f, st, older, younger, now_ns);
        return cal_try_pair(f, st, older, younger, now_ns);
    }
    let Some((sa, sb)) = f.split.as_ref().and_then(|s| {
        s.table
            .get(&older)
            .zip(s.table.get(&younger))
            .map(|(a, b)| (*a, *b))
    }) else {
        return false;
    };
    if st.count.is_some() {
        return count_try_pair(f, st, (older, younger), (sa.seen(), sb.seen()), now_ns);
    }
    let holds = holds(f, st.join_m, (older, &ea, &sa), (younger, &eb, &sb), now_ns);
    let stamp = u64::from(sa.seen()).saturating_add(u64::from(sb.seen()));
    let Some(e) = st.table.get_mut(&older) else {
        return false;
    };
    if !holds {
        if e.pend_key == younger {
            e.pend_run = 0;
        }
        return false;
    }
    if e.pend_key != younger {
        // Another younger track is mid-count: it keeps the slot while it lasts.
        if e.pend_run > 0 && e.pend_key != NO_ADDR && tracker_has_key(&f.tracker, e.pend_key) {
            return false;
        }
        e.pend_key = younger;
        e.pend_run = 0;
        e.pend_stamp = 0;
    }
    if stamp != e.pend_stamp {
        e.pend_stamp = stamp;
        e.pend_run = e.pend_run.saturating_add(1);
    }
    e.pend_run >= LOCAL_PERSIST
}

/// One observation of the pair: whether the two tracks may be one aircraft.
fn holds(
    f: &Fusion,
    join_m: f64,
    (ka, ea, sa): (u32, &LocalTrack, &TrackSplit),
    (kb, eb, sb): (u32, &LocalTrack, &TrackSplit),
    now_ns: i64,
) -> bool {
    let code = |k: u32| f.codes.get(&k).and_then(Codes::stable_code);
    let (ca, cb) = (code(ka), code(kb));
    if ca.zip(cb).is_some_and(|(x, y)| x != y) {
        return false;
    }
    if let (Ok((ra, _, _)), Ok((rb, _, _))) = (
        tracker_predict_checked(&f.tracker, ka, now_ns),
        tracker_predict_checked(&f.tracker, kb, now_ns),
    ) {
        if ra.flags & O_HAS_ALT != 0 && rb.flags & O_HAS_ALT != 0 {
            let var = ra.alt_var_ft2 + rb.alt_var_ft2;
            let d2 = d2_vertical_values(
                ra.alt_ft,
                var,
                f64::from(rb.alt_ft),
                LOCAL_ALT_QUANT_FT,
                0,
                GATE_VRATE_SIGMA_FPM,
            );
            if d2 > GATE_V_CHI2 {
                return false;
            }
        }
    }
    let (Some(oa), Some(ob)) = (sa.origin_e7(), sb.origin_e7()) else {
        return false;
    };
    let frame = frame_new(f64::from(oa.0) / 1.0e7, f64::from(oa.1) / 1.0e7);
    let shift = project(&frame, f64::from(ob.0) / 1.0e7, f64::from(ob.1) / 1.0e7);
    let Some(cf) = cross_fit(sa, ea.owner, sb, eb.owner, shift) else {
        return false;
    };
    let same_code = ca.zip(cb).is_some_and(|(x, y)| x == y);
    cf.dist_m + 3.0 * cf.sigma_m < join_m || (same_code && cf.chi2 < SPLIT_RAISE_CHI2)
}

/// Joins `younger` into `older`: its radars are added and its track ends.
fn join(f: &mut Fusion, st: &mut LocalState, older: u32, younger: u32) {
    let Some(eb) = st.table.get(&younger).copied() else {
        return;
    };
    let Some(ea) = st.table.get_mut(&older) else {
        return;
    };
    let need = eb.radars().filter(|r| !ea.has(*r)).count();
    let room = ea.joined.iter().filter(|r| **r == NO_RADAR).count();
    ea.pend_run = 0;
    ea.pend_key = NO_ADDR;
    if need > room || !tracker_has_key(&f.tracker, younger) {
        st.refused = st.refused.saturating_add(1);
        return;
    }
    for r in eb.radars() {
        if let Some(slot) = ea.joined.iter_mut().find(|s| **s == NO_RADAR) {
            *slot = r;
        }
    }
    ea.by_count = st.count.is_some();
    tracker_end_key(&mut f.tracker, younger);
    st.table.remove(&younger);
    st.joins = st.joins.saturating_add(1);
    if st.join_log.len() < 200_000 {
        st.join_log.push((older, younger));
    }
}

/// The tracks of the pass (other than `a` and `b`) within `gate_m` of `(x, y)` that have a plot
/// from a radar in `radars`.
fn others_in_gate(
    st: &LocalState,
    (x, y): (f64, f64),
    (a, b): (u32, u32),
    radars: &[u16],
) -> usize {
    st.pts
        .iter()
        .filter(|(px, py, k)| {
            *k != a
                && *k != b
                && oa_ieee::sqrt((px - x) * (px - x) + (py - y) * (py - y))
                    <= st.count.as_ref().map_or(0.0, |c| c.gate_m)
                && st
                    .table
                    .get(k)
                    .is_some_and(|e| radars.iter().any(|r| e.has(*r)))
        })
        .count()
}

/// One counting observation of a pair of local tracks; true when it has held for the whole count.
fn count_try_pair(
    f: &Fusion,
    st: &mut LocalState,
    (older, younger): (u32, u32),
    (seen_a, seen_b): (u32, u32),
    now_ns: i64,
) -> bool {
    let (Some(&ea), Some(&eb)) = (st.table.get(&older), st.table.get(&younger)) else {
        return false;
    };
    let reset = |st: &mut LocalState, why: u8| {
        if let Some(e) = st.table.get_mut(&older) {
            if e.cnt_key == younger {
                e.cnt_run = 0;
            }
        }
        if let Some(c) = st.count.as_mut() {
            match why {
                0 => c.c.reset_conflict = c.c.reset_conflict.saturating_add(1),
                1 => c.c.reset_cover = c.c.reset_cover.saturating_add(1),
                _ => c.c.reset_second = c.c.reset_second.saturating_add(1),
            }
        }
        false
    };
    if vetoed(f, older, younger, now_ns) {
        return reset(st, 0);
    }
    let (Ok((ra, _, _)), Ok((rb, _, _))) = (
        tracker_predict_checked(&f.tracker, older, now_ns),
        tracker_predict_checked(&f.tracker, younger, now_ns),
    ) else {
        return false;
    };
    let Some(cover) = st.count.as_ref().map(|c| c.cover) else {
        return false;
    };
    let mid = (
        i32::try_from((i64::from(ra.lat_e7) + i64::from(rb.lat_e7)) / 2).unwrap_or(ra.lat_e7),
        i32::try_from((i64::from(ra.lon_e7) + i64::from(rb.lon_e7)) / 2).unwrap_or(ra.lon_e7),
    );
    let radars: Vec<u16> = ea.radars().chain(eb.radars()).collect();
    if !radars
        .iter()
        .all(|r| cover(usize::from(*r), mid.0, mid.1, ra.alt_ft as i32))
    {
        return reset(st, 1);
    }
    let pos = |k: u32| st.pts.iter().find(|p| p.2 == k).map(|p| (p.0, p.1));
    let (Some(pa), Some(pb)) = (pos(older), pos(younger)) else {
        return false;
    };
    let m = (0.5 * (pa.0 + pb.0), 0.5 * (pa.1 + pb.1));
    if others_in_gate(st, m, (older, younger), &radars) > 0 {
        return reset(st, 2);
    }
    let Some(e) = st.table.get_mut(&older) else {
        return false;
    };
    if e.cnt_key != younger {
        e.cnt_key = younger;
        e.cnt_run = 0;
        e.cnt_a = seen_a;
        e.cnt_b = seen_b;
        return false;
    }
    if seen_a > e.cnt_a && seen_b > e.cnt_b {
        e.cnt_a = seen_a;
        e.cnt_b = seen_b;
        e.cnt_run = e.cnt_run.saturating_add(1);
        let run = e.cnt_run;
        if let Some(c) = st.count.as_mut() {
            c.c.counted = c.c.counted.saturating_add(1);
            return run >= c.scans;
        }
    }
    false
}

/// Undoes joins by counting where another track of the owner's or a joined radar lies in the gate.
fn count_undo(st: &mut LocalState) {
    let Some(gate) = st.count.as_ref().map(|c| c.gate_m) else {
        return;
    };
    let keys: Vec<u32> = st
        .table
        .iter()
        .filter(|(_, e)| e.by_count && e.joined.iter().any(|r| *r != NO_RADAR))
        .map(|(k, _)| *k)
        .collect();
    for k in keys {
        let Some(&e) = st.table.get(&k) else {
            continue;
        };
        let Some((x, y)) = st.pts.iter().find(|p| p.2 == k).map(|p| (p.0, p.1)) else {
            continue;
        };
        let radars: Vec<u16> = e.radars().collect();
        let second = st.pts.iter().any(|(px, py, k2)| {
            *k2 != k
                && oa_ieee::sqrt((px - x) * (px - x) + (py - y) * (py - y)) <= gate
                && st
                    .table
                    .get(k2)
                    .is_some_and(|e2| radars.iter().any(|r| e2.has(*r)))
        });
        if second {
            if let Some(e) = st.table.get_mut(&k) {
                let n = e.joined.iter().filter(|r| **r != NO_RADAR).count() as u64;
                e.joined = [NO_RADAR; LOCAL_JOINED];
                e.by_count = false;
                e.cnt_run = 0;
                st.unjoins = st.unjoins.saturating_add(n);
                if let Some(c) = st.count.as_mut() {
                    c.c.undone = c.c.undone.saturating_add(n);
                }
            }
        }
    }
}
