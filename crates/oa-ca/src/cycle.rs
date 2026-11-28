//! One cycle of conflict alert: load, scan, evaluate in order of separation, keep the alerts,
//! publish the net's state. Core (pure).

use oa_geo::aeqd::{frame_new, project, try_frame_from_true_velocity_at};
use oa_safety::inhibit::{
    alert_control_suppress, inhibit_suppress_pair, inhibit_terminal_suppress_pair, AlertCandidate,
    InhibitTable, TerminalEndpoint, TerminalPairCandidate, CONTROL_LOOKUP_WORK_MAX,
};
use oa_safety::net::{state_report, Area, NetId, NetReport, Reason, StateTable};

use crate::grid::{exact_radius, grid_build, grid_scan, MAX_LAT_DEG};
use crate::solve::{predict, Prediction, Vertical};
use crate::state::{alert_push, AltRec, CaState, Cand};
use crate::types::{
    Alert, AlertLog, AltLost, CaConfig, CaTrack, CycleStats, EventLog, AF_ALT_UNKNOWN, AF_COAST,
    AF_IDENTITY_UNCONFIRMED, AF_ONE_GROUND, AF_RADAR_ONLY, AF_RATE_UNKNOWN, AF_SUPPRESSED,
    AF_UNCERTAIN, COAST_V_ALLOWANCE_FT, F_COAST, F_IDENTITY_UNCONFIRMED, F_RADAR_ONLY, F_UNCERTAIN,
    MAX_ABS_ALT_FT, MAX_ABS_VRATE_FPM, ON_GROUND,
};
use crate::volume::volume_minima;

/// What one cycle did and the state it published.
// A7.2: cold struct, size guard waived
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CycleOut {
    pub stats: CycleStats,
    /// The report given to the state table (M5 rule 1).
    pub report: NetReport,
    /// Everything left undone by the budgets and capacities of the cycle (pairs and tracks not
    /// evaluated, rows over capacity, alerts and events lost to a full table), whether or not
    /// an input cause was present too.
    pub work_short: u64,
    /// Rows or values left out or altered: bad, duplicate, above 85 degrees of latitude, with a
    /// radius held to the cap, or lost before reaching the cycle.
    pub input_short: u64,
}

/// Maximum corrected-altitude entries admitted by the terminal-control side channel.
pub const CA_TERMINAL_ALTITUDE_CAP: usize = 8192;

/// Corrected terminal altitude tied to one exact address and position/source timestamp. The
/// constructor rejects malformed values; callers cannot construct an unchecked record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct TerminalAltitude {
    addr: u32,
    lat_e7: i32,
    lon_e7: i32,
    altitude_ft: i32,
    source_ns: i64,
}

// Budget: one corrected position/time snapshot per admitted terminal endpoint (8192 maximum).
const _: () = assert!(core::mem::size_of::<TerminalAltitude>() == 24);

impl TerminalAltitude {
    pub fn new(
        addr: u32,
        lat_e7: i32,
        lon_e7: i32,
        altitude_ft: i32,
        source_ns: i64,
    ) -> Result<Self, &'static str> {
        if addr == 0
            || !(-900_000_000..=900_000_000).contains(&lat_e7)
            || !(-1_800_000_000..=1_800_000_000).contains(&lon_e7)
            || !(-100_000..=100_000).contains(&altitude_ft)
            || source_ns < 0
        {
            return Err("invalid terminal altitude observation");
        }
        Ok(Self {
            addr,
            lat_e7,
            lon_e7,
            altitude_ft,
            source_ns,
        })
    }
}

/// Cycle-local inhibition inputs. Only this context can carry corrected endpoint altitudes to
/// terminal controls; ordinary CA detector rows keep their original altitude unchanged.
// A7.2: cold struct, size guard waived (one borrowed invocation context, never stored per track).
pub struct CaCycleInhibits<'a> {
    table: &'a mut InhibitTable,
    terminal_altitudes: &'a [TerminalAltitude],
    max_terminal_source_age_ns: i64,
    source_valid: bool,
}

impl<'a> CaCycleInhibits<'a> {
    fn area_only(table: &'a mut InhibitTable) -> Self {
        Self {
            table,
            terminal_altitudes: &[],
            max_terminal_source_age_ns: 0,
            source_valid: true,
        }
    }

    pub fn new(
        table: &'a mut InhibitTable,
        terminal_altitudes: &'a [TerminalAltitude],
        max_terminal_source_age_ns: i64,
    ) -> Result<Self, &'static str> {
        if max_terminal_source_age_ns < 0
            || terminal_altitudes.len() > CA_TERMINAL_ALTITUDE_CAP
            || terminal_altitudes.windows(2).any(|rows| {
                rows.first()
                    .zip(rows.get(1))
                    .is_none_or(|(a, b)| a.addr >= b.addr)
            })
        {
            return Err("terminal altitude table is invalid or over capacity");
        }
        Ok(Self {
            table,
            terminal_altitudes,
            max_terminal_source_age_ns,
            source_valid: true,
        })
    }

    fn valid_at(&self, time_ns: i64) -> bool {
        self.terminal_altitudes
            .iter()
            .all(|row| row.source_ns <= time_ns)
    }
}

