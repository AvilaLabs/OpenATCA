//! Runs the session's conflict alert on the fused tracks of a recorded incident and reports what
//! it would have shown around the event: the first alert of the pair, the alerts of other pairs
//! in the same minutes, and whether the tracks held both aircraft. Shell (B1, B3). Aggregates and
//! timings only; no row of the file is quoted.
//!
//! The configuration is the session's (`regional_ca_config` on the offline scale profile, whose
//! track table holds a recorded hour's traffic: look-ahead, hysteresis, budgets and limits) with the one volume's minima replaced by the terminal minima
//! of `docs/M5_DESIGN.md` (JO 7110.65 section 5-5-4, 3 NM, and section 4-5-1, 1,000 ft), which the
//! session's own development volume (1,300 m, 300 ft) is not. The tracks are given to conflict
//! alert once a second, as the session gives them at its cutoffs, the latest row of each track
//! within the second, with the flags and the radius the session derives from a row. The ground
//! state is unknown (a recording holds no surface information), as it is for a session that has
//! no ground transitions.

use crate::incident_msaw::{
    msaw_open, msaw_track_of, AltClock, MsawOptions, MsawSummary, OwnRates,
};
use crate::reader::NM_M;
use crate::truth::{dist_m, Point, Truth, NS};
use oa_ca::{
    alert_log_clear, alert_log_new, ca_cycle, ca_finish, ca_new, ca_open, ca_totals,
    event_log_clear, event_log_new, Alert, CaConfig, CaTrack, CycleStats, F_COAST,
    F_IDENTITY_UNCONFIRMED, F_UNCERTAIN, GROUND_UNKNOWN,
};
use oa_regional_session::runtime::RegionalRunProfile;
use oa_regional_session::surveillance::{ca_alert_shown, regional_ca_config, tracker_rate_range};
use oa_track::params::RATE_KNOWN_MAX_STD_FPS;
use oa_track::{
    r95_m_of, TrackOutput, O_COAST, O_HAS_ALT, O_IDENTITY_UNCONFIRMED, O_TICK, O_UNCERTAIN,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// Terminal horizontal minimum, nautical miles (`docs/M5_DESIGN.md`, JO 7110.65 5-5-4).
pub const TERMINAL_H_NM: f64 = 3.0;
/// Vertical minimum, feet (`docs/M5_DESIGN.md`, JO 7110.65 4-5-1).
pub const TERMINAL_V_FT: f64 = 1000.0;
/// A track holds an aircraft when it is within this of the aircraft's ADS-B position, metres
/// (one nautical mile), and within [`HOLD_ALT_FT`] when both have an altitude.
pub const HOLD_RADIUS_M: f64 = NM_M;
/// Feet.
pub const HOLD_ALT_FT: f64 = 1000.0;

/// What a replay is told. A7.2: cold, one per run.
#[derive(Debug, Clone, Copy)]
pub struct Params {
    /// Horizontal and vertical minima of the one volume, metres and feet.
    pub h_m: f64,
    pub v_ft: f64,
    /// The event, Unix ns.
    pub event_ns: i64,
    /// Alerts are counted in the minutes within this of the event, ns.
    pub window_ns: i64,
    /// The two aircraft of the event (addresses), when they are known.
    pub pair: Option<(u32, u32)>,
    /// One aircraft of the event when there is no pair (an accident of one aircraft).
    pub subject: Option<u32>,
    /// Where the event was, degrees (latitude, longitude), for the figures of the traffic near it.
    pub event_pos: Option<(f64, f64)>,
}

/// The conflict-alert configuration of a replay: the session's, with the minima of `params`.
pub fn ca_config(h_m: f64, v_ft: f64) -> CaConfig {
    let mut config = regional_ca_config(RegionalRunProfile::scale_tracks().surveillance, None);
    config.default_volume.h_m = h_m;
    config.default_volume.v_ft = v_ft;
    config
}

/// One alert episode of one pair. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlertRec {
    pub addr_a: u32,
    pub addr_b: u32,
    pub start_ns: i64,
    pub end_ns: i64,
    pub ttl_first_s: f32,
    pub min_h_miss_m: f32,
    pub min_v_miss_ft: f32,
    /// Horizontal separation at the peak cycle, metres, and the mean altitude then, feet (NaN
    /// when either is unknown).
    pub h_now_peak_m: f32,
    pub alt_ft: f32,
    pub h_eff_m: f32,
    pub v_eff_ft: f32,
    pub h_miss_peak_m: f32,
    /// Midpoint of the two tracks at the peak cycle, 1e-7 degree.
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// At the first cycle of the episode: the diagnostic flags, the horizontal separation of the
    /// two tracks, metres, the vertical separation, feet (NaN when either altitude is unknown),
    /// and the two altitudes, feet (NaN when unknown), in address order.
    pub start_flags: u16,
    pub start_h_m: f32,
    pub start_v_ft: f32,
    pub start_alt_ft: [f32; 2],
    pub flags: u16,
}

