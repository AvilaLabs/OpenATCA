//! One cycle of conflict alert: load, scan, evaluate in order of separation, keep the alerts,
//! publish the net's state. Core (pure).

use oa_geo::aeqd::{frame_new, project, try_frame_from_true_velocity_at};
use oa_safety::inhibit::{
    alert_control_suppress, inhibit_log_pair, inhibit_pair_holders, AlertCandidate, InhibitTable,
    CONTROL_LOOKUP_WORK_MAX,
};
use oa_safety::net::{state_report, Area, NetId, NetReport, Reason, StateTable};

use crate::ahead::{allowance_of, rvsm_in_reach, tall_band, widest_in_reach, Loss, Pair};
use crate::area_hide::{all_loss_places, area_hides, Motion};
use crate::grid::{exact_radius, grid_build, grid_scan, MAX_LAT_DEG};
use crate::solve::{
    aged_vertical_span, horizontal_miss, horizontal_span, predict, predict_bounded,
    rate_range_bound, unknown_rate_range, vertical_span, Prediction, Vertical,
};
use crate::standing::{defer, later_after, second_pass, suppressed_too_soon, LostBy};
use crate::state::{alert_push, AltRec, CaState, Cand};
use crate::types::{
    Alert, AlertLog, AltLost, CaConfig, CaTrack, CycleStats, EventLog, AF_ALT_UNKNOWN, AF_COAST,
    AF_GROUND_CLOSED, AF_IDENTITY_UNCONFIRMED, AF_ONE_GROUND, AF_RADAR_ONLY, AF_RATE_UNKNOWN,
    AF_SUPPRESSED, AF_UNCERTAIN, F_COAST, F_IDENTITY_UNCONFIRMED, F_R95_CLAMPED, F_RADAR_ONLY,
    F_SEP_INELIGIBLE, F_UNCERTAIN, F_UNSCANNED, MAX_ABS_ALT_FT, MAX_ABS_VRATE_FPM, NO_RANGE_END,
    ON_GROUND,
};
use crate::volume::{pair_minima_over, rvsm_vertical, Place, RVSM_SEPARATION_FT};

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
    add_count(&mut t.ahead_pairs, s.ahead_pairs, &mut overflowed);
    add_count(&mut t.ahead_stepped, s.ahead_stepped, &mut overflowed);
    add_count(&mut t.ahead_work, s.ahead_work, &mut overflowed);
    add_count(&mut t.not_looked_ahead, s.not_looked_ahead, &mut overflowed);
    add_count(&mut t.ground_excluded, s.ground_excluded, &mut overflowed);
    add_count(&mut t.beyond_reach, s.beyond_reach, &mut overflowed);
    add_count(
        &mut t.alt_unknown_pairs,
        s.alt_unknown_pairs,
        &mut overflowed,
    );
    add_count(&mut t.in_conflict, s.in_conflict, &mut overflowed);
    add_count(&mut t.suppressed, s.suppressed, &mut overflowed);
    add_count(&mut t.untracked_pairs, s.untracked_pairs, &mut overflowed);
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
    add_count(&mut t.ground_closed, s.ground_closed, &mut overflowed);
    add_count(&mut t.open_dropped, s.open_dropped, &mut overflowed);
    add_count(&mut t.open_evicted, s.open_evicted, &mut overflowed);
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
            o.flags &= !(F_R95_CLAMPED | F_UNSCANNED);
            let r = f64::from(o.r95_m);
            if !(r.is_finite() && (0.0..=cap).contains(&r)) {
                if r.is_finite() && r > cap {
                    above_cap += 1;
                }
                o.r95_m = cap as f32;
                o.flags |= F_R95_CLAMPED;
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
/// Whether the track of `addr` is here and the grid scan did not reach it this cycle.
fn unscanned(st: &CaState, addr: u32) -> bool {
    st.obs
        .binary_search_by_key(&addr, |o| o.addr)
        .ok()
        .and_then(|at| st.obs.get(at))
        .is_some_and(|o| o.flags & F_UNSCANNED != 0)
}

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

/// How long an alert is kept after its last cycle in conflict when one of its tracks is no longer
/// in the cycle, nanoseconds (OA-CA-076): 5 s, the hysteresis of the development configuration and
/// the one of the tests before the hold of 120 s. Avila Labs' own value.
pub const ABSENT_TRACK_HOLD_NS: i64 = 5_000_000_000;

pub(crate) fn pair_key(a: u32, b: u32) -> u64 {
    u64::from(a) << 32 | u64::from(b)
}

/// Where a track is: its position rounded to 1e-7 degree and its altitude, `None` if unknown.
fn place_of(o: &CaTrack) -> Place {
    (
        oa_ieee::round(o.lat_deg * 1.0e7) as i32,
        oa_ieee::round(o.lon_deg * 1.0e7) as i32,
        o.alt_ft.is_finite().then_some(f64::from(o.alt_ft)),
    )
}

/// The horizontal and vertical minima of a pair of tracks whose midpoint is `lat_e7`, `lon_e7`
/// (OA-CA-008): each the largest at each track's own position and altitude and at the midpoint and
/// mean altitude, the horizontal one at least 5 NM when either track is not eligible for less
/// (OA-CA-070). An unknown altitude is looked up as unknown.
fn pair_volume_minima(
    cfg: &CaConfig,
    a: &CaTrack,
    b: &CaTrack,
    lat_e7: i32,
    lon_e7: i32,
) -> (f64, f64) {
    let known = a.alt_ft.is_finite() && b.alt_ft.is_finite();
    let mid_alt = (f64::from(a.alt_ft) + f64::from(b.alt_ft)) / 2.0;
    let ineligible = (a.flags | b.flags) & F_SEP_INELIGIBLE != 0;
    let (h, v) = pair_minima_over(
        cfg,
        (lat_e7, lon_e7, known.then_some(mid_alt)),
        [place_of(a), place_of(b)],
        ineligible,
    );
    if !(a.no_rvsm || b.no_rvsm) {
        return (h, v);
    }
    let moved = pair_moved_ft(cfg.vrate_bound_fpm, (a, b));
    let highest = [
        f64::from(a.alt_ft) + moved[0],
        f64::from(b.alt_ft) + moved[1],
    ];
    (h, rvsm_vertical(v, true, highest))
}

/// The widest horizontal minimum of a pair anywhere (`widest_minima`): a track that is not eligible, or
/// will be out of range, lifts it to 5 NM. With it the widest vertical one of the volumes, or
/// [`RVSM_SEPARATION_FT`] where the pair can be held to that (`rvsm`).
fn widest_of_pair(st: &CaState, either_at_five: bool, rvsm: bool) -> (f64, f64) {
    let h_m = if either_at_five {
        st.h_max_m
    } else {
        st.h_eligible_m
    };
    let v_ft = if rvsm {
        oa_math::max_f64(st.v_max_ft, RVSM_SEPARATION_FT)
    } else {
        st.v_max_ft
    };
    (h_m, v_ft)
}

/// Whether the track is held at 5 NM now or will be in the look-ahead: not eligible, or out of range.
fn at_five(o: &CaTrack) -> bool {
    o.flags & F_SEP_INELIGIBLE != 0 || o.range_ends_ds != NO_RANGE_END
}

/// Midpoint of two longitudes, degrees, across the antimeridian.
pub(crate) fn mid_lon(a: f64, b: f64) -> f64 {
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
pub(crate) fn new_alert(addr_a: u32, addr_b: u32, t_ns: i64, p: &Prediction) -> Alert {
    Alert {
        addr_a,
        addr_b,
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
        later_ds: 0,
        area_shown: 0,
    }
}

/// What the evaluation of a pair saw, for the alert it opens or extends.
// A7.2: transient, size guard waived
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seen {
    pub(crate) t_ns: i64,
    pub(crate) p: Prediction,
    pub(crate) h_now_m: f64,
    pub(crate) h_eff_m: f64,
    pub(crate) v_eff_ft: f64,
    pub(crate) alt_ft: f64,
    pub(crate) lat_e7: i32,
    pub(crate) lon_e7: i32,
    pub(crate) flags: u16,
    pub(crate) ground_either: bool,
    /// What [`Alert::area_shown`] is after this cycle.
    pub(crate) area_shown: u32,
    pub(crate) by: LostBy,
}

/// A separation, metres, within which every point of the chart of a frame is inside its domain
/// (`aeqd` refuses a point at `rho > half` or `c >= PI - ANTIPODE_MARGIN_RAD`, `c = rho / r`;
/// `r` is at least `a sqrt(1 - e2)`, 6.356e6 m, so the domain's radius is at least 1.99e7 m). It
/// is not a limit on what is evaluated, only on when the vertical early-out may skip the
/// velocity conversions that could refuse a farther pair.
pub(crate) const CHART_HOLDS_M: f64 = 1.0e7;

/// True when a pair this far apart (the `h_now` of `evaluate`, the `rho` the chart tests) is
/// inside the chart of either frame, so the conversions of its velocities cannot refuse it.
pub(crate) fn chart_holds(h_now: f64) -> bool {
    h_now <= CHART_HOLDS_M
}

/// The prediction of a pair at `((x, y), (vx, vy))` relative to the first track, from the known
/// vertical part, or, when its altitudes are known and a rate is not, from the bound of the unknown
/// rate (OA-CA-064). `limits` are the horizontal and vertical effective limits.
/// How far the rate of each track of a pair, when it is known, may be from what the age of its
/// altitude has moved it, feet per minute (OA-CA-065): `CaTrack.bound_fpm` for a track of known
/// rate, nothing for one of unknown rate.
pub(crate) fn track_drift(tracks: (&CaTrack, &CaTrack)) -> (f64, f64) {
    let own = |t: &CaTrack| {
        if t.vrate_fpm.is_finite() {
            f64::from(t.bound_fpm)
        } else {
            0.0
        }
    };
    (own(tracks.0), own(tracks.1))
}

/// How far the altitude of a track of known rate may have moved, feet: its drift times the age of
/// its altitude (OA-CA-064), nothing for a track of unknown rate or a fresh altitude.
pub(crate) fn known_moved_ft(t: &CaTrack) -> f64 {
    if t.vrate_fpm.is_finite() {
        f64::from(t.bound_fpm) / 60.0 * f64::from(t.alt_age_ds) / 10.0
    } else {
        0.0
    }
}

/// How far above its altitude each track of a pair may be now for the age of that altitude, feet, as the
/// test of the loss takes it ([`rate_range_bound`]): `default_fpm` bounds a rate nothing is known of.
pub(crate) fn pair_moved_ft(default_fpm: f64, pair: (&CaTrack, &CaTrack)) -> [f64; 2] {
    let unknown = track_ranges(default_fpm, pair);
    [(pair.0, unknown.0), (pair.1, unknown.1)].map(|(t, (down, up))| {
        if t.vrate_fpm.is_finite() {
            known_moved_ft(t)
        } else {
            oa_math::max_f64(down.abs(), up.abs()) / 60.0 * f64::from(t.alt_age_ds) / 10.0
        }
    })
}

/// Whether the altitude of a track of known rate is aged for the pair test (OA-CA-065): the shell
/// gave a drift and the altitude is not fresh.
pub(crate) fn aged_known(t: &CaTrack) -> bool {
    t.vrate_fpm.is_finite() && t.bound_fpm != 0 && t.alt_age_ds != 0
}

/// The range of the vertical rate of each track of a pair while it is unknown, feet per minute
/// (OA-CA-065): see [`unknown_rate_range`].
pub(crate) fn track_ranges(
    default_fpm: f64,
    tracks: (&CaTrack, &CaTrack),
) -> ((f64, f64), (f64, f64)) {
    let own = |t: &CaTrack| {
        unknown_rate_range(
            default_fpm,
            t.bound_fpm,
            t.report_rate_q4,
            (t.tracker_rate_q4, t.tracker_half_q4),
        )
    };
    (own(tracks.0), own(tracks.1))
}

/// The vertical separation and rates of a pair of known altitudes when a rate is unknown or an
/// altitude is aged ([`rate_range_bound`]).
pub(crate) fn vertical_bound(
    st: &CaState,
    tracks: (&CaTrack, &CaTrack),
) -> Option<(f64, (f64, f64), f64)> {
    rate_range_bound(
        (tracks.0.alt_ft, tracks.1.alt_ft),
        (tracks.0.vrate_fpm, tracks.1.vrate_fpm),
        (tracks.0.alt_age_ds, tracks.1.alt_age_ds),
        track_ranges(st.cfg.vrate_bound_fpm, tracks),
        track_drift(tracks),
    )
}

pub(crate) fn predict_pair(
    st: &CaState,
    tracks: (&CaTrack, &CaTrack),
    rel: ((f64, f64), (f64, f64)),
    limits: (f64, f64),
    vert: Option<&Vertical>,
) -> Option<Prediction> {
    let ((x, y), (vx, vy)) = rel;
    let (h_eff, v_eff) = limits;
    let bound = vertical_bound(st, tracks);
    match (vert, bound) {
        (None, Some(vertical)) => {
            let hs = horizontal_span(x, y, vx, vy, h_eff, st.look_ahead_s)?;
            predict_bounded(
                &hs,
                horizontal_miss(x, y, vx, vy, st.look_ahead_s),
                vertical,
                v_eff,
                st.look_ahead_s,
            )
        }
        _ => predict(x, y, vx, vy, h_eff, vert, st.look_ahead_s),
    }
}

/// Whether the pair has no vertical interval of loss, so no conflict whatever the horizontal motion
/// is, and is clear of the chart (`h_now`, then `v_eff` the effective limit): with the vertical
/// part known, the vertical span of its rates is empty; for a pair of known rates, one of whose
/// altitudes is aged (OA-CA-064), the bounded span from the separation nearest level is empty.
/// Neither writes to `CycleStats` before `predict_pair`, so skipping is the same as finding no
/// conflict there.
fn vertically_clear(
    st: &CaState,
    tracks: (&CaTrack, &CaTrack),
    vert: Option<&Vertical>,
    (h_now, v_eff): (f64, f64),
) -> bool {
    if !chart_holds(h_now) {
        return false;
    }
    if let Some(z) = vert {
        return vertical_span(z.dz_ft, z.dvz_fps, v_eff, st.look_ahead_s).is_none();
    }
    if !(tracks.0.vrate_fpm.is_finite() && tracks.1.vrate_fpm.is_finite()) {
        return false;
    }
    let aged = vertical_bound(st, tracks);
    aged.is_some_and(|(dz, (lo, hi), moved)| {
        aged_vertical_span(dz, lo, hi, moved, v_eff, st.look_ahead_s).is_none()
    })
}

/// Exact geometry of one candidate pair, and the alert it opens or extends. False if the pair
/// could not be evaluated (a projection failed). `tall` is [`tall_band`] of the configuration.
fn evaluate(
    st: &mut CaState,
    (i, j): (usize, usize),
    tall: (f64, f64),
    t_ns: i64,
    stats: &mut CycleStats,
    inhibits: &mut Option<&mut InhibitTable>,
) -> bool {
    let (Some(oi), Some(oj), Some(slot)) = (
        st.obs.get(i).copied(),
        st.obs.get(j).copied(),
        st.frames.get(i).copied(),
    ) else {
        return false;
    };
    // The frame is a pure function of the track's position, so building it at its first use in
    // the cycle gives the value that building it for every track up front gave.
    let fi = slot.unwrap_or_else(|| frame_new(oi.lat_deg, oi.lon_deg));
    if slot.is_none() {
        if let Some(f) = st.frames.get_mut(i) {
            *f = Some(fi);
        }
    }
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
    let alt_known = oi.alt_ft.is_finite() && oj.alt_ft.is_finite();
    let mid_alt = (f64::from(oi.alt_ft) + f64::from(oj.alt_ft)) / 2.0;
    let lat_e7 = oa_ieee::round((oi.lat_deg + oj.lat_deg) / 2.0 * 1.0e7) as i32;
    let lon_e7 = oa_ieee::round(mid_lon(oi.lon_deg, oj.lon_deg) * 1.0e7) as i32;
    let present = pair_volume_minima(&st.cfg, &oi, &oj, lat_e7, lon_e7);
    let allowance = allowance_of([&oi, &oj]);
    let either = at_five(&oi) || at_five(&oj);
    let widest = widest_of_pair(st, either, rvsm_in_reach(st, (&oi, &oj)));
    let widest = widest_in_reach(st, (&oi, &oj), present.1, tall, widest);
    let mut flags = track_flags(&oi) | track_flags(&oj);
    let rate_known = oi.vrate_fpm.is_finite() && oj.vrate_fpm.is_finite();
    let vert =
        (alt_known && rate_known && !aged_known(&oi) && !aged_known(&oj)).then(|| Vertical {
            dz_ft: f64::from(oj.alt_ft) - f64::from(oi.alt_ft),
            dvz_fps: (f64::from(oj.vrate_fpm) - f64::from(oi.vrate_fpm)) / 60.0,
            v_eff_ft: widest.1 + allowance.1,
        });
    // A pair whose vertical loss interval is empty has no conflict whatever the horizontal motion
    // is: `predict` is `conflict_span` then more, `conflict_span` is `combine_spans` of the
    // horizontal span and the vertical one, and `combine_spans` returns `None` when
    // `vertical_span` of the same four values does (the horizontal span, a pure function, has no
    // effect on that). What is skipped is therefore only the two velocity conversions and
    // `predict`. The conversions can refuse the pair (`return false` below) only when a point is
    // outside the chart, which a separation within `CHART_HOLDS_M` rules out, so the skip is
    // taken only then: a pair the original would have failed is still failed. Nothing between
    // here and `predict` writes to `stats` when the vertical part is known.
    if vertically_clear(
        st,
        (&oi, &oj),
        vert.as_ref(),
        (h_now, widest.1 + allowance.1),
    ) {
        return true;
    }
    // The velocity of track `i` at its own frame's origin is a function of the track alone: the
    // same call on the same inputs, made once per cycle for the track instead of for each pair.
    let slot = st.origin_vel.get(i).copied().flatten();
    let origin_vel = slot.unwrap_or_else(|| {
        try_frame_from_true_velocity_at(
            &fi,
            0.0,
            0.0,
            f64::from(oi.vel_east_mps),
            f64::from(oi.vel_north_mps),
        )
    });
    if slot.is_none() {
        if let Some(v) = st.origin_vel.get_mut(i) {
            *v = Some(origin_vel);
        }
    }
    let (Some((vix, viy)), Some((vjx, vjy))) = (
        origin_vel,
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
    // A rate is as needed as an altitude: an unknown one (the track has none, or the aircraft is
    // maybe not level) makes the vertical part of the test unsafe to assume, so the pair is
    // tested horizontally only and flagged, as with an unknown altitude.
    if vert.is_none() {
        if alt_known {
            // A pair of known rates is here only for the age of an altitude (OA-CA-065): its rates
            // are not unknown.
            if !rate_known {
                flags |= AF_RATE_UNKNOWN;
                stats.rate_unknown_pairs += 1;
            }
        } else {
            flags |= AF_ALT_UNKNOWN;
            stats.alt_unknown_pairs += 1;
        }
    }
    let bounded = vertical_bound(st, (&oi, &oj)).is_some();
    let motion = Motion {
        frame: fi,
        second: (x, y),
        velocities: ((vix, viy), (vjx, vjy)),
        vrate_bound_fpm: st.cfg.vrate_bound_fpm,
    };
    let pair = Pair {
        st,
        tracks: [&oi, &oj],
        motion: &motion,
        vert: vert.as_ref(),
        allowance,
    };
    let (loss, widest, unlooked) = pair.loss_in_budget(present, widest, stats);
    let Some(loss) = loss else {
        unlooked.then(|| keep_for_later_place(st, oi.addr, oj.addr, t_ns));
        return true;
    };
    stats.in_conflict += 1;
    // Two aircraft the shell holds untracked (both on code 1200, neither with a plan) are not
    // between tracked targets: the pair raises no alert, opens none and extends none, and is
    // counted (OA-CA-078). An alert open from an earlier cycle is not extended and ends as one
    // whose pair left conflict does.
    if st.untracked.binary_search(&oi.addr).is_ok() && st.untracked.binary_search(&oj.addr).is_ok()
    {
        stats.untracked_pairs += 1;
        return true;
    }
    let mut seen = Seen {
        t_ns,
        p: loss.p,
        h_now_m: h_now,
        h_eff_m: loss.minima.0 + allowance.0,
        v_eff_ft: if vert.is_some() || bounded {
            loss.minima.1 + allowance.1
        } else {
            f64::NAN
        },
        alt_ft: if alt_known { mid_alt } else { f64::NAN },
        lat_e7,
        lon_e7,
        flags,
        ground_either: oi.ground == ON_GROUND || oj.ground == ON_GROUND,
        area_shown: 0,
        by: LostBy::of(&loss, present),
    };
    if let Some(table) = inhibits.as_deref_mut() {
        if control_suppressed(
            table,
            &pair,
            (loss, present, widest, unlooked),
            &mut seen,
            stats,
            CONTROL_LOOKUP_WORK_MAX,
        ) {
            stats.suppressed += 1;
            // Keep the condition and original alert instance in `st.open`; only current presentation
            // state changes. When suppression ends this same instance becomes visible again.
            seen.flags |= AF_SUPPRESSED;
        }
    }
    record(st, &oi, &oj, &seen, stats);
    true
}

/// True if the facility's controls hide the alert of the pair seen as `seen`, for its `loss` by the minima
/// `present` and `widest` of [`Pair::loss`], and `unlooked` when a later place was left out. In `seen` the alert's `area_shown` after this cycle is left; the
/// lookups' refusals (a `control_work_budget` under the lookup's worst case, which the cycle never gives), and dropped records are counted in `stats`.
fn control_suppressed(
    table: &mut InhibitTable,
    pair: &Pair<'_>,
    (loss, present, widest, unlooked): (Loss, (f64, f64), (f64, f64), bool),
    seen: &mut Seen,
    stats: &mut CycleStats,
    control_work_budget: u32,
) -> bool {
    let (st, [oi, oj]) = (pair.st, pair.tracks);
    let key = pair_key(oi.addr, oj.addr);
    // `open` is kept sorted by pair key (see `record`), so the alert of the pair is found by search:
    // a scan of every open alert for every pair in conflict was quadratic in a frame of conflicts.
    let existing = st
        .open
        .binary_search_by_key(&key, |a| pair_key(a.addr_a, a.addr_b))
        .ok()
        .and_then(|at| st.open.get(at));
    // Lost by the minima of now, and suppressed while those would not have shown it: as if it had no alert.
    let existing = existing.filter(|a| {
        if seen.by == LostBy::Now && suppressed_too_soon(table, a, st.before_ns, seen.t_ns) {
            seen.by = LostBy::NowAnew;
        }
        seen.by != LostBy::NowAnew
    });
    let alert_start_ns = existing.map_or(seen.t_ns, |a| a.start_ns);
    let overflow_before = oa_safety::inhibit::suppressed_overflow(table);
    // Known only when both altitudes are.
    let altitude = seen
        .alt_ft
        .is_finite()
        .then(|| oa_ieee::round(seen.alt_ft) as i32);
    let candidate = AlertCandidate {
        net: NetId::ConflictAlert,
        addr_a: oi.addr,
        addr_b: oj.addr,
        alert_start_ns,
        lat_e7: seen.lat_e7,
        lon_e7: seen.lon_e7,
        alt_ft: altitude,
        own: [oi, oj].map(|o| {
            let (lat_e7, lon_e7, alt_ft) = place_of(o);
            (lat_e7, lon_e7, alt_ft.map(|z| oa_ieee::round(z) as i32))
        }),
        now_ns: seen.t_ns,
        control_work_budget,
    };
    let mut area = inhibit_pair_holders(table, &candidate, &[]);
    let mut partly = false;
    if area.count > 0 {
        let [none, one] = pair.lesser_losses(present, widest, stats);
        let (places, n) = all_loss_places(pair.motion, [oi, oj], [Some(loss), none, one]);
        let places = places.get(..n).unwrap_or(&places);
        area = inhibit_pair_holders(table, &candidate, places.as_flattened());
        // An area over the pair now holds a loss that is now.
        partly = area.count == 0
            && (seen.p.now
                || places
                    .iter()
                    .any(|six| inhibit_pair_holders(table, &candidate, six).count > 0));
    }
    // A later place, not looked at, may be what the alert is shown for: no area hides it for want of that.
    if unlooked && existing.is_some_and(|a| a.flags & AF_SUPPRESSED == 0) {
        partly |= area.count > 0;
        area.count = 0;
    }
    let area_shown = existing.map_or(0, |a| a.area_shown);
    let (mut controlled, area_shown) = area_hides(area_shown, area.count > 0, partly, seen.t_ns);
    seen.area_shown = area_shown;
    if controlled {
        inhibit_log_pair(table, &candidate, &area);
    }
    match alert_control_suppress(table, &candidate) {
        Ok(controlled_by_pair_or_group) => controlled |= controlled_by_pair_or_group,
        Err(_) => {
            stats.control_lookup_refused += 1;
        }
    }
    let overflow_after = oa_safety::inhibit::suppressed_overflow(table);
    stats.suppressions_dropped = stats
        .suppressions_dropped
        .saturating_add(overflow_after.saturating_sub(overflow_before));
    controlled
}

/// A pair that entered conflict while the open table was full, with what its evaluation saw: it
/// waits for [`second_pass`], without being evaluated again.
// A7.2: transient scratch of one cycle, size guard waived
#[derive(Clone, Copy, Debug)]
pub(crate) struct Deferred {
    pub(crate) addr_a: u32,
    pub(crate) addr_b: u32,
    pub(crate) seen: Seen,
}

/// Opens the alert of a pair in conflict or extends the one open. A pair entering conflict while
/// the table is full waits for the second pass of the cycle ([`second_pass`]); it is dropped and
/// counted here only when the room it waits in is itself full (OA-CA-076).
fn record(st: &mut CaState, oi: &CaTrack, oj: &CaTrack, s: &Seen, stats: &mut CycleStats) {
    let key = pair_key(oi.addr, oj.addr);
    match st
        .open
        .binary_search_by_key(&key, |a| pair_key(a.addr_a, a.addr_b))
    {
        Ok(at) if s.by != LostBy::NowAnew => extend_alert(st, at, s),
        found => {
            let p = found.unwrap_or_else(|p| p);
            if found.is_ok() || st.open.len() >= st.cfg.max_open {
                let d = Deferred {
                    addr_a: oi.addr,
                    addr_b: oj.addr,
                    seen: *s,
                };
                defer(st, d, stats);
                return;
            }
            st.open.insert(p, new_alert(oi.addr, oj.addr, s.t_ns, &s.p));
            stats.opened += 1;
            extend_alert(st, p, s);
        }
    }
}

/// Takes one cycle in conflict into the open alert at `at`.
pub(crate) fn extend_alert(st: &mut CaState, at: usize, s: &Seen) {
    let Some(a) = st.open.get_mut(at) else {
        return;
    };
    a.later_ds = later_after(a, s.by, s.t_ns);
    a.end_ns = s.t_ns;
    a.ticks_conflict = a.ticks_conflict.saturating_add(1);
    if s.p.now {
        a.ticks_current = a.ticks_current.saturating_add(1);
    }
    a.flags = (a.flags & !AF_SUPPRESSED) | s.flags;
    a.area_shown = s.area_shown;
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

/// [`keep_alive`] for a pair not in conflict by the minima of now, a later place of which was not looked at.
fn keep_for_later_place(st: &mut CaState, a: u32, b: u32, t_ns: i64) {
    if let Ok(p) = st
        .open
        .binary_search_by_key(&pair_key(a, b), |x| pair_key(x.addr_a, x.addr_b))
    {
        if let Some(o) = st.open.get_mut(p) {
            o.later_ds = later_after(o, LostBy::Later, t_ns);
        }
    }
    keep_alive(st, a, b, t_ns);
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
                        flags: o.flags & !F_R95_CLAMPED,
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
        .saturating_add(s.not_looked_ahead)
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
    ca_cycle_inner(st, t_ns, rows, alerts, events, net, Some(inhibits))
}

pub(crate) fn ca_cycle_inner(
    st: &mut CaState,
    t_ns: i64,
    rows: &[CaTrack],
    alerts: &mut AlertLog,
    events: &mut EventLog,
    net: &mut StateTable,
    inhibits: Option<&mut InhibitTable>,
) -> CycleOut {
    let out = ca_cycle_body(st, t_ns, rows, alerts, events, net, inhibits);
    // The shell's list of untracked aircraft is for the cycle it was given before, refused or not.
    st.untracked.clear();
    out
}

fn ca_cycle_body(
    st: &mut CaState,
    t_ns: i64,
    rows: &[CaTrack],
    alerts: &mut AlertLog,
    events: &mut EventLog,
    net: &mut StateTable,
    mut inhibits: Option<&mut InhibitTable>,
) -> CycleOut {
    let mut stats = CycleStats::default();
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
    st.before_ns = core::mem::replace(&mut st.last_ns, t_ns);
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
    // Frames are made when a pair of the track is evaluated (see `evaluate`).
    st.frames.clear();
    st.frames.resize(st.obs.len(), None);
    st.origin_vel.clear();
    st.origin_vel.resize(st.obs.len(), None);
    st.cands.clear();
    st.deferred.clear();
    grid_scan(st, &mut stats);
    advance_rotation(st, &stats);
    let n_eval = st.cands.len().min(st.cfg.eval_budget);
    sort_for_evaluation(st, n_eval);
    let tall = tall_band(&st.cfg);
    for k in 0..n_eval {
        let Some(c) = st.cands.get(k).copied() else {
            break;
        };
        if evaluate(
            st,
            (c.i as usize, c.j as usize),
            tall,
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
        // The tracks the scan did not reach carry `F_UNSCANNED`.
        for p in 0..st.open.len() {
            let Some(e) = st.open.get(p).map(|o| (o.addr_a, o.addr_b)) else {
                break;
            };
            if unscanned(st, e.0) || unscanned(st, e.1) {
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
    second_pass(st, &mut stats, alerts);
    alt_lost(st, t_ns, events, &mut stats);
    let hyst = st.cfg.hysteresis_ns;
    let observed_tracks = &st.obs;
    st.open.retain_mut(|open| {
        let is_ground_reported = ground_reported(observed_tracks, open.addr_a)
            || ground_reported(observed_tracks, open.addr_b);
        if is_ground_reported {
            open.end_ns = t_ns;
            open.flags |= AF_GROUND_CLOSED;
            stats.ground_closed += 1;
        }
        // A pair with a track that is gone is not out of conflict, it is unwatched: it keeps the hold
        // only as far as `ABSENT_TRACK_HOLD_NS`, so a long hold never keeps an alert for an aircraft
        // that is no longer there (OA-CA-076).
        let gone = observed_tracks
            .binary_search_by_key(&open.addr_a, |track| track.addr)
            .is_err()
            || observed_tracks
                .binary_search_by_key(&open.addr_b, |track| track.addr)
                .is_err();
        let limit = if gone {
            hyst.min(ABSENT_TRACK_HOLD_NS)
        } else {
            hyst
        };
        if is_ground_reported || t_ns.saturating_sub(open.end_ns) >= limit {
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
/// limit: the flat separation less the widest limit this pair can have (the largest of the
/// volumes, at least 5 NM where either track is or will be ineligible and a minimum below it exists, plus
/// both 95 % radii), over the sum of the two ground speeds, the speeds an unknown speed taken as
/// the configured maximum. The limit is an upper bound on what the pair is given, so the time
/// stays a lower bound. Zero for a pair inside the limit now; infinite for a pair with no speed
/// that is outside it. The flat separation is itself approximate (the exact test is the
/// evaluation's), so this only orders the pairs: it never decides one.
fn time_to_reach(st: &CaState, c: &Cand) -> f64 {
    let (i, j) = (c.i as usize, c.j as usize);
    let speed = |k: usize| st.speed.get(k).copied().unwrap_or(st.cfg.max_speed_mps);
    let radius = |k: usize| {
        st.obs
            .get(k)
            .map_or(st.cfg.r95_cap_m, |o| f64::from(o.r95_m))
    };
    let held = |k: usize| st.obs.get(k).is_some_and(at_five);
    let (limit, _) = widest_of_pair(st, held(i) || held(j), false);
    let wide = limit + radius(i) + radius(j);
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
///
/// `time_to_reach` reads only `st.speed`, `st.obs`, `st.cfg` and the two widest limits, none of which the
/// sort changes, so it is computed once per candidate (the key table is cleared at the start of
/// each use and left holding the sorted keys after it). The order is total (`Cand` has distinct
/// `(i, j)` per candidate), so any correct sort gives the one result. A cycle with more
/// candidates than the key table holds sorts by the comparator that recomputes the key.
/// After a cycle that dropped candidates, starts the next one's unbacked pairs at the first pair
/// after the last unbacked one this cycle kept, so that every unbacked pair is taken within
/// `ceil(pairs / room)` cycles (OA-CA-073). A cycle that dropped none leaves the cursor.
fn advance_rotation(st: &mut CaState, stats: &CycleStats) {
    if stats.candidates_dropped == 0 {
        return;
    }
    let last = st.cands.iter().map(|c| c.rank).filter(|r| *r > 0).max();
    if let Some(last) = last {
        st.rot = st.rot.wrapping_add(last);
    }
}

fn sort_for_evaluation(st: &mut CaState, n_eval: usize) {
    let mut cands = core::mem::take(&mut st.cands);
    let mut keyed = core::mem::take(&mut st.sort_keys);
    if cands.len() <= st.sort_keys_max {
        keyed.clear();
        keyed.extend(cands.iter().map(|c| (time_to_reach(st, c), *c)));
        order_first(&mut keyed, n_eval, |a, b| {
            oa_math::cmp_canon_f64(a.0, b.0).then_with(|| a.1.cmp(&b.1))
        });
        cands.clear();
        cands.extend(keyed.iter().map(|k| k.1));
    } else {
        order_first(&mut cands, n_eval, |a, b| {
            oa_math::cmp_canon_f64(time_to_reach(st, a), time_to_reach(st, b))
                .then_with(|| a.cmp(b))
        });
    }
    st.sort_keys = keyed;
    st.cands = cands;
}

/// Puts the `n` least items of `items` under the total order `cmp` first, in order. The rest are
/// left in no order: the cycle evaluates the first `n_eval` candidates in order and gives each of
/// the others only `keep_pair`, which acts on that pair's own open alert alone and the same way
/// whatever came before it, so their order is not used. With `n` at or above the length every
/// item is sorted.
pub(crate) fn order_first<T>(
    items: &mut [T],
    n: usize,
    mut cmp: impl FnMut(&T, &T) -> core::cmp::Ordering,
) {
    if n == 0 {
        return;
    }
    if n < items.len() {
        // `cmp` is total, so the `n` least items are one set whichever way they are found.
        items.select_nth_unstable_by(n - 1, &mut cmp);
        if let Some(head) = items.get_mut(..n) {
            head.sort_unstable_by(&mut cmp);
        }
    } else {
        items.sort_unstable_by(&mut cmp);
    }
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
            ground_closed: 4,
            rows_lost_upstream: 2,
            ..CycleStats::default()
        };
        let cycle = CycleStats {
            cycles: 1,
            opened: 2,
            ground_closed: 2,
            rows_lost_upstream: 3,
            ..CycleStats::default()
        };
        let expected_ground_closed = totals.ground_closed + cycle.ground_closed;

        add(&mut totals, &cycle);

        assert_eq!(totals.cycles, 13);
        assert_eq!(totals.opened, 7);
        assert_eq!(totals.ground_closed, expected_ground_closed);
        assert_eq!(totals.rows_lost_upstream, 5);
        assert!(!totals.count_overflow);
    }

    // REQ: OA-CA-011
    #[test]
    fn lifetime_cycle_stats_saturate_and_report_incomplete_on_overflow() {
        let mut totals = CycleStats {
            cycles: u64::MAX,
            rows_bad: u64::MAX,
            ground_closed: u64::MAX,
            rows_lost_upstream: u64::MAX,
            ..CycleStats::default()
        };
        let cycle = CycleStats {
            cycles: 1,
            rows_bad: 1,
            ground_closed: 1,
            rows_lost_upstream: 1,
            ..CycleStats::default()
        };

        add(&mut totals, &cycle);

        assert_eq!(totals.cycles, u64::MAX);
        assert_eq!(totals.rows_bad, u64::MAX);
        assert_eq!(totals.ground_closed, u64::MAX);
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod control_tests {
    use super::{control_suppressed, Seen};
    use crate::ahead::{Loss, Pair};
    use crate::area_hide::Motion;
    use crate::ca_new;
    use crate::solve::Prediction;
    use crate::standing::LostBy;
    use crate::types::{Area, CaConfig, CaTrack, CycleStats, Volume, AIRBORNE, MAX_VOLUMES};
    use oa_safety::inhibit::{inhibits_new, CONTROL_LOOKUP_WORK_MAX};

    fn config() -> CaConfig {
        let volume = Volume {
            area: Area::Box {
                lat_min_e7: -1,
                lat_max_e7: 1,
                lon_min_e7: -1,
                lon_max_e7: 1,
            },
            alt_lo_ft: -100_000,
            alt_hi_ft: 100_000,
            h_m: 5_000.0,
            v_ft: 300.0,
        };
        CaConfig {
            max_tracks: 4,
            max_open: 3,
            max_candidates: 5,
            look_ahead_ns: 120_000_000_000,
            hysteresis_ns: 5_000_000_000,
            vrate_bound_fpm: 8_000.0,
            work_budget: 100_000,
            eval_budget: 10_000,
            max_speed_mps: 700.0,
            r95_cap_m: 20_000.0,
            grid_band_m: 10_000.0,
            default_volume: volume,
            volumes: [volume; MAX_VOLUMES],
            n_volumes: 0,
            development_settings: false,
        }
    }

    fn seen() -> Seen {
        Seen {
            t_ns: 5,
            p: Prediction {
                ttl_s: 0.0,
                now: true,
                h_miss_m: 0.0,
                v_miss_ft: f64::NAN,
            },
            h_now_m: 0.0,
            h_eff_m: 0.0,
            v_eff_ft: f64::NAN,
            alt_ft: 9_000.0,
            lat_e7: 0,
            lon_e7: 0,
            flags: 0,
            ground_either: false,
            area_shown: 0,
            by: LostBy::Now,
        }
    }

    fn track(addr: u32) -> CaTrack {
        CaTrack {
            lat_deg: 0.0,
            lon_deg: 0.0,
            addr,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            r95_m: 0.0,
            alt_ft: 9_000.0,
            vrate_fpm: 0.0,
            flags: 0,
            ground: AIRBORNE,
            ..CaTrack::BARE
        }
    }

    // REQ: OA-CA-011
    #[test]
    fn a_lookup_budget_below_the_worst_case_is_refused_and_counted_once_each_time() {
        let st = ca_new(&config()).unwrap();
        let mut table = inhibits_new();
        let (a, b) = (track(1), track(2));
        let motion = Motion {
            frame: oa_geo::aeqd::frame_new(0.0, 0.0),
            second: (0.0, 0.0),
            velocities: ((0.0, 0.0), (0.0, 0.0)),
            vrate_bound_fpm: 8_000.0,
        };
        let pair = Pair {
            st: &st,
            tracks: [&a, &b],
            motion: &motion,
            vert: None,
            allowance: (0.0, 0.0),
        };
        let minima = (5_000.0, 300.0);
        let loss = Loss {
            p: seen().p,
            minima,
            present_loss_s: None,
        };
        let mut stats = CycleStats {
            control_lookup_refused: 5,
            ..CycleStats::default()
        };
        for (budget, refused) in [
            (CONTROL_LOOKUP_WORK_MAX - 1, 6),
            (0, 7),
            (CONTROL_LOOKUP_WORK_MAX, 7),
            (u32::MAX, 7),
        ] {
            let controlled = control_suppressed(
                &mut table,
                &pair,
                (loss, minima, minima, false),
                &mut seen(),
                &mut stats,
                budget,
            );
            assert!(!controlled, "{budget}");
            assert_eq!(stats.control_lookup_refused, refused, "{budget}");
        }
    }
}

/// Stage timing of one cycle at 10,000 tracks, for the lane's release run: the report is written
/// to a file in the temp directory, which the oa-msaw timing test prints with its own; a debug run
/// does nothing.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod stage_timing_tests {
    use super::*;
    use crate::cycle_equiv::{config, track, Lcg};
    use crate::{alert_log_clear, alert_log_new, ca_new, event_log_clear, event_log_new};
    use oa_safety::net::state_table_new;
    use std::time::Instant;

    const S: i64 = 1_000_000_000;

    #[test]
    #[ignore = "timing harness, run in release"]
    fn stage_timing_of_one_cycle_at_ten_thousand_tracks() {
        if cfg!(debug_assertions) {
            return;
        }
        let n = 10_000usize;
        let mut report = String::from("STAGE TIMING (ms)\n");
        for (name, hub) in [("spread", 1usize), ("hubs100", 100)] {
            let mut g = Lcg(99);
            let mut c = config();
            c.max_tracks = n;
            c.max_open = 4_096;
            c.max_candidates = 1 << 22;
            c.eval_budget = 1 << 22;
            c.work_budget = u64::MAX / 2;
            let mut rows = Vec::new();
            for h in 0..n.div_ceil(hub) {
                let (hl, ho) = (g.range(25.0, 48.0), g.range(-120.0, -70.0));
                for _ in 0..hub.min(n - h * hub) {
                    let (dy, dx) = if hub > 1 {
                        (g.range(-0.2, 0.2), g.range(-0.25, 0.25))
                    } else {
                        (0.0, 0.0)
                    };
                    let k = rows.len() as u32 + 1;
                    rows.push(track(&mut g, hl + dy, ho + dx, k, true));
                }
            }
            for rep in 0..4u32 {
                let mut st = ca_new(&c).unwrap();
                let mut alerts = alert_log_new(4_096).unwrap();
                let mut events = event_log_new(4_096).unwrap();
                let mut net = state_table_new(10 * S, S).unwrap();
                ca_cycle(&mut st, 10 * S, &rows, &mut alerts, &mut events, &mut net);
                alert_log_clear(&mut alerts);
                event_log_clear(&mut events);
                let t_ns = 15 * S;
                let mut stats = CycleStats::default();
                st.started = true;
                st.last_ns = t_ns;
                let t0 = Instant::now();
                load(&mut st, &rows, &mut stats);
                let t1 = Instant::now();
                grid_build(&mut st);
                let t2 = Instant::now();
                st.frames.clear();
                st.frames.resize(st.obs.len(), None);
                st.origin_vel.clear();
                st.origin_vel.resize(st.obs.len(), None);
                st.cands.clear();
                grid_scan(&mut st, &mut stats);
                let t3 = Instant::now();
                let n_eval = st.cands.len().min(st.cfg.eval_budget);
                sort_for_evaluation(&mut st, n_eval);
                let t4 = Instant::now();
                let mut inhibits = None;
                let tall = tall_band(&st.cfg);
                for k in 0..n_eval {
                    let Some(cand) = st.cands.get(k).copied() else {
                        break;
                    };
                    evaluate(
                        &mut st,
                        (cand.i as usize, cand.j as usize),
                        tall,
                        t_ns,
                        &mut stats,
                        &mut inhibits,
                    );
                }
                let t5 = Instant::now();
                alert_log_clear(&mut alerts);
                event_log_clear(&mut events);
                let u0 = Instant::now();
                let out = ca_cycle(&mut st, 20 * S, &rows, &mut alerts, &mut events, &mut net);
                let whole = u0.elapsed();
                let ms = |a: Instant, b: Instant| b.duration_since(a).as_secs_f64() * 1e3;
                report.push_str(&format!(
                    "{name} rep{rep} cands={} load {:.3} grid_build {:.3} grid_scan {:.3} sort {:.3} evaluate {:.3} whole_cycle {:.3}\n",
                    stats.candidates,
                    ms(t0, t1),
                    ms(t1, t2),
                    ms(t2, t3),
                    ms(t3, t4),
                    ms(t4, t5),
                    whole.as_secs_f64() * 1e3
                ));
                let _ = out;
            }
        }
        std::fs::write(std::env::temp_dir().join("oa_ca_stage_report.txt"), report).unwrap();
    }
}

#[cfg(test)]
mod moved_tests {
    use super::{aged_known, known_moved_ft, track_drift};
    use crate::types::{CaTrack, AIRBORNE};

    fn track(vrate_fpm: f32, bound_fpm: u16, alt_age_ds: u16) -> CaTrack {
        CaTrack {
            lat_deg: 0.0,
            lon_deg: 0.0,
            addr: 0,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            r95_m: 0.0,
            alt_ft: 0.0,
            vrate_fpm,
            flags: 0,
            ground: AIRBORNE,
            alt_age_ds,
            bound_fpm,
            ..CaTrack::BARE
        }
    }

    // REQ: OA-CA-064
    #[test]
    fn the_altitude_of_a_known_rate_moves_its_drift_times_its_age_and_no_other_does() {
        // 600 ft/min is 10 ft/s, so 5 s (50 tenths) is 50 ft and 10 s is 100 ft, a tenth is 1 ft.
        assert_eq!(known_moved_ft(&track(0.0, 600, 50)), 50.0);
        assert_eq!(known_moved_ft(&track(-300.0, 600, 100)), 100.0);
        assert_eq!(known_moved_ft(&track(0.0, 600, 1)), 1.0);
        assert_eq!(known_moved_ft(&track(0.0, 1_200, 7)), 14.0);
        // No drift, no age, or an unknown rate (its own bound is not a drift) moves nothing.
        assert_eq!(known_moved_ft(&track(0.0, 0, 100)), 0.0);
        assert_eq!(known_moved_ft(&track(0.0, 600, 0)), 0.0);
        assert_eq!(known_moved_ft(&track(f32::NAN, 600, 100)), 0.0);
        // The pair test ages exactly the tracks with a rate, a drift and an age.
        assert!(aged_known(&track(0.0, 600, 1)));
        assert!(!aged_known(&track(0.0, 0, 1)));
        assert!(!aged_known(&track(0.0, 600, 0)));
        assert!(!aged_known(&track(f32::NAN, 600, 1)));
        assert_eq!(
            track_drift((&track(0.0, 600, 1), &track(f32::NAN, 700, 1))),
            (600.0, 0.0)
        );
        assert_eq!(
            track_drift((&track(f32::NAN, 600, 1), &track(5.0, 700, 1))),
            (0.0, 700.0)
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod coverage_tests {
    use super::{
        add, ca_cycle, ca_finish, count_bad_row_reasons, net_report_of, net_report_with_radius_cap,
        row_ok,
    };
    use crate::types::{Area, CaConfig, CaTrack, CycleStats, Volume, AIRBORNE, MAX_VOLUMES};
    use crate::{alert_log_new, ca_new, ca_totals, event_log_new};
    use oa_safety::net::{state_report, state_table_new, NetId, NetReport, Reason};

    const S: i64 = 1_000_000_000;

    fn config() -> CaConfig {
        let volume = Volume {
            area: Area::Box {
                lat_min_e7: -900_000_000,
                lat_max_e7: 900_000_000,
                lon_min_e7: -1_800_000_000,
                lon_max_e7: 1_800_000_000,
            },
            alt_lo_ft: -100_000,
            alt_hi_ft: 100_000,
            h_m: 5_000.0,
            v_ft: 300.0,
        };
        CaConfig {
            max_tracks: 4,
            max_open: 3,
            max_candidates: 5,
            look_ahead_ns: 120 * S,
            hysteresis_ns: 5 * S,
            work_budget: 100_000,
            eval_budget: 10_000,
            max_speed_mps: 700.0,
            r95_cap_m: 20_000.0,
            grid_band_m: 10_000.0,
            default_volume: volume,
            volumes: [volume; MAX_VOLUMES],
            n_volumes: 0,
            vrate_bound_fpm: 8_000.0,
            development_settings: false,
        }
    }

    fn track(addr: u32, lon_deg: f64) -> CaTrack {
        CaTrack {
            lat_deg: 0.0,
            lon_deg,
            addr,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            r95_m: 0.0,
            alt_ft: 9_000.0,
            vrate_fpm: 0.0,
            flags: 0,
            ground: AIRBORNE,
            ..CaTrack::BARE
        }
    }

    // Derivation: the lifetime flag is the OR of the two flags, so a total that already overflowed
    // stays overflowed when a clean cycle is added to it.
    // REQ: OA-CA-011
    #[test]
    fn a_total_that_overflowed_stays_overflowed_when_a_clean_cycle_is_added() {
        let mut totals = CycleStats {
            count_overflow: true,
            ..CycleStats::default()
        };
        add(&mut totals, &CycleStats::default());
        assert!(totals.count_overflow);
        assert_eq!(totals.cycles, 0);
    }

    // Derivation: a longitude, a vertical rate or a velocity component that is infinite or NaN
    // fails its own predicate alone: the row is refused and one reason counter is raised (a NaN
    // component counts as a bad component and not as a bad speed; a NaN rate is accepted as an
    // unknown rate and an infinite one is refused).
    // REQ: OA-CA-011
    #[test]
    fn a_row_with_a_non_finite_longitude_component_or_rate_is_refused_with_its_own_reason() {
        let c = config();
        let reasons = |o: &CaTrack| {
            let mut s = CycleStats::default();
            count_bad_row_reasons(&c, o, &mut s);
            (
                s.rows_bad_lat,
                s.rows_bad_lon,
                s.rows_bad_velocity_component,
                s.rows_bad_speed,
                s.rows_bad_altitude,
                s.rows_bad_vrate,
            )
        };
        let mut o = track(1, 0.0);
        assert!(row_ok(&c, &o));
        assert_eq!(reasons(&o), (0, 0, 0, 0, 0, 0));
        o.lon_deg = f64::INFINITY;
        assert!(!row_ok(&c, &o));
        assert_eq!(reasons(&o), (0, 1, 0, 0, 0, 0));
        let mut o = track(1, 0.0);
        o.vel_north_mps = f32::NAN;
        assert!(!row_ok(&c, &o));
        assert_eq!(reasons(&o), (0, 0, 1, 0, 0, 0));
        let mut o = track(1, 0.0);
        o.vrate_fpm = f32::INFINITY;
        assert!(!row_ok(&c, &o));
        assert_eq!(reasons(&o), (0, 0, 0, 0, 0, 1));
        o.vrate_fpm = f32::NAN;
        assert!(row_ok(&c, &o));
    }

    // Derivation: a dropped suppression record is reported first, with the dropped count and the
    // refused lookups added; a radius cap is the only shortfall only when no duplicate and no
    // high-latitude row was left out as well, otherwise the generic input reason is given, with the
    // count of every input shortfall.
    // REQ: OA-CA-011
    #[test]
    fn the_report_names_a_full_suppression_log_and_a_radius_cap_only_when_it_is_alone() {
        let full = CycleStats {
            suppressions_dropped: 2,
            control_lookup_refused: 3,
            ..CycleStats::default()
        };
        assert_eq!(
            net_report_of(&full),
            NetReport::Degraded {
                reason: Reason::SuppressionLogFull,
                area: oa_safety::net::Area::Whole,
                count: 5,
            }
        );
        let capped = CycleStats {
            r95_clamped: 1,
            ..CycleStats::default()
        };
        let report = |reason, count| NetReport::Degraded {
            reason,
            area: oa_safety::net::Area::Whole,
            count,
        };
        assert_eq!(
            net_report_with_radius_cap(&capped, 1),
            report(Reason::RadiusCapped, 1)
        );
        for s in [
            CycleStats {
                rows_duplicate: 1,
                ..capped
            },
            CycleStats {
                rows_high_lat: 1,
                ..capped
            },
        ] {
            assert_eq!(
                net_report_with_radius_cap(&s, 1),
                report(Reason::InputMissing, 2)
            );
        }
    }

    // Derivation: two aircraft at the same height 1 km apart are in conflict, so one alert is open
    // after the cycle. The log holds none, so the finish drops it and degrades the net; the net's
    // slot already holds an unavailable report at a later time, which the earlier degraded report
    // cannot replace, so the table refuses it and the refusal is counted once in the totals.
    // REQ: OA-CA-014
    #[test]
    fn a_finish_report_the_net_refuses_is_counted() {
        let mut st = ca_new(&config()).unwrap();
        let mut alerts = alert_log_new(0).unwrap();
        let mut events = event_log_new(4).unwrap();
        let mut net = state_table_new(10 * S, S).unwrap();
        let rows = [track(1, 0.0), track(2, 0.009)];
        ca_cycle(&mut st, 5 * S, &rows, &mut alerts, &mut events, &mut net);
        assert_eq!(st.open.len(), 1);
        let later = NetReport::Unavailable {
            reason: Reason::InputMissing,
        };
        state_report(&mut net, NetId::ConflictAlert, later, 100 * S, 100 * S).unwrap();
        assert_eq!(ca_finish(&mut st, &mut alerts, &mut net), 1);
        let totals = ca_totals(&st);
        assert_eq!(totals.closed, 1);
        assert_eq!(totals.alerts_dropped, 1);
        assert_eq!(totals.finish_dropped, 1);
        assert_eq!(totals.net_refused, 1);
        assert!(!totals.count_overflow);
    }
}