fn terminal_pair(
    context: &CaCycleInhibits<'_>,
    alert: AlertCandidate,
    a: &CaTrack,
    b: &CaTrack,
) -> Option<TerminalPairCandidate> {
    let endpoint = |track: &CaTrack| {
        if track.flags & (F_COAST | F_UNCERTAIN | F_IDENTITY_UNCONFIRMED) != 0 {
            return None;
        }
        let lat_e7 = oa_ieee::round(track.lat_deg * 1.0e7) as i32;
        let lon_e7 = oa_ieee::round(track.lon_deg * 1.0e7) as i32;
        let row = context
            .terminal_altitudes
            .binary_search_by_key(&track.addr, |value| value.addr)
            .ok()
            .and_then(|index| context.terminal_altitudes.get(index))?;
        if row.lat_e7 != lat_e7 || row.lon_e7 != lon_e7 {
            return None;
        }
        Some(TerminalEndpoint {
            addr: track.addr,
            lat_e7,
            lon_e7,
            corrected_alt_ft: Some(row.altitude_ft),
            source_ns: row.source_ns,
        })
    };
    Some(TerminalPairCandidate {
        alert,
        endpoint_a: endpoint(a)?,
        endpoint_b: endpoint(b)?,
        max_source_age_ns: context.max_terminal_source_age_ns,
    })
}

fn add_count(total: &mut u64, increment: u64, overflowed: &mut bool) {
    match total.checked_add(increment) {
        Some(value) => *total = value,
        None => {
            *total = u64::MAX;
            *overflowed = true;
        }
    }
}

fn add(t: &mut CycleStats, s: &CycleStats) {
    let mut overflowed = t.count_overflow || s.count_overflow;
    add_count(&mut t.cycles, s.cycles, &mut overflowed);
    add_count(&mut t.out_of_order, s.out_of_order, &mut overflowed);
    add_count(&mut t.tracks, s.tracks, &mut overflowed);
    add_count(&mut t.rows_bad, s.rows_bad, &mut overflowed);
    add_count(&mut t.rows_bad_lat, s.rows_bad_lat, &mut overflowed);
    add_count(&mut t.rows_bad_lon, s.rows_bad_lon, &mut overflowed);
    add_count(
        &mut t.rows_bad_velocity_component,
        s.rows_bad_velocity_component,
        &mut overflowed,
    );
    add_count(&mut t.rows_bad_speed, s.rows_bad_speed, &mut overflowed);
    add_count(
        &mut t.rows_bad_altitude,
        s.rows_bad_altitude,
        &mut overflowed,
    );
    add_count(&mut t.rows_bad_vrate, s.rows_bad_vrate, &mut overflowed);
    add_count(&mut t.rows_duplicate, s.rows_duplicate, &mut overflowed);
    add_count(
        &mut t.rows_over_capacity,
        s.rows_over_capacity,
        &mut overflowed,
    );
    add_count(&mut t.rows_high_lat, s.rows_high_lat, &mut overflowed);
    add_count(&mut t.r95_clamped, s.r95_clamped, &mut overflowed);
    add_count(&mut t.grid_work, s.grid_work, &mut overflowed);
    add_count(&mut t.tracks_unscanned, s.tracks_unscanned, &mut overflowed);
    add_count(&mut t.pairs_chord, s.pairs_chord, &mut overflowed);
    add_count(&mut t.candidates, s.candidates, &mut overflowed);
    add_count(
        &mut t.pairs_skipped_vertical,
        s.pairs_skipped_vertical,
        &mut overflowed,
    );
    add_count(
        &mut t.candidates_dropped,
        s.candidates_dropped,
        &mut overflowed,
    );
    add_count(&mut t.evaluated, s.evaluated, &mut overflowed);
    add_count(&mut t.not_evaluated, s.not_evaluated, &mut overflowed);
    add_count(&mut t.eval_failed, s.eval_failed, &mut overflowed);
    add_count(&mut t.ground_excluded, s.ground_excluded, &mut overflowed);
    add_count(&mut t.beyond_reach, s.beyond_reach, &mut overflowed);
    add_count(
        &mut t.alt_unknown_pairs,
        s.alt_unknown_pairs,
        &mut overflowed,
    );
    add_count(&mut t.in_conflict, s.in_conflict, &mut overflowed);
    add_count(&mut t.suppressed, s.suppressed, &mut overflowed);
    add_count(
        &mut t.suppressions_dropped,
        s.suppressions_dropped,
        &mut overflowed,
    );
    add_count(
        &mut t.control_lookup_refused,
        s.control_lookup_refused,
        &mut overflowed,
    );
    add_count(&mut t.opened, s.opened, &mut overflowed);
    add_count(&mut t.closed, s.closed, &mut overflowed);
    add_count(&mut t.open_dropped, s.open_dropped, &mut overflowed);
    add_count(&mut t.alt_lost, s.alt_lost, &mut overflowed);
    add_count(&mut t.alt_lost_dropped, s.alt_lost_dropped, &mut overflowed);
    add_count(&mut t.alerts_dropped, s.alerts_dropped, &mut overflowed);
    add_count(&mut t.net_refused, s.net_refused, &mut overflowed);
    add_count(
        &mut t.rate_unknown_pairs,
        s.rate_unknown_pairs,
        &mut overflowed,
    );
    add_count(
        &mut t.rows_lost_upstream,
        s.rows_lost_upstream,
        &mut overflowed,
    );
    add_count(&mut t.finish_dropped, s.finish_dropped, &mut overflowed);
    t.count_overflow = overflowed;
}

fn row_ok(c: &CaConfig, o: &CaTrack) -> bool {
    let (e, n) = (f64::from(o.vel_east_mps), f64::from(o.vel_north_mps));
    let alt_ok =
        o.alt_ft.is_nan() || (o.alt_ft.is_finite() && f64::from(o.alt_ft.abs()) <= MAX_ABS_ALT_FT);
    let vr_ok = o.vrate_fpm.is_nan()
        || (o.vrate_fpm.is_finite() && f64::from(o.vrate_fpm.abs()) <= MAX_ABS_VRATE_FPM);
    o.lat_deg.is_finite()
        && o.lon_deg.is_finite()
        && (-90.0..=90.0).contains(&o.lat_deg)
        && (-180.0..=180.0).contains(&o.lon_deg)
        && e.is_finite()
        && n.is_finite()
        && e * e + n * n <= c.max_speed_mps * c.max_speed_mps
        && alt_ok
        && vr_ok
}