/// Whether the tracks held the aircraft of the pair, over the seconds of the window in which
/// the ADS-B reports give both a position. Plain data (A1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    pub seconds: u64,
    pub a: u64,
    pub b: u64,
    pub both: u64,
    /// Seconds a track carried the aircraft's own address (an ADS-B-fed track).
    pub own_a: u64,
    pub own_b: u64,
    /// The second at the event: its truth known, and whether each aircraft was held.
    pub at_event: Option<(bool, bool)>,
}

/// What a replay found. A7.2: cold, one per run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Analysis {
    pub cycles: u64,
    pub tracks_max: usize,
    pub open_max_in_window: usize,
    /// Pairs and rows the conflict alert's budgets left undone, rows it refused, alerts lost to
    /// a full log; all must be zero for the counts below to be the whole.
    pub work_short: u64,
    pub input_short: u64,
    pub log_overflow: u64,
    /// The conflict alert's own totals over the run.
    pub stats: CycleStats,
    pub alerts: Vec<AlertRec>,
    /// Indexes into `alerts` of the episodes of the event pair.
    pub pair_alerts: Vec<usize>,
    /// Indexes into `alerts` of the episodes of a track holding the subject aircraft.
    pub subject_alerts: Vec<usize>,
    pub held: Held,
    /// The terrain warning's run, when one was asked for, and the indexes of its episodes that
    /// are of a track holding the event aircraft.
    pub msaw: Option<MsawSummary>,
    pub msaw_subject: Vec<usize>,
    /// Cycles run in each of the ten minutes before the event, nearest minute first.
    pub cycles_before: [u32; 10],
}

/// The state kept between cycles.
struct Run<'a> {
    params: &'a Params,
    truth: &'a Truth,
    held: Held,
    matched: BTreeSet<(u32, u32)>,
    subject_addrs: BTreeSet<u32>,
    open_max: usize,
    /// One record for each stretch of an alert that the scope shows (OA-CA-076): an alert that
    /// leaves the scope after its 3 s and comes back inside the hold is a new record from the cycle
    /// it returns, as an alert that came back after the old 3 s hold was.
    recs: HashMap<(u32, u32, i64), AlertRec>,
    /// The first cycle of the stretch each alert (pair and start) is in now, and those shown in the
    /// last cycle.
    stretch: HashMap<(u32, u32, i64), i64>,
    shown_before: BTreeSet<(u32, u32, i64)>,
}

/// The separation of the two tracks of an alert in the rows of its first cycle: horizontal
/// metres, vertical feet (NaN when either altitude is unknown) and the two altitudes.
fn start_of(alert: &Alert, rows: &HashMap<u32, CaTrack>) -> (f32, f32, [f32; 2]) {
    let (Some(a), Some(b)) = (rows.get(&alert.addr_a), rows.get(&alert.addr_b)) else {
        return (f32::NAN, f32::NAN, [f32::NAN; 2]);
    };
    let h = dist_m((a.lat_deg, a.lon_deg), (b.lat_deg, b.lon_deg)) as f32;
    let v = (a.alt_ft - b.alt_ft).abs();
    (h, v, [a.alt_ft, b.alt_ft])
}

