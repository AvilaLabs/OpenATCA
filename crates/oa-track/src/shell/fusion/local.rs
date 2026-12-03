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

use super::*;
use crate::code_conflict::TrackCodes as Codes;
use crate::fusion_params::REG_MIN_REFS;
use crate::radar_split::{bias_cov, bias_cov_sigma, cross_fit, SPLIT_RAISE_CHI2};

/// Radars joined to a track besides its owner.
pub const LOCAL_JOINED: usize = 3;
/// Observations in a row that join two tracks.
pub const LOCAL_PERSIST: u8 = 3;
/// Pair tests at most in one pass.
pub const LOCAL_TESTS_MAX: usize = 4096;
/// Plot time between passes.
const LOCAL_PASS_NS: i64 = NS_PER_S;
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
}

impl LocalTrack {
    fn new(owner: u16) -> Self {
        LocalTrack {
            owner,
            joined: [NO_RADAR; LOCAL_JOINED],
            pend_key: NO_ADDR,
            pend_run: 0,
            pend_stamp: 0,
        }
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
    unjoins: u64,
    refused: u64,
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
}

/// Turns local tracks on or off (see the module's text). On, it also turns the radars-split
/// detector on, flagging only, unless it already is. `join_m` is the largest distance between two
/// radars' fits, after 3 sigma, that still counts as one aircraft. Off by default and nothing in
/// the crate turns it on. Call before any plot is fed.
pub fn fusion_set_local_tracks(f: &mut Fusion, on: bool, join_m: f64) {
    f.local = (on && join_m.is_finite() && join_m > 0.0).then(|| {
        if f.split.is_none() {
            fusion_set_radar_split(f, true, false);
        }
        Box::new(LocalState {
            join_m,
            registered: false,
            table: FixedMap::new(SPLIT_RECORDS_MAX.saturating_mul(2)),
            pts: Vec::with_capacity(SPLIT_RECORDS_MAX),
            last_pass_ns: i64::MIN,
            joins: 0,
            unjoins: 0,
            refused: 0,
        })
    });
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

/// Local tracks' counters.
pub fn fusion_local_stats(f: &Fusion) -> LocalStats {
    f.local
        .as_ref()
        .map_or_else(LocalStats::default, |s| LocalStats {
            joins: s.joins,
            unjoins: s.unjoins,
            refused: s.refused,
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
    st.table.get(&key).is_some_and(|e| !e.has(r))
}

/// Notes the owner of the radar-only track `key` just confirmed from a candidate of `radar`.
pub(super) fn local_note_owner(f: &mut Fusion, key: u32, radar: usize) {
    let Some(st) = f.local.as_mut() else {
        return;
    };
    let Ok(r) = u16::try_from(radar) else {
        return;
    };
    if st.table.len() >= SPLIT_RECORDS_MAX {
        let tracker = &f.tracker;
        st.table.retain(|k, _| tracker_has_key(tracker, *k));
    }
    if st.table.len() >= SPLIT_RECORDS_MAX || !st.table.insert(key, LocalTrack::new(r)) {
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

fn run_pass(f: &mut Fusion, st: &mut LocalState, now_ns: i64) {
    let tracker = &f.tracker;
    st.table.retain(|k, _| tracker_has_key(tracker, *k));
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
        if st.pts.len() < SPLIT_RECORDS_MAX {
            st.pts
                .push(((lon - lon0) * M_PER_DEG * cos_lat, lat * M_PER_DEG, *k));
        }
    }
    st.pts.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let window = 2.0 * st.join_m;
    let mut tests = 0usize;
    let mut joins: Vec<(u32, u32)> = Vec::new();
    'scan: for i in 0..st.pts.len() {
        let Some(&(xa, ya, ka)) = st.pts.get(i) else {
            continue;
        };
        for j in (i + 1)..st.pts.len() {
            let Some(&(xb, yb, kb)) = st.pts.get(j) else {
                break;
            };
            if xb - xa > window {
                break;
            }
            if (yb - ya).abs() > window {
                continue;
            }
            if tests >= LOCAL_TESTS_MAX {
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
    let Some((sa, sb)) = f.split.as_ref().and_then(|s| {
        s.table
            .get(&older)
            .zip(s.table.get(&younger))
            .map(|(a, b)| (*a, *b))
    }) else {
        return false;
    };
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
    tracker_end_key(&mut f.tracker, younger);
    st.table.remove(&younger);
    st.joins = st.joins.saturating_add(1);
}