/// Count all failed row predicates after the fast-path validator has already rejected this row.
/// These are overlapping reason counts; `rows_bad` remains the count of rejected rows.
fn count_bad_row_reasons(c: &CaConfig, o: &CaTrack, stats: &mut CycleStats) {
    let lat_ok = o.lat_deg.is_finite() && (-90.0..=90.0).contains(&o.lat_deg);
    let lon_ok = o.lon_deg.is_finite() && (-180.0..=180.0).contains(&o.lon_deg);
    let (e, n) = (f64::from(o.vel_east_mps), f64::from(o.vel_north_mps));
    let components_ok = e.is_finite() && n.is_finite();
    let speed_ok = !components_ok || e * e + n * n <= c.max_speed_mps * c.max_speed_mps;
    let alt_ok =
        o.alt_ft.is_nan() || (o.alt_ft.is_finite() && f64::from(o.alt_ft.abs()) <= MAX_ABS_ALT_FT);
    let vr_ok = o.vrate_fpm.is_nan()
        || (o.vrate_fpm.is_finite() && f64::from(o.vrate_fpm.abs()) <= MAX_ABS_VRATE_FPM);
    if !lat_ok {
        stats.rows_bad_lat += 1;
    }
    if !lon_ok {
        stats.rows_bad_lon += 1;
    }
    if !components_ok {
        stats.rows_bad_velocity_component += 1;
    }
    if !speed_ok {
        stats.rows_bad_speed += 1;
    }
    if !alt_ok {
        stats.rows_bad_altitude += 1;
    }
    if !vr_ok {
        stats.rows_bad_vrate += 1;
    }
}

/// Copies the usable rows into `st.obs` in address order. A row with an address another row of the
/// cycle also has is left out with its twins: which of them is right is not known. A row's 95 %
/// radius that is not finite, is negative or is above the cap is held to the cap and counted. The
/// return value counts only finite radii above the cap, so the report can distinguish them from an
/// unusable radius without adding a field to the public cycle statistics.
fn load(st: &mut CaState, rows: &[CaTrack], stats: &mut CycleStats) -> u64 {
    st.scratch.clear();
    st.obs.clear();
    let cap = st.cfg.r95_cap_m;
    let mut above_cap = 0;
    for o in rows {
        if !row_ok(&st.cfg, o) {
            stats.rows_bad += 1;
            count_bad_row_reasons(&st.cfg, o, stats);
        } else if st.scratch.len() >= st.cfg.max_tracks {
            stats.rows_over_capacity += 1;
        } else {
            let mut o = *o;
            let r = f64::from(o.r95_m);
            if !(r.is_finite() && (0.0..=cap).contains(&r)) {
                if r.is_finite() && r > cap {
                    above_cap += 1;
                }
                o.r95_m = cap as f32;
                stats.r95_clamped += 1;
            }
            st.scratch.push(o);
        }
    }
    st.scratch.sort_unstable_by_key(|o| o.addr);
    let n = st.scratch.len();
    let mut a = 0;
    while a < n {
        let addr = st.scratch.get(a).map_or(0, |o| o.addr);
        let mut b = a;
        while st.scratch.get(b).is_some_and(|o| o.addr == addr) {
            b += 1;
        }
        if b - a == 1 {
            if let Some(o) = st.scratch.get(a) {
                st.obs.push(*o);
            }
        } else {
            stats.rows_duplicate += (b - a) as u64;
        }
        a = b;
    }
    stats.tracks = st.obs.len() as u64;
    above_cap
}

/// True if a row with this address is in the cycle's loaded rows (they are in address order).
fn present(st: &CaState, addr: u32) -> bool {
    st.obs.binary_search_by_key(&addr, |o| o.addr).is_ok()
}

/// `load` stores `st.obs` in unique address order, so each ground check is bounded to at most 21
/// comparisons at the configured million-row ceiling.
fn ground_reported(observed_tracks: &[CaTrack], address: u32) -> bool {
    observed_tracks
        .binary_search_by_key(&address, |track| track.addr)
        .ok()
        .and_then(|index| observed_tracks.get(index))
        .is_some_and(|track| track.ground == ON_GROUND)
}

fn pair_key(a: u32, b: u32) -> u64 {
    u64::from(a) << 32 | u64::from(b)
}

/// Midpoint of two longitudes, degrees, across the antimeridian.
fn mid_lon(a: f64, b: f64) -> f64 {
    let mut d = b - a;
    if d > 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    let m = a + d / 2.0;
    if m > 180.0 {
        m - 360.0
    } else if m < -180.0 {
        m + 360.0
    } else {
        m
    }
}

fn track_flags(o: &CaTrack) -> u16 {
    let mut f = 0u16;
    for (bit, af) in [
        (F_COAST, AF_COAST),
        (F_UNCERTAIN, AF_UNCERTAIN),
        (F_RADAR_ONLY, AF_RADAR_ONLY),
        (F_IDENTITY_UNCONFIRMED, AF_IDENTITY_UNCONFIRMED),
    ] {
        if o.flags & bit != 0 {
            f |= af;
        }
    }
    if o.ground == ON_GROUND {
        f |= AF_ONE_GROUND;
    }
    f
}