/// The row of conflict alert for row `i` of `out`, its altitude `alt_age_ds` tenths of a second old.
fn track_of(out: &TrackOutput, i: usize, alt_age_ds: u16) -> Option<CaTrack> {
    let flags = *out.flags.get(i)?;
    let mut ca_flags = 0;
    if flags & O_COAST != 0 {
        ca_flags |= F_COAST;
    }
    if flags & O_UNCERTAIN != 0 {
        ca_flags |= F_UNCERTAIN;
    }
    if flags & O_IDENTITY_UNCONFIRMED != 0 {
        ca_flags |= F_IDENTITY_UNCONFIRMED;
    }
    let has_alt = flags & O_HAS_ALT != 0;
    let std_fps = f64::from(*out.vrate_var_fps2.get(i)?).sqrt();
    let (tracker_rate_q4, tracker_half_q4) =
        tracker_rate_range(has_alt, *out.vrate_fpm.get(i)?, *out.vrate_var_fps2.get(i)?);
    // The age of the altitude matters only to a track whose rate is unknown (OA-CA-064), and the
    // replay gives one only to a track a range is given for: the rest keep the greatest age, as
    // before, which leaves them no vertical test.
    let ranged = tracker_half_q4 != oa_ca::NO_TRACKER_RANGE;
    Some(CaTrack {
        lat_deg: f64::from(*out.lat_e7.get(i)?) / 1e7,
        lon_deg: f64::from(*out.lon_e7.get(i)?) / 1e7,
        addr: *out.addr.get(i)?,
        vel_east_mps: *out.vel_east_mps.get(i)?,
        vel_north_mps: *out.vel_north_mps.get(i)?,
        r95_m: r95_m_of(out.pos_cov_m2.get(i)?) as f32,
        alt_ft: if has_alt {
            *out.alt_ft.get(i)?
        } else {
            f32::NAN
        },
        vrate_fpm: if has_alt && std_fps <= RATE_KNOWN_MAX_STD_FPS {
            *out.vrate_fpm.get(i)?
        } else {
            f32::NAN
        },
        flags: ca_flags,
        ground: GROUND_UNKNOWN,
        alt_age_ds: if ranged {
            alt_age_ds
        } else {
            oa_ca::ALT_AGE_UNKNOWN_DS
        },
        bound_fpm: 0,
        report_rate_q4: oa_ca::NO_REPORT_RATE,
        tracker_rate_q4,
        tracker_half_q4,
        ..CaTrack::BARE
    })
}

/// The track nearest to `p` and the next nearest, each within the holding gate.
fn nearest_two(rows: &[CaTrack], p: &Point) -> [Option<(f64, u32)>; 2] {
    let mut best: [Option<(f64, u32)>; 2] = [None, None];
    for row in rows {
        let d = dist_m((p.lat_deg, p.lon_deg), (row.lat_deg, row.lon_deg));
        if d > HOLD_RADIUS_M {
            continue;
        }
        let alt_ok = p
            .alt_ft
            .zip(Some(f64::from(row.alt_ft)).filter(|a| a.is_finite()))
            .is_none_or(|(x, y)| (x - y).abs() <= HOLD_ALT_FT);
        if !alt_ok {
            continue;
        }
        if best[0].is_none_or(|(b, _)| d < b) {
            best[1] = best[0];
            best[0] = Some((d, row.addr));
        } else if best[1].is_none_or(|(b, _)| d < b) {
            best[1] = Some((d, row.addr));
        }
    }
    best
}

/// The tracks holding two aircraft, one each: the nearest pair of distinct tracks.
fn assign(a: [Option<(f64, u32)>; 2], b: [Option<(f64, u32)>; 2]) -> (Option<u32>, Option<u32>) {
    let (a1, b1) = (a[0], b[0]);
    match (a1, b1) {
        (Some((_, x)), Some((_, y))) if x != y => (Some(x), Some(y)),
        (Some((da, x)), Some((db, _))) => {
            // One track is nearest to both: the other aircraft takes its next nearest when the
            // total is smaller than the other way round.
            let a_second = a[1].map(|(d, t)| (d + db, Some(t), Some(x)));
            let b_second = b[1].map(|(d, t)| (d + da, Some(x), Some(t)));
            match (a_second, b_second) {
                (Some(p), Some(q)) => {
                    let pick = if p.0 <= q.0 { p } else { q };
                    (pick.1, pick.2)
                }
                (Some(p), None) => (p.1, p.2),
                (None, Some(q)) => (q.1, q.2),
                (None, None) => (Some(x), None),
            }
        }
        (a1, b1) => (a1.map(|(_, t)| t), b1.map(|(_, t)| t)),
    }
}