/// The alert of a pair first seen in conflict at `t_ns`.
fn new_alert(a: &CaTrack, b: &CaTrack, t_ns: i64, p: &Prediction) -> Alert {
    Alert {
        addr_a: a.addr,
        addr_b: b.addr,
        start_ns: t_ns,
        end_ns: t_ns,
        peak_ns: t_ns,
        ttl_first_s: p.ttl_s as f32,
        ttl_peak_s: f32::INFINITY,
        h_now_peak_m: 0.0,
        h_miss_peak_m: f32::INFINITY,
        min_h_miss_m: f32::INFINITY,
        min_v_miss_ft: f32::NAN,
        h_eff_m: 0.0,
        v_eff_ft: f32::NAN,
        alt_ft: f32::NAN,
        lat_e7: 0,
        lon_e7: 0,
        ticks_conflict: 0,
        ticks_current: 0,
        ticks_unevaluated: 0,
        flags: 0,
        ground_either: 0,
    }
}

/// What the evaluation of a pair saw, for the alert it opens or extends.
// A7.2: transient, size guard waived
struct Seen {
    t_ns: i64,
    p: Prediction,
    h_now_m: f64,
    h_eff_m: f64,
    v_eff_ft: f64,
    alt_ft: f64,
    lat_e7: i32,
    lon_e7: i32,
    flags: u16,
    ground_either: bool,
}

/// Exact geometry of one candidate pair, and the alert it opens or extends. False if the pair
/// could not be evaluated (a projection failed).
fn evaluate(
    st: &mut CaState,
    i: usize,
    j: usize,
    t_ns: i64,
    stats: &mut CycleStats,
    inhibits: &mut Option<&mut CaCycleInhibits<'_>>,
) -> bool {
    let (Some(oi), Some(oj), Some(fi)) = (
        st.obs.get(i).copied(),
        st.obs.get(j).copied(),
        st.frames.get(i).copied(),
    ) else {
        return false;
    };
    if oi.ground == ON_GROUND || oj.ground == ON_GROUND {
        stats.ground_excluded += 1;
        return true;
    }
    let (x, y) = project(&fi, oj.lat_deg, oj.lon_deg);
    let h_now = oa_ieee::sqrt(x * x + y * y);
    let Some(reach) = exact_radius(st, i, j) else {
        return false;
    };
    if !h_now.is_finite() {
        return false;
    }
    if h_now > reach {
        stats.beyond_reach += 1;
        return true;
    }
    let (Some((vix, viy)), Some((vjx, vjy))) = (
        try_frame_from_true_velocity_at(
            &fi,
            0.0,
            0.0,
            f64::from(oi.vel_east_mps),
            f64::from(oi.vel_north_mps),
        ),
        try_frame_from_true_velocity_at(
            &fi,
            x,
            y,
            f64::from(oj.vel_east_mps),
            f64::from(oj.vel_north_mps),
        ),
    ) else {
        return false;
    };
    let cfg = st.cfg;
    let alt_known = oi.alt_ft.is_finite() && oj.alt_ft.is_finite();
    let mid_alt = (f64::from(oi.alt_ft) + f64::from(oj.alt_ft)) / 2.0;
    let lat_e7 = oa_ieee::round((oi.lat_deg + oj.lat_deg) / 2.0 * 1.0e7) as i32;
    let lon_e7 = oa_ieee::round(mid_lon(oi.lon_deg, oj.lon_deg) * 1.0e7) as i32;
    let (h_min, v_min) = volume_minima(&cfg, lat_e7, lon_e7, alt_known.then_some(mid_alt));
    let h_eff = h_min + f64::from(oi.r95_m) + f64::from(oj.r95_m);
    let mut v_eff = v_min;
    for o in [&oi, &oj] {
        if o.flags & (F_COAST | F_UNCERTAIN) != 0 {
            v_eff += COAST_V_ALLOWANCE_FT;
        }
    }
    let mut flags = track_flags(&oi) | track_flags(&oj);
    // A rate is as needed as an altitude: an unknown one (the track has none, or the aircraft is
    // maybe not level) makes the vertical part of the test unsafe to assume, so the pair is
    // tested horizontally only and flagged, as with an unknown altitude.
    let rate_known = oi.vrate_fpm.is_finite() && oj.vrate_fpm.is_finite();
    let vert = if alt_known && rate_known {
        Some(Vertical {
            dz_ft: f64::from(oj.alt_ft) - f64::from(oi.alt_ft),
            dvz_fps: (f64::from(oj.vrate_fpm) - f64::from(oi.vrate_fpm)) / 60.0,
            v_eff_ft: v_eff,
        })
    } else {
        if alt_known {
            flags |= AF_RATE_UNKNOWN;
            stats.rate_unknown_pairs += 1;
        } else {
            flags |= AF_ALT_UNKNOWN;
            stats.alt_unknown_pairs += 1;
        }
        None
    };
    let Some(p) = predict(
        x,
        y,
        vjx - vix,
        vjy - viy,
        h_eff,
        vert.as_ref(),
        st.look_ahead_s,
    ) else {
        return true;
    };
    stats.in_conflict += 1;
    let seen = Seen {
        t_ns,
        p,
        h_now_m: h_now,
        h_eff_m: h_eff,
        v_eff_ft: if vert.is_some() { v_eff } else { f64::NAN },
        alt_ft: if alt_known { mid_alt } else { f64::NAN },
        lat_e7,
        lon_e7,
        flags,
        ground_either: oi.ground == ON_GROUND || oj.ground == ON_GROUND,
    };
    if let Some(context) = inhibits.as_deref_mut() {
        let key = pair_key(oi.addr, oj.addr);
        let existing = st.open.iter().find(|a| pair_key(a.addr_a, a.addr_b) == key);
        let alert_start_ns = existing.map_or(t_ns, |a| a.start_ns);
        let overflow_before = oa_safety::inhibit::suppressed_overflow(context.table);
        let altitude = alt_known.then_some(oa_ieee::round(mid_alt) as i32);
        let candidate = AlertCandidate {
            net: NetId::ConflictAlert,
            addr_a: oi.addr,
            addr_b: oj.addr,
            alert_start_ns,
            lat_e7,
            lon_e7,
            alt_ft: altitude,
            now_ns: t_ns,
            control_work_budget: CONTROL_LOOKUP_WORK_MAX,
        };
        let area_controls = inhibit_suppress_pair(context.table, &candidate);
        let mut controlled = area_controls.count > 0;
        match alert_control_suppress(context.table, &candidate) {
            Ok(controlled_by_pair_or_group) => controlled |= controlled_by_pair_or_group,
            Err(_) => {
                stats.control_lookup_refused += 1;
            }
        }
        if !controlled && context.source_valid {
            if let Some(pair) = terminal_pair(context, candidate, &oi, &oj) {
                match inhibit_terminal_suppress_pair(context.table, &pair) {
                    Ok(suppressed) => controlled |= suppressed,
                    Err(_) => stats.control_lookup_refused += 1,
                }
            }
        }
        let overflow_after = oa_safety::inhibit::suppressed_overflow(context.table);
        stats.suppressions_dropped = stats
            .suppressions_dropped
            .saturating_add(overflow_after.saturating_sub(overflow_before));
        if controlled {
            stats.suppressed += 1;
            // Keep the condition and original alert instance in `st.open`; only current presentation
            // state changes. When suppression ends this same instance becomes visible again.
            let mut suppressed_seen = seen;
            suppressed_seen.flags |= AF_SUPPRESSED;
            record(st, &oi, &oj, &suppressed_seen, stats);
            return true;
        }
    }
    record(st, &oi, &oj, &seen, stats);
    true
}

/// Opens the alert of a pair in conflict or extends the one open.
fn record(st: &mut CaState, oi: &CaTrack, oj: &CaTrack, s: &Seen, stats: &mut CycleStats) {
    let key = pair_key(oi.addr, oj.addr);
    let at = match st
        .open
        .binary_search_by_key(&key, |a| pair_key(a.addr_a, a.addr_b))
    {
        Ok(p) => p,
        Err(p) => {
            if st.open.len() >= st.cfg.max_open {
                stats.open_dropped += 1;
                return;
            }
            st.open.insert(p, new_alert(oi, oj, s.t_ns, &s.p));
            stats.opened += 1;
            p
        }
    };
    let Some(a) = st.open.get_mut(at) else {
        return;
    };
    a.end_ns = s.t_ns;
    a.ticks_conflict = a.ticks_conflict.saturating_add(1);
    if s.p.now {
        a.ticks_current = a.ticks_current.saturating_add(1);
    }
    a.flags = (a.flags & !AF_SUPPRESSED) | s.flags;
    let hm = s.p.h_miss_m as f32;
    if hm < a.min_h_miss_m {
        a.min_h_miss_m = hm;
    }
    if s.p.v_miss_ft.is_finite() {
        let vm = s.p.v_miss_ft as f32;
        if a.min_v_miss_ft.is_nan() || vm < a.min_v_miss_ft {
            a.min_v_miss_ft = vm;
        }
    }
    let ttl = s.p.ttl_s as f32;
    if ttl < a.ttl_peak_s || (ttl == a.ttl_peak_s && hm < a.h_miss_peak_m) {
        a.peak_ns = s.t_ns;
        a.ttl_peak_s = ttl;
        a.h_miss_peak_m = hm;
        a.h_now_peak_m = s.h_now_m as f32;
        a.h_eff_m = s.h_eff_m as f32;
        a.v_eff_ft = s.v_eff_ft as f32;
        a.alt_ft = s.alt_ft as f32;
        a.lat_e7 = s.lat_e7;
        a.lon_e7 = s.lon_e7;
        a.ground_either = u8::from(s.ground_either);
    }
}

/// Keeps the open alert of a pair alive for a cycle whose geometry was not evaluated.
fn keep_alive(st: &mut CaState, a: u32, b: u32, t_ns: i64) {
    if let Ok(p) = st
        .open
        .binary_search_by_key(&pair_key(a, b), |x| pair_key(x.addr_a, x.addr_b))
    {
        if let Some(o) = st.open.get_mut(p) {
            if o.end_ns != t_ns {
                o.end_ns = t_ns;
                o.ticks_unevaluated = o.ticks_unevaluated.saturating_add(1);
            }
        }
    }
}

/// Raises the loss of a known altitude (M5 rule 4), once per loss: a track whose previous cycle
/// had an altitude and whose row now has none. The memory is replaced by this cycle's rows, so
/// the event is raised again only after the altitude has come back and gone again.
fn alt_lost(st: &mut CaState, t_ns: i64, events: &mut EventLog, stats: &mut CycleStats) {
    st.alt_next.clear();
    for k in 0..st.obs.len() {
        let Some(o) = st.obs.get(k).copied() else {
            break;
        };
        if let Ok(p) = st.alt_prev.binary_search_by_key(&o.addr, |r| r.addr) {
            let before = st.alt_prev.get(p).map_or(f32::NAN, |r| r.alt_ft);
            if before.is_finite() && !o.alt_ft.is_finite() {
                stats.alt_lost += 1;
                if events.items.len() >= events.capacity {
                    events.overflow = events.overflow.saturating_add(1);
                    stats.alt_lost_dropped += 1;
                } else {
                    events.items.push(AltLost {
                        t_ns,
                        addr: o.addr,
                        last_alt_ft: before,
                        lat_e7: oa_ieee::round(o.lat_deg * 1.0e7) as i32,
                        lon_e7: oa_ieee::round(o.lon_deg * 1.0e7) as i32,
                        flags: o.flags,
                        ground: o.ground,
                    });
                }
            }
        }
        st.alt_next.push(AltRec {
            addr: o.addr,
            alt_ft: o.alt_ft,
        });
    }
    core::mem::swap(&mut st.alt_prev, &mut st.alt_next);
}