impl Run<'_> {
    fn in_window(&self, t_ns: i64) -> bool {
        (t_ns - self.params.event_ns).abs() <= self.params.window_ns
    }

    /// Notes which tracks hold the pair's aircraft at `t_ns`.
    fn watch(&mut self, t_ns: i64, rows: &[CaTrack]) {
        let Some((a, b)) = self.params.pair else {
            return self.watch_subject(t_ns, rows);
        };
        let (Some(pa), Some(pb)) = (self.truth.at(a, t_ns), self.truth.at(b, t_ns)) else {
            return;
        };
        let (ta, tb) = assign(nearest_two(rows, &pa), nearest_two(rows, &pb));
        let h = &mut self.held;
        h.seconds += 1;
        h.a += u64::from(ta.is_some());
        h.b += u64::from(tb.is_some());
        h.both += u64::from(ta.is_some() && tb.is_some());
        h.own_a += u64::from(rows.iter().any(|r| r.addr == a));
        h.own_b += u64::from(rows.iter().any(|r| r.addr == b));
        if let (Some(x), Some(y)) = (ta, tb) {
            self.matched.insert((x.min(y), x.max(y)));
        }
        if t_ns - self.params.event_ns >= 0 && h.at_event.is_none() {
            h.at_event = Some((ta.is_some(), tb.is_some()));
        }
    }

    fn watch_subject(&mut self, t_ns: i64, rows: &[CaTrack]) {
        let Some(a) = self.params.subject else {
            return;
        };
        let Some(p) = self.truth.at(a, t_ns) else {
            return;
        };
        let held = nearest_two(rows, &p)[0].map(|(_, addr)| addr);
        let h = &mut self.held;
        h.seconds += 1;
        h.a += u64::from(held.is_some());
        h.own_a += u64::from(rows.iter().any(|r| r.addr == a));
        if let Some(addr) = held {
            self.subject_addrs.insert(addr);
        }
        if t_ns - self.params.event_ns >= 0 && h.at_event.is_none() {
            h.at_event = Some((held.is_some(), false));
        }
    }

    fn note(&mut self, alert: &Alert, rows: &HashMap<u32, CaTrack>) {
        let id = (
            alert.addr_a.min(alert.addr_b),
            alert.addr_a.max(alert.addr_b),
            alert.start_ns,
        );
        let from = self.stretch.get(&id).copied().unwrap_or(alert.start_ns);
        let key = (id.0, id.1, from);
        let start = start_of(alert, rows);
        let rec = self.recs.entry(key).or_insert(AlertRec {
            addr_a: key.0,
            addr_b: key.1,
            start_ns: from,
            end_ns: alert.end_ns,
            ttl_first_s: alert.ttl_first_s,
            min_h_miss_m: alert.min_h_miss_m,
            min_v_miss_ft: alert.min_v_miss_ft,
            h_now_peak_m: alert.h_now_peak_m,
            alt_ft: alert.alt_ft,
            h_eff_m: alert.h_eff_m,
            v_eff_ft: alert.v_eff_ft,
            h_miss_peak_m: alert.h_miss_peak_m,
            lat_e7: alert.lat_e7,
            lon_e7: alert.lon_e7,
            start_flags: alert.flags,
            start_h_m: start.0,
            start_v_ft: start.1,
            start_alt_ft: start.2,
            flags: 0,
        });
        rec.end_ns = alert.end_ns.max(rec.end_ns);
        // The alert's own midpoint is the one at its most urgent cycle so far.
        rec.lat_e7 = alert.lat_e7;
        rec.lon_e7 = alert.lon_e7;
        rec.min_h_miss_m = rec.min_h_miss_m.min(alert.min_h_miss_m);
        rec.min_v_miss_ft = match (rec.min_v_miss_ft.is_nan(), alert.min_v_miss_ft.is_nan()) {
            (true, _) => alert.min_v_miss_ft,
            (false, true) => rec.min_v_miss_ft,
            (false, false) => rec.min_v_miss_ft.min(alert.min_v_miss_ft),
        };
        rec.flags |= alert.flags;
    }
}

/// Rows of `out` in time order, one latest row per address per second, as `(second, rows)`.
fn by_second(out: &TrackOutput) -> BTreeMap<i64, Vec<usize>> {
    let mut seconds: BTreeMap<i64, HashMap<u32, usize>> = BTreeMap::new();
    for (i, (t, addr)) in out.t_ns.iter().zip(&out.addr).enumerate() {
        let tick = out.flags.get(i).is_some_and(|f| f & O_TICK != 0);
        if !tick || t.rem_euclid(NS) != 0 {
            continue;
        }
        let slot = seconds
            .entry(t.div_euclid(NS))
            .or_default()
            .entry(*addr)
            .or_insert(i);
        if out.t_ns.get(*slot).is_none_or(|old| old <= t) {
            *slot = i;
        }
    }
    seconds
        .into_iter()
        .map(|(s, m)| {
            let mut v: Vec<usize> = m.into_values().collect();
            v.sort_unstable();
            (s, v)
        })
        .collect()
}

/// Which minute before the event a time is in: 0 is the minute ending at the event, 9 the tenth.
pub fn minute_before(event_ns: i64, t_ns: i64) -> Option<usize> {
    let back = event_ns - t_ns;
    (0..10 * 60 * NS)
        .contains(&back)
        .then(|| usize::try_from(back / (60 * NS)).ok())
        .flatten()
}

/// The rows given to conflict alert at `cycle_ns`: those of `idx` in `out`, each with the age of its
/// altitude.
fn cycle_rows(
    out: &TrackOutput,
    idx: &[usize],
    cycle_ns: i64,
    clock: &mut AltClock,
) -> Vec<CaTrack> {
    idx.iter()
        .filter_map(|&i| {
            let age_s = clock.age_s(*out.addr.get(i)?, *out.alt_var_ft2.get(i)?, cycle_ns);
            let alt_age_ds = (f64::from(age_s) * 10.0).ceil().clamp(0.0, 65_534.0) as u16;
            track_of(out, i, alt_age_ds)
        })
        .collect()
}

/// Gives the fused tracks to conflict alert a second at a time and gathers what it alerted.
pub fn analyse(out: &TrackOutput, truth: &Truth, params: &Params) -> Result<Analysis, String> {
    analyse_with(out, truth, params, None)
}

/// [`analyse`], and when `msaw` names an input manifest of the terrain warning, the session's
/// terrain warning is run on the same rows each second.
pub fn analyse_with(
    out: &TrackOutput,
    truth: &Truth,
    params: &Params,
    msaw: Option<&Path>,
) -> Result<Analysis, String> {
    let options = msaw.map(|manifest| MsawOptions {
        manifest,
        own_rates: false,
    });
    analyse_msaw(out, truth, params, options)
}