fn sat32(x: u64) -> u32 {
    u32::try_from(x).unwrap_or(u32::MAX)
}

/// The work a cycle left undone and the input it left out or altered, as counts: `(work, input)`.
fn shortfalls(s: &CycleStats) -> (u64, u64) {
    let work = s
        .not_evaluated
        .saturating_add(s.tracks_unscanned)
        .saturating_add(s.rows_over_capacity)
        .saturating_add(s.open_dropped)
        .saturating_add(s.alerts_dropped)
        .saturating_add(s.alt_lost_dropped);
    let work = work
        .saturating_add(s.suppressions_dropped)
        .saturating_add(s.control_lookup_refused);
    let input = s
        .rows_bad
        .saturating_add(s.rows_duplicate)
        .saturating_add(s.rows_high_lat)
        .saturating_add(s.r95_clamped)
        .saturating_add(s.rows_lost_upstream);
    (work, input)
}

/// True when finite radii above the cap are the only input shortfall for this cycle.
fn radius_capping_only(s: &CycleStats, above_cap: u64) -> bool {
    above_cap > 0
        && s.r95_clamped == above_cap
        && s.rows_bad == 0
        && s.rows_duplicate == 0
        && s.rows_high_lat == 0
        && s.rows_lost_upstream == 0
}

/// The net's report for a cycle (M5 rules 1 and 5): running when everything was evaluated;
/// degraded otherwise. The count is every shortfall of the cycle, work and input together (the
/// state table holds one reason, so it is the work's when there is any work left undone, else the
/// input's; [`CycleOut`] carries the two counts apart). Aggregate statistics alone cannot separate
/// finite over-cap radii from unusable radii, so this helper uses the generic input reason for
/// either; [`ca_cycle`] retains that distinction for its own report.
pub fn net_report_of(s: &CycleStats) -> NetReport {
    net_report_with_radius_cap(s, 0)
}

/// The cycle also knows how many of its held radii were finite and exceeded the configured cap;
/// that detail is kept out of the public aggregate statistics, so only `ca_cycle` passes it here.
fn net_report_with_radius_cap(s: &CycleStats, above_cap: u64) -> NetReport {
    if s.count_overflow {
        return NetReport::Degraded {
            reason: Reason::InputMissing,
            area: Area::Whole,
            count: u32::MAX,
        };
    }
    let (work, input) = shortfalls(s);
    if s.suppressions_dropped > 0 {
        NetReport::Degraded {
            reason: Reason::SuppressionLogFull,
            area: Area::Whole,
            count: sat32(
                s.suppressions_dropped
                    .saturating_add(s.control_lookup_refused),
            ),
        }
    } else if work > 0 {
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            area: Area::Whole,
            count: sat32(work.saturating_add(input)),
        }
    } else if input > 0 {
        NetReport::Degraded {
            reason: if radius_capping_only(s, above_cap) {
                Reason::RadiusCapped
            } else {
                Reason::InputMissing
            },
            area: Area::Whole,
            count: sat32(input),
        }
    } else {
        NetReport::Running
    }
}

fn publish(net: &mut StateTable, report: NetReport, t_ns: i64, stats: &mut CycleStats) {
    if state_report(net, NetId::ConflictAlert, report, t_ns, t_ns).is_err() {
        stats.net_refused += 1;
    }
}

/// Reports conflict alert unavailable because its configuration was refused (it cannot run).
/// Returns false if the state table refused the report.
pub fn ca_publish_refused(net: &mut StateTable, t_ns: i64) -> bool {
    let r = NetReport::Unavailable {
        reason: Reason::InputMissing,
    };
    state_report(net, NetId::ConflictAlert, r, t_ns, t_ns).is_ok()
}

/// Gives one cycle of tracker rows (every live track at the time `t_ns`) to conflict alert and
/// publishes the net's state to `net` (rule 1). Finished alerts are appended to `alerts` and
/// altitude losses to `events`. A cycle whose time is not after the previous one is refused,
/// counted and published as unavailable. Never allocates; work is bounded by the budgets of the
/// configuration, and what they leave undone is counted in the result and in [`crate::ca_totals`],
/// and published as degraded.
pub fn ca_cycle(
    st: &mut CaState,
    t_ns: i64,
    rows: &[CaTrack],
    alerts: &mut AlertLog,
    events: &mut EventLog,
    net: &mut StateTable,
) -> CycleOut {
    ca_cycle_inner(st, t_ns, rows, alerts, events, net, None)
}

/// Conflict-alert cycle with the facility's existing inhibition/control table. Every hidden alert
/// is recorded against its identified aircraft pair and alert start; a dropped audit record remains
/// a counted safety-record shortfall.
pub fn ca_cycle_with_inhibits(
    st: &mut CaState,
    t_ns: i64,
    rows: &[CaTrack],
    alerts: &mut AlertLog,
    events: &mut EventLog,
    net: &mut StateTable,
    inhibits: &mut InhibitTable,
) -> CycleOut {
    let mut context = CaCycleInhibits::area_only(inhibits);
    ca_cycle_inner(st, t_ns, rows, alerts, events, net, Some(&mut context))
}

/// Conflict-alert cycle with both ordinary inhibitions and checked corrected-altitude input for
/// runway-derived terminal controls. Invalid future source times disable terminal eligibility for
/// this cycle and are counted; detector rows and ordinary suppression behavior still run.
pub fn ca_cycle_with_terminal_inhibits(
    st: &mut CaState,
    t_ns: i64,
    rows: &[CaTrack],
    alerts: &mut AlertLog,
    events: &mut EventLog,
    net: &mut StateTable,
    mut inhibits: CaCycleInhibits<'_>,
) -> CycleOut {
    if !inhibits.valid_at(t_ns) {
        inhibits.source_valid = false;
    }
    ca_cycle_inner(st, t_ns, rows, alerts, events, net, Some(&mut inhibits))
}

fn ca_cycle_inner(
    st: &mut CaState,
    t_ns: i64,
    rows: &[CaTrack],
    alerts: &mut AlertLog,
    events: &mut EventLog,
    net: &mut StateTable,
    mut inhibits: Option<&mut CaCycleInhibits<'_>>,
) -> CycleOut {
    let mut stats = CycleStats::default();
    if inhibits
        .as_ref()
        .is_some_and(|context| !context.source_valid)
    {
        stats.control_lookup_refused = 1;
    }
    if st.started && t_ns <= st.last_ns {
        stats.out_of_order = 1;
        let report = NetReport::Unavailable {
            reason: Reason::SurveillanceLost,
        };
        publish(net, report, t_ns, &mut stats);
        add(&mut st.totals, &stats);
        return CycleOut {
            stats,
            report,
            work_short: 0,
            input_short: 0,
        };
    }
    st.started = true;
    st.last_ns = t_ns;
    stats.cycles = 1;
    stats.rows_lost_upstream = core::mem::take(&mut st.lost_input);
    stats.count_overflow = core::mem::take(&mut st.lost_input_overflow);
    let above_cap = load(st, rows, &mut stats);
    grid_build(st);
    // Rows above the latitude the cell search is shown for are used and counted.
    stats.rows_high_lat = st
        .obs
        .iter()
        .filter(|o| o.lat_deg.abs() > MAX_LAT_DEG)
        .count() as u64;
    st.frames.clear();
    for k in 0..st.obs.len() {
        let Some(o) = st.obs.get(k) else { break };
        let f = frame_new(o.lat_deg, o.lon_deg);
        st.frames.push(f);
    }
    st.cands.clear();
    grid_scan(st, &mut stats);
    sort_for_evaluation(st);
    let n_eval = st.cands.len().min(st.cfg.eval_budget);
    for k in 0..n_eval {
        let Some(c) = st.cands.get(k).copied() else {
            break;
        };
        if evaluate(
            st,
            c.i as usize,
            c.j as usize,
            t_ns,
            &mut stats,
            &mut inhibits,
        ) {
            stats.evaluated += 1;
        } else {
            stats.eval_failed += 1;
            keep_pair(st, &c, t_ns);
        }
    }
    stats.not_evaluated = stats.candidates - stats.evaluated;
    for k in n_eval..st.cands.len() {
        let Some(c) = st.cands.get(k).copied() else {
            break;
        };
        keep_pair(st, &c, t_ns);
    }
    if stats.tracks_unscanned > 0 {
        let first = st.obs.len() - (stats.tracks_unscanned as usize).min(st.obs.len());
        let from = st.obs.get(first).map_or(u32::MAX, |o| o.addr);
        // Tracks are in address order: an unscanned track has an address at or above `from`.
        for p in 0..st.open.len() {
            let Some(e) = st.open.get(p).map(|o| (o.addr_a, o.addr_b)) else {
                break;
            };
            if e.0 >= from || e.1 >= from {
                keep_alive(st, e.0, e.1, t_ns);
            }
        }
    }
    // A shortfall never ends or splits an alert: an open alert not evaluated this cycle is kept
    // alive, and marked, when its pair could have been lost to it. A dropped candidate may be any
    // pair of tracks that are here; a removed row may be any track that is not.
    let removed = stats.rows_duplicate + stats.rows_bad + stats.rows_over_capacity > 0;
    if removed || stats.candidates_dropped > 0 {
        for p in 0..st.open.len() {
            let Some(e) = st.open.get(p).map(|o| (o.addr_a, o.addr_b)) else {
                break;
            };
            let both = present(st, e.0) && present(st, e.1);
            if (stats.candidates_dropped > 0 && both) || (removed && !both) {
                keep_alive(st, e.0, e.1, t_ns);
            }
        }
    }
    alt_lost(st, t_ns, events, &mut stats);
    let hyst = st.cfg.hysteresis_ns;
    let observed_tracks = &st.obs;
    st.open.retain_mut(|open| {
        let is_ground_reported = ground_reported(observed_tracks, open.addr_a)
            || ground_reported(observed_tracks, open.addr_b);
        if is_ground_reported {
            open.end_ns = t_ns;
        }
        if is_ground_reported || t_ns.saturating_sub(open.end_ns) >= hyst {
            if !alert_push(alerts, open) {
                stats.alerts_dropped += 1;
            }
            stats.closed += 1;
            false
        } else {
            true
        }
    });
    let report = net_report_with_radius_cap(&stats, above_cap);
    let (work_short, input_short) = shortfalls(&stats);
    publish(net, report, t_ns, &mut stats);
    add(&mut st.totals, &stats);
    CycleOut {
        stats,
        report,
        work_short,
        input_short,
    }
}