/// [`analyse_with`] with the options of the terrain warning.
pub fn analyse_msaw(
    out: &TrackOutput,
    truth: &Truth,
    params: &Params,
    msaw: Option<MsawOptions<'_>>,
) -> Result<Analysis, String> {
    let config = ca_config(params.h_m, params.v_ft);
    let mut ca =
        ca_new(&config).map_err(|e| format!("conflict alert refused its settings: {e}"))?;
    let mut alerts = alert_log_new(config.max_open).map_err(|e| e.to_string())?;
    let mut events = event_log_new(config.max_tracks).map_err(|e| e.to_string())?;
    let mut states = oa_safety::net::state_table_new(10 * NS, 0).map_err(|e| format!("{e:?}"))?;
    let mut run = Run {
        params,
        truth,
        held: Held::default(),
        matched: BTreeSet::new(),
        subject_addrs: BTreeSet::new(),
        open_max: 0,
        recs: HashMap::new(),
        stretch: HashMap::new(),
        shown_before: BTreeSet::new(),
    };
    let mut a = Analysis::default();
    let seconds = by_second(out);
    let mut clock = AltClock::default();
    // The terrain warning's clock is not asked twice in a cycle: a second ask of the same row reads
    // an unchanged variance as a measurement.
    let mut ca_clock = AltClock::default();
    let mut own_rates = OwnRates::default();
    let mut terrain = match (msaw, seconds.keys().next()) {
        (Some(o), Some(first)) => Some(msaw_open(o.manifest, first * NS)?),
        _ => None,
    };
    for (second, idx) in seconds {
        let cycle_ns = second * NS;
        let rows = cycle_rows(out, &idx, cycle_ns, &mut ca_clock);
        a.tracks_max = a.tracks_max.max(rows.len());
        if run.in_window(cycle_ns) {
            run.watch(cycle_ns, &rows);
        }
        if let Some(m) = minute_before(params.event_ns, cycle_ns) {
            if let Some(n) = a.cycles_before.get_mut(m) {
                *n += 1;
            }
        }
        alert_log_clear(&mut alerts);
        event_log_clear(&mut events);
        let c = ca_cycle(
            &mut ca,
            cycle_ns,
            &rows,
            &mut alerts,
            &mut events,
            &mut states,
        );
        if let Some(t) = terrain.as_mut() {
            let mut mrows: Vec<_> = idx
                .iter()
                .filter_map(|&i| {
                    let age = clock.age_s(*out.addr.get(i)?, *out.alt_var_ft2.get(i)?, cycle_ns);
                    let addr = *out.addr.get(i)?;
                    let own = if msaw.is_some_and(|o| o.own_rates) {
                        own_rates.rate_fpm(addr, truth.reports(addr), cycle_ns)
                    } else {
                        None
                    };
                    msaw_track_of(out, i, age, own)
                })
                .collect();
            mrows.sort_unstable_by_key(|r| r.addr);
            t.cycle(cycle_ns, &mrows, &mut states)?;
        }
        a.cycles += 1;
        a.work_short += c.work_short;
        a.input_short += c.input_short;
        let index: HashMap<u32, CaTrack> = rows.iter().map(|r| (r.addr, *r)).collect();
        // Only the alerts the scope shows (in conflict, or ended under 3 s ago) are open to the
        // counts; an alert held for its 120 s is not.
        let shown: Vec<&Alert> = ca_open(&ca)
            .iter()
            .filter(|alert| ca_alert_shown(alert, cycle_ns))
            .collect();
        let mut shown_now = BTreeSet::new();
        for alert in &shown {
            let id = (
                alert.addr_a.min(alert.addr_b),
                alert.addr_a.max(alert.addr_b),
                alert.start_ns,
            );
            if !run.shown_before.contains(&id) {
                run.stretch.insert(id, cycle_ns);
            }
            shown_now.insert(id);
            run.note(alert, &index);
        }
        run.shown_before = shown_now;
        for alert in &alerts.items {
            run.note(alert, &index);
        }
        if run.in_window(cycle_ns) {
            run.open_max = run.open_max.max(shown.len());
        }
    }
    alert_log_clear(&mut alerts);
    ca_finish(&mut ca, &mut alerts, &mut states);
    for alert in &alerts.items {
        run.note(alert, &HashMap::new());
    }
    if let Some(t) = terrain {
        let summary = t.finish();
        let held: BTreeSet<u32> = run
            .subject_addrs
            .iter()
            .copied()
            .chain(run.matched.iter().flat_map(|&(x, y)| [x, y]))
            .collect();
        a.msaw_subject = summary
            .episodes
            .iter()
            .enumerate()
            .filter(|(_, r)| held.contains(&r.addr))
            .map(|(i, _)| i)
            .collect();
        a.msaw = Some(summary);
    }
    let totals = ca_totals(&ca);
    a.log_overflow =
        alerts.overflow + totals.alerts_dropped + totals.open_dropped + totals.finish_dropped;
    a.stats = totals;
    a.open_max_in_window = run.open_max;
    a.held = run.held;
    a.alerts = run.recs.into_values().collect();
    a.alerts.sort_by_key(|r| (r.start_ns, r.addr_a, r.addr_b));
    a.subject_alerts = a
        .alerts
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            run.subject_addrs.contains(&r.addr_a) || run.subject_addrs.contains(&r.addr_b)
        })
        .map(|(i, _)| i)
        .collect();
    a.pair_alerts = a
        .alerts
        .iter()
        .enumerate()
        .filter(|(_, r)| run.matched.contains(&(r.addr_a, r.addr_b)))
        .map(|(i, _)| i)
        .collect();
    Ok(a)
}