/// A lower bound on the time, seconds, before a candidate pair can be inside its horizontal
/// limit: the flat separation less the widest limit it can have (the largest of the volumes plus
/// both 95 % radii), over the sum of the two ground speeds, the speeds an unknown speed taken as
/// the configured maximum. Zero for a pair inside the limit now; infinite for a pair with no
/// speed that is outside it. The flat separation is itself approximate (the exact test is the
/// evaluation's), so this only orders the pairs: it never decides one.
fn time_to_reach(st: &CaState, c: &Cand) -> f64 {
    let (i, j) = (c.i as usize, c.j as usize);
    let speed = |k: usize| st.speed.get(k).copied().unwrap_or(st.cfg.max_speed_mps);
    let radius = |k: usize| {
        st.obs
            .get(k)
            .map_or(st.cfg.r95_cap_m, |o| f64::from(o.r95_m))
    };
    let wide = st.h_max_m + radius(i) + radius(j);
    let gap = oa_ieee::sqrt(c.d2 as f64) - wide;
    let closing = speed(i) + speed(j);
    if gap <= 0.0 {
        0.0
    } else if closing > 0.0 {
        gap / closing
    } else {
        f64::INFINITY
    }
}

/// Orders `st.cands` for the evaluation budget: by the least time before the pair can be inside
/// its limit ([`time_to_reach`]), then nearest first, then by track numbers (addresses). The
/// order is total, so it is the same on every run. A distant pair closing fast comes before a
/// near pair moving apart slowly, which is what a budget that stops early must not get wrong.
fn sort_for_evaluation(st: &mut CaState) {
    let mut cands = core::mem::take(&mut st.cands);
    cands.sort_unstable_by(|a, b| {
        oa_math::cmp_canon_f64(time_to_reach(st, a), time_to_reach(st, b)).then_with(|| a.cmp(b))
    });
    st.cands = cands;
}

fn keep_pair(st: &mut CaState, c: &Cand, t_ns: i64) {
    let (Some(a), Some(b)) = (st.obs.get(c.i as usize), st.obs.get(c.j as usize)) else {
        return;
    };
    let (a, b) = (a.addr, b.addr);
    keep_alive(st, a, b, t_ns);
}

/// Ends every open alert at its last cycle in conflict (the run is over) and returns how many.
/// Alerts the log cannot hold are counted ([`CycleStats::finish_dropped`], also in
/// `alerts_dropped`), and a final report of degraded is given to `net` at the last cycle's time:
/// they come after the last cycle's own report, so nothing else would show them.
pub fn ca_finish(st: &mut CaState, alerts: &mut AlertLog, net: &mut StateTable) -> u64 {
    let mut n = 0u64;
    let mut dropped = 0u64;
    for o in &st.open {
        if !alert_push(alerts, o) {
            dropped += 1;
        }
        n += 1;
    }
    st.open.clear();
    let mut overflowed = st.totals.count_overflow;
    add_count(&mut st.totals.closed, n, &mut overflowed);
    add_count(&mut st.totals.alerts_dropped, dropped, &mut overflowed);
    add_count(&mut st.totals.finish_dropped, dropped, &mut overflowed);
    if dropped > 0 && st.started {
        let r = NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            area: Area::Whole,
            count: sat32(dropped),
        };
        if state_report(net, NetId::ConflictAlert, r, st.last_ns, st.last_ns).is_err() {
            add_count(&mut st.totals.net_refused, 1, &mut overflowed);
        }
    }
    st.totals.count_overflow = overflowed;
    n
}

#[cfg(test)]
mod lifetime_stats_tests {
    use super::{add, net_report_of};
    use crate::types::CycleStats;
    use oa_safety::net::{Area, NetReport, Reason};

    // REQ: OA-CA-011
    #[test]
    fn lifetime_cycle_stats_accumulate_ordinary_counts_exactly() {
        let mut totals = CycleStats {
            cycles: 12,
            opened: 5,
            rows_lost_upstream: 2,
            ..CycleStats::default()
        };
        let cycle = CycleStats {
            cycles: 1,
            opened: 2,
            rows_lost_upstream: 3,
            ..CycleStats::default()
        };

        add(&mut totals, &cycle);

        assert_eq!(totals.cycles, 13);
        assert_eq!(totals.opened, 7);
        assert_eq!(totals.rows_lost_upstream, 5);
        assert!(!totals.count_overflow);
    }

    // REQ: OA-CA-011
    #[test]
    fn lifetime_cycle_stats_saturate_and_report_incomplete_on_overflow() {
        let mut totals = CycleStats {
            cycles: u64::MAX,
            rows_bad: u64::MAX,
            rows_lost_upstream: u64::MAX,
            ..CycleStats::default()
        };
        let cycle = CycleStats {
            cycles: 1,
            rows_bad: 1,
            rows_lost_upstream: 1,
            ..CycleStats::default()
        };

        add(&mut totals, &cycle);

        assert_eq!(totals.cycles, u64::MAX);
        assert_eq!(totals.rows_bad, u64::MAX);
        assert_eq!(totals.rows_lost_upstream, u64::MAX);
        assert!(totals.count_overflow);
        assert_eq!(
            net_report_of(&totals),
            NetReport::Degraded {
                reason: Reason::InputMissing,
                area: Area::Whole,
                count: u32::MAX,
            }
        );

        let source_overflow = CycleStats {
            count_overflow: true,
            ..CycleStats::default()
        };
        let mut clean = CycleStats::default();
        add(&mut clean, &source_overflow);
        assert!(clean.count_overflow);
    }
}
