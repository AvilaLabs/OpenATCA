//! The live conflict-alert cycle against a reference that looks at every pair of tracks
//! (`cycle_oracle`, whose header says what is written apart and what the two share). Over generated
//! traffic, after each cycle: the rows used are those the requirements say; every pair in reach is a
//! candidate or skipped for its altitudes; the pairs in conflict are the reference's, and each has an
//! alert that began, goes on and is hidden or shown as its rules say ([`check`]). Where a budget left
//! something undone, the live cycle has no conflict the reference has not, and says that it was short.
//! Which pairs a budget leaves out, the altitude events, the state table and the totals are not the
//! reference's: `tests/ca.rs` has their tests. Every configuration value below is a SYNTHETIC TEST VALUE.
//!
//! Half of the scenarios run with a table of area inhibits and a group suppression. A third have
//! volumes whose edges cut through the traffic: there the loss at the minima of a later place is held
//! against a dense walk (`ahead_oracle`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]

use alloc::vec::Vec;
use std::{eprintln, format};

use oa_safety::inhibit::{
    group_suppress_create, inhibit_config_none, inhibit_create, inhibits_new, suppressed_clear,
    suppressed_log, suppressed_overflow, AlertControlText, GroupSuppressPurpose,
    GroupSuppressRequest, InhibitRequest, InhibitTable,
};
use oa_safety::net::{state_table_new, NetId, StateTable, NET_COUNT};

use crate::cycle::{CycleOut, Seen as Judged};
use crate::standing::LostBy;
use crate::state::Cand;
use crate::types::{
    Alert, AlertLog, Area, CaConfig, CaTrack, CycleStats, EventLog, Volume, AF_GROUND_CLOSED,
    AF_SUPPRESSED, AIRBORNE, COAST_V_ALLOWANCE_FT, F_COAST, F_RADAR_ONLY, F_SEP_INELIGIBLE,
    F_UNCERTAIN, F_UNSCANNED, MAX_VOLUMES, ON_GROUND,
};
use crate::{
    alert_log_clear, alert_log_new, ca_new, ca_open, ca_totals, event_log_clear, event_log_new,
    CaState,
};

const S: i64 = 1_000_000_000;

pub(crate) struct Lcg(pub(crate) u64);

impl Lcg {
    pub(crate) fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    pub(crate) fn below(&mut self, n: u64) -> u64 {
        ((self.next() * n as f64) as u64).min(n - 1)
    }
    pub(crate) fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + self.next() * (hi - lo)
    }
}

pub(crate) fn vol(h_m: f64, v_ft: f64) -> Volume {
    Volume {
        area: Area::Box {
            lat_min_e7: -1,
            lat_max_e7: 1,
            lon_min_e7: -1,
            lon_max_e7: 1,
        },
        alt_lo_ft: -100_000,
        alt_hi_ft: 100_000,
        h_m,
        v_ft,
    }
}

pub(crate) fn config() -> CaConfig {
    CaConfig {
        max_tracks: 512,
        max_open: 512,
        max_candidates: 1 << 16,
        look_ahead_ns: 120 * S,
        hysteresis_ns: 5 * S,
        vrate_bound_fpm: 8_000.0,
        work_budget: 10_000_000,
        eval_budget: 100_000,
        max_speed_mps: 700.0,
        r95_cap_m: 20_000.0,
        grid_band_m: 10_000.0,
        default_volume: vol(5000.0, 300.0),
        volumes: [vol(1.0, 1.0); MAX_VOLUMES],
        n_volumes: 0,
        development_settings: false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Hubs,
    Spread,
    Edges,
    Budget,
    Airport,
    Fast,
}

pub(crate) struct Rig {
    pub(crate) st: CaState,
    alerts: AlertLog,
    events: EventLog,
    net: StateTable,
    /// The table of a run with inhibits.
    inhibits: Option<InhibitTable>,
}

fn rig(c: &CaConfig, alert_capacity: usize) -> Rig {
    Rig {
        st: ca_new(c).unwrap(),
        alerts: alert_log_new(alert_capacity).unwrap(),
        events: event_log_new(alert_capacity).unwrap(),
        net: state_table_new(10 * S, S).unwrap(),
        inhibits: None,
    }
}

/// A table of area inhibits about the tracks of `rows`, some with a corner cut out, some of them
/// ending or beginning in the run, and one group suppressed. Traffic is at 9,000 to 9,900 ft, so a
/// band's end is often between two aircraft.
fn inhibits_about(g: &mut Lcg, rows: &[CaTrack], t_ns: i64) -> InhibitTable {
    let mut table = inhibits_new();
    let mut policy = inhibit_config_none();
    policy.max_duration_ns = [Some(1_000 * S); NET_COUNT];
    policy.max_start_ahead_ns = Some(100 * S);
    policy.max_extent_e7 = Some(100_000_000);
    policy.max_alert_suppression_ns = Some(1_000 * S);
    policy.allow_military_group_suppression = true;
    for _ in 0..(1 + g.below(6)) {
        let Some(o) = rows.get(g.below(rows.len().max(1) as u64) as usize) else {
            break;
        };
        let e7 = |v: f64| (v * 1.0e7) as i32;
        let (south, north) = (
            o.lat_deg - g.range(0.01, 0.6),
            o.lat_deg + g.range(0.01, 0.6),
        );
        let (west, east) = (
            o.lon_deg - g.range(0.01, 0.8),
            o.lon_deg + g.range(0.01, 0.8),
        );
        let mut vertices = Vec::from([
            (e7(south), e7(west)),
            (e7(north), e7(west)),
            (e7(north), e7(east)),
        ]);
        if g.below(2) == 0 {
            // The corner cut out begins by the track, so it can lie between it and another.
            let (lat, lon) = (
                (o.lat_deg + g.range(-0.03, 0.03)).clamp(south + 0.001, north - 0.001),
                (o.lon_deg + g.range(-0.04, 0.04)).clamp(west + 0.001, east - 0.001),
            );
            vertices.extend([
                (e7(lat), e7(east)),
                (e7(lat), e7(lon)),
                (e7(south), e7(lon)),
            ]);
        } else {
            vertices.push((e7(south), e7(east)));
        }
        let start_ns = t_ns + g.below(4) as i64 * 10 * S;
        let request = InhibitRequest {
            net: NetId::ConflictAlert,
            vertices: &vertices,
            alt_low_ft: g.range(0.0, 9_300.0) as i32,
            alt_high_ft: g.range(9_300.0, 14_000.0) as i32,
            start_ns,
            end_ns: start_ns + (1 + g.below(300) as i64) * S,
            reason: "TEST",
            author: "TEST",
        };
        // One near a pole or over the antimeridian may be refused; the run then has one fewer.
        let _ = inhibit_create(&mut table, &policy, &request, t_ns);
    }
    let members: Vec<u32> = (0..4).map(|k| 1 + k * 5 + g.below(5) as u32).collect();
    let group = GroupSuppressRequest {
        members: &members,
        start_ns: t_ns,
        end_ns: t_ns + 25 * S,
        purpose: GroupSuppressPurpose::MilitarySpecialOperation,
        text: AlertControlText {
            reason: "TEST",
            author: "TEST",
        },
    };
    group_suppress_create(&mut table, &policy, &group, t_ns).unwrap();
    table
}

pub(crate) fn track(g: &mut Lcg, lat: f64, lon: f64, addr: u32, fast: bool) -> CaTrack {
    let speed = if fast { g.range(0.0, 250.0) } else { 0.0 };
    let hdg = g.range(0.0, core::f64::consts::TAU);
    let known = g.below(10) != 0;
    let level = g.below(3) == 0;
    let alt = if known {
        g.range(9_000.0, 9_900.0)
    } else {
        f64::NAN
    };
    let r95 = match g.below(12) {
        0 => f32::NAN,
        1 => -5.0,
        2 => 1.0e9,
        3 => 0.0,
        _ => g.range(0.0, 3_000.0) as f32,
    };
    CaTrack {
        lat_deg: lat,
        lon_deg: lon,
        addr,
        vel_east_mps: (speed * oa_math::sin(hdg)) as f32,
        vel_north_mps: (speed * oa_math::cos(hdg)) as f32,
        r95_m: r95,
        alt_ft: alt as f32,
        vrate_fpm: if !known || g.below(15) == 0 {
            f32::NAN
        } else if level {
            0.0
        } else {
            g.range(-2_000.0, 2_000.0) as f32
        },
        flags: if g.below(6) == 0 {
            F_COAST
        } else if g.below(8) == 0 {
            F_UNCERTAIN
        } else {
            0
        },
        ground: if g.below(25) == 0 {
            ON_GROUND
        } else {
            AIRBORNE
        },
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: crate::types::NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: crate::types::NO_TRACKER_RANGE,
    }
}

/// The first rows of a scenario.
fn make_rows(g: &mut Lcg, kind: Kind, st: &CaState) -> Vec<CaTrack> {
    let mut rows = Vec::new();
    let mut next_addr = 1u32;
    let mut add = |rows: &mut Vec<CaTrack>, g: &mut Lcg, lat: f64, lon: f64| {
        rows.push(track(g, lat, lon, next_addr, true));
        next_addr += 1;
    };
    match kind {
        Kind::Hubs | Kind::Budget => {
            let hubs = 1 + g.below(3);
            for _ in 0..hubs {
                let (hl, ho) = (g.range(-60.0, 60.0), g.range(-179.0, 179.0));
                for _ in 0..(20 + g.below(60)) {
                    let (dy, dx) = (g.range(-0.3, 0.3), g.range(-0.4, 0.4));
                    add(&mut rows, g, hl + dy, ho + dx);
                }
            }
        }
        Kind::Spread => {
            for _ in 0..(40 + g.below(80)) {
                let (la, lo) = (g.range(-60.0, 60.0), g.range(-179.0, 179.0));
                add(&mut rows, g, la, lo);
            }
            // A few high-latitude rows, and one pair across the antimeridian.
            for _ in 0..6 {
                let (la, lo) = (g.range(80.0, 89.9), g.range(-179.0, 179.0));
                add(&mut rows, g, la, lo);
            }
            let la = g.range(-30.0, 30.0);
            add(&mut rows, g, la, 179.99);
            add(&mut rows, g, la, -179.99);
        }
        Kind::Airport => {
            // A big airport: a hundred or two aircraft within a few kilometres, on the ground or
            // stacked in altitude in whole thousands of feet, level, climbing or descending.
            let (hl, ho) = (g.range(-60.0, 60.0), g.range(-179.0, 179.0));
            for _ in 0..(100 + g.below(100)) {
                let (dy, dx) = (g.range(-0.05, 0.05), g.range(-0.07, 0.07));
                add(&mut rows, g, hl + dy, ho + dx);
                let on_ground = g.below(4) == 0;
                let stack = g.below(40) as f32 * 1_000.0;
                let rate = [0.0, 0.0, 1_500.0, -1_500.0, 3_000.0][g.below(5) as usize];
                if let Some(t) = rows.last_mut() {
                    if on_ground {
                        (t.ground, t.alt_ft, t.vrate_fpm) = (ON_GROUND, 0.0, 0.0);
                        (t.vel_east_mps, t.vel_north_mps) = (0.0, 0.0);
                    } else {
                        (t.alt_ft, t.vrate_fpm) = (stack, rate);
                    }
                }
            }
        }
        Kind::Fast => {
            // A hundred aircraft over a couple of degrees, a few of them fast or with a wide 95 %
            // radius (more than the scan's fast-track count of them, so the rest have a window
            // of their own), at any latitude, a fifth of the time near a pole.
            let near_pole = g.below(5) == 0;
            let (hl, ho) = if near_pole {
                (
                    g.range(84.0, 89.0) * if g.below(2) == 0 { 1.0 } else { -1.0 },
                    g.range(-179.0, 179.0),
                )
            } else {
                (g.range(-70.0, 70.0), g.range(-179.0, 179.0))
            };
            for _ in 0..(50 + g.below(70)) {
                let (dy, dx) = (g.range(-0.8, 0.8), g.range(-1.0, 1.0));
                add(&mut rows, g, hl + dy, ho + dx);
            }
            for _ in 0..(1 + g.below(45)) {
                let k = g.below(rows.len() as u64) as usize;
                let hdg = g.range(0.0, core::f64::consts::TAU);
                let speed = g.range(300.0, 690.0);
                rows[k].vel_east_mps = (speed * oa_math::sin(hdg)) as f32;
                rows[k].vel_north_mps = (speed * oa_math::cos(hdg)) as f32;
                rows[k].r95_m = g.range(1_000.0, 25_000.0) as f32;
            }
        }
        Kind::Edges => {
            let band = st.band_deg;
            for _ in 0..(3 + g.below(4)) {
                let b = g.below(st.lon_cells.len() as u64 - 2) as usize;
                // A point on the edge of a band and of a cell, with the next float either side.
                let lat = -90.0 + band * b as f64;
                let nl = st.lon_cells[b];
                let m = g.below(u64::from(nl));
                let lon = -180.0 + 360.0 * m as f64 / f64::from(nl);
                // About one float step either side (the same cell edge to within a unit in the last place).
                let step = |x: f64, d: i64| {
                    if x == 0.0 {
                        d as f64 * 1.0e-300
                    } else {
                        x * (1.0 + d as f64 * f64::EPSILON)
                    }
                };
                for (dl, dn) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1), (0, 0), (2, -2)] {
                    let (la, lo) = (step(lat, dl), step(lon, dn));
                    if la.abs() < 90.0 && lo.abs() < 180.0 {
                        add(&mut rows, g, la, lo);
                        // An identical position under another address.
                        add(&mut rows, g, la, lo);
                    }
                }
            }
        }
    }
    rows
}

/// The rows of the next cycle: the tracks moved on, a few dropped, changed and added, in an
/// arbitrary order, with a few addresses repeated.
fn advance(g: &mut Lcg, rows: &mut Vec<CaTrack>, addr_max: &mut u32) {
    for o in rows.iter_mut() {
        let cos = oa_math::cos(o.lat_deg.to_radians()).max(0.01);
        o.lat_deg = (o.lat_deg + f64::from(o.vel_north_mps) * 5.0 / 111_000.0).clamp(-90.0, 90.0);
        o.lon_deg += f64::from(o.vel_east_mps) * 5.0 / (111_000.0 * cos);
        if o.lon_deg > 180.0 {
            o.lon_deg -= 360.0;
        } else if o.lon_deg < -180.0 {
            o.lon_deg += 360.0;
        }
        if g.below(20) == 0 {
            o.alt_ft = f32::NAN;
        } else if o.alt_ft.is_nan() && g.below(4) == 0 {
            o.alt_ft = 9_500.0;
        }
        if g.below(40) == 0 {
            o.ground = if o.ground == ON_GROUND {
                AIRBORNE
            } else {
                ON_GROUND
            };
        }
    }
    rows.retain(|_| g.below(25) != 0);
    for _ in 0..g.below(3) {
        let Some(&o) = rows.get(g.below(rows.len().max(1) as u64) as usize) else {
            break;
        };
        *addr_max += 1;
        let mut n = o;
        n.addr = *addr_max;
        rows.push(n);
    }
    // A repeated address, and a row with a bad coordinate or speed now and then.
    if g.below(6) == 0 && rows.len() > 2 {
        let k = g.below(rows.len() as u64 - 1) as usize;
        rows[k + 1].addr = rows[k].addr;
    }
    if g.below(8) == 0 && !rows.is_empty() {
        let k = g.below(rows.len() as u64) as usize;
        match g.below(3) {
            0 => rows[k].lat_deg = f64::NAN,
            1 => rows[k].vel_east_mps = 1.0e5,
            _ => rows[k].alt_ft = 5.0e5,
        }
    }
    // Fisher-Yates.
    for k in (1..rows.len()).rev() {
        let m = g.below(k as u64 + 1) as usize;
        rows.swap(k, m);
    }
}

fn bits32(x: f32) -> u64 {
    u64::from(x.to_bits())
}

fn alert_bits(a: &Alert) -> [u64; 22] {
    [
        u64::from(a.addr_a),
        u64::from(a.addr_b),
        a.start_ns as u64,
        a.end_ns as u64,
        a.peak_ns as u64,
        bits32(a.ttl_first_s),
        bits32(a.ttl_peak_s),
        bits32(a.h_now_peak_m),
        bits32(a.h_miss_peak_m),
        bits32(a.min_h_miss_m),
        bits32(a.min_v_miss_ft),
        bits32(a.h_eff_m),
        bits32(a.v_eff_ft),
        bits32(a.alt_ft),
        a.lat_e7 as u64,
        a.lon_e7 as u64,
        u64::from(a.ticks_conflict) | u64::from(a.ticks_current) << 32,
        u64::from(a.ticks_unevaluated),
        u64::from(a.flags),
        u64::from(a.ground_either),
        u64::from(a.later_ds),
        u64::from(a.area_shown),
    ]
}

/// Every field of a row; a new one does not compile until it is here.
fn row_bits(o: &CaTrack) -> [u64; 15] {
    let CaTrack {
        lat_deg,
        lon_deg,
        addr,
        vel_east_mps,
        vel_north_mps,
        r95_m,
        alt_ft,
        vrate_fpm,
        flags,
        ground,
        alt_age_ds,
        bound_fpm,
        report_rate_q4,
        tracker_rate_q4,
        tracker_half_q4,
    } = *o;
    [
        lat_deg.to_bits(),
        lon_deg.to_bits(),
        u64::from(addr),
        bits32(vel_east_mps),
        bits32(vel_north_mps),
        bits32(r95_m),
        bits32(alt_ft),
        bits32(vrate_fpm),
        u64::from(flags),
        u64::from(ground),
        u64::from(alt_age_ds),
        u64::from(bound_fpm),
        report_rate_q4 as u64,
        tracker_rate_q4 as u64,
        u64::from(tracker_half_q4),
    ]
}

/// The counts of `s`, all of them: those of the look-ahead, which its text has only when it has any, and the
/// others in the order of its fields.
fn counts(s: &CycleStats) -> Vec<u64> {
    let ahead = [
        s.ahead_pairs,
        s.ahead_stepped,
        s.ahead_work,
        s.not_looked_ahead,
    ];
    let others = CycleStats {
        ahead_pairs: 0,
        ahead_stepped: 0,
        ahead_work: 0,
        not_looked_ahead: 0,
        ..*s
    };
    let text = format!("{others:?}");
    let words = text.split([' ', ',']);
    let others = words.filter_map(|n| n.parse().ok());
    ahead.into_iter().chain(others).collect()
}

/// What a cycle was given, kept to check it.
struct Before {
    open: Vec<Alert>,
    finished: usize,
    inhibits: Option<InhibitTable>,
}

fn before(r: &Rig) -> Before {
    Before {
        open: ca_open(&r.st).to_vec(),
        finished: r.alerts.items.len(),
        inhibits: r.inhibits.clone(),
    }
}

/// An alert that the cycle at `t` found in conflict as `now` says: `was` is the alert before it.
fn check_found(was: Option<&Alert>, a: &Alert, now: &Judged, t: i64, ctx: &str) {
    let ctx = format!("{ctx}: {a:?} was {was:?} now {now:?}");
    assert_eq!(a.start_ns, was.map_or(t, |w| w.start_ns), "{ctx}");
    let ticks = was.map_or((0, 0, 0), |w| {
        (w.ticks_conflict, w.ticks_current, w.ticks_unevaluated)
    });
    let current = ticks.1 + u32::from(now.p.now);
    assert_eq!(
        (a.ticks_conflict, a.ticks_current, a.ticks_unevaluated),
        (ticks.0 + 1, current, ticks.2),
        "{ctx}"
    );
    let kept = was.map_or(0, |w| w.flags & !AF_SUPPRESSED);
    assert_eq!((a.end_ns, a.flags), (t, kept | now.flags), "{ctx}");
    assert_eq!(a.area_shown, now.area_shown, "{ctx}");
    // How long it has been in conflict by a later place only, in whole tenths of a second, rounded up.
    let later = was.map_or(255, |w| {
        i64::from(w.later_ds) + (t - w.end_ns + S / 10 - 1).div_euclid(S / 10)
    });
    let later = if now.by == LostBy::Later {
        later.min(255)
    } else {
        0
    };
    assert_eq!(i64::from(a.later_ds), later, "{ctx}");
    // The least separations of the alert, and the numbers of the cycle nearest to the loss.
    let least = |was: Option<f32>, now: f64| was.map_or(now as f32, |w| w.min(now as f32));
    let (h_miss, v_miss) = (was.map(|w| w.min_h_miss_m), was.map(|w| w.min_v_miss_ft));
    assert_eq!(a.min_h_miss_m, least(h_miss, now.p.h_miss_m), "{ctx}");
    let v_least = least(v_miss, now.p.v_miss_ft);
    assert_eq!(bits32(a.min_v_miss_ft), bits32(v_least), "{ctx}");
    let ttl = now.p.ttl_s as f32;
    let first = was.map_or(ttl, |w| w.ttl_first_s);
    assert_eq!(bits32(a.ttl_first_s), bits32(first), "{ctx}");
    let nearest = |a: &Alert| (a.ttl_peak_s, a.h_miss_peak_m);
    let nearer = was.is_none_or(|w| (ttl, now.p.h_miss_m as f32) < nearest(w));
    assert_eq!(
        a.peak_ns,
        if nearer { t } else { was.unwrap().peak_ns },
        "{ctx}"
    );
    let of_peak = |a: &Alert| {
        let limits = [a.h_now_peak_m, a.h_eff_m, a.v_eff_ft, a.alt_ft].map(bits32);
        (limits, nearest(a), a.lat_e7, a.lon_e7)
    };
    let expected = if nearer {
        let limits = [now.h_now_m, now.h_eff_m, now.v_eff_ft, now.alt_ft];
        let nearest = (ttl, now.p.h_miss_m as f32);
        (
            limits.map(|x| bits32(x as f32)),
            nearest,
            now.lat_e7,
            now.lon_e7,
        )
    } else {
        of_peak(was.unwrap())
    };
    assert_eq!(of_peak(a), expected, "{ctx}");
}

/// Holds the rows the cycle used against those of `rows` it can use.
fn check_rows(st: &CaState, rows: &[CaTrack], ctx: &str) {
    // The scan marks the tracks it does not reach, later than the rows are taken.
    let as_taken = |o: &CaTrack| CaTrack {
        flags: o.flags & !F_UNSCANNED,
        ..*o
    };
    let used: Vec<_> = st.obs.iter().map(|o| row_bits(&as_taken(o))).collect();
    let expected: Vec<_> = crate::cycle_oracle::usable(&st.cfg, rows)
        .iter()
        .map(row_bits)
        .collect();
    assert_eq!(used, expected, "rows used {ctx}");
}

/// Holds what the cycle at `t` did to `r` against what looking at every pair finds, `was` being the
/// state before it.
fn check(r: &Rig, was: &Before, rows: &[CaTrack], out: &CycleOut, ctx: &str) {
    let (st, s, t) = (&r.st, &out.stats, r.st.last_ns);
    check_rows(st, rows, ctx);
    let mut table = was.inhibits.clone();
    let found = crate::cycle_oracle::every_pair(st, &was.open, t, table.as_mut());
    // What the budgets left undone.
    let short = s.tracks_unscanned + s.candidates_dropped + s.not_evaluated > 0;
    // The reference looks ahead for every pair: `ahead_work_tests` has the cycle that does not.
    assert_eq!(s.not_looked_ahead, 0, "{ctx}");
    let mut cands: Vec<_> = st.cands.iter().map(|c| (c.i, c.j)).collect();
    cands.sort_unstable();
    let missed = found
        .near
        .iter()
        .filter(|p| cands.binary_search(p).is_err());
    let missed = missed.count() as u64;
    assert!(short || missed <= s.pairs_skipped_vertical, "pairs {ctx}");

    let open = |a: u32, b: u32| ca_open(st).iter().find(|o| (o.addr_a, o.addr_b) == (a, b));
    let opened_before = |a, b| was.open.iter().find(|o| (o.addr_a, o.addr_b) == (a, b));
    let (mut evaluated, mut no_room, mut hidden) = (0, 0, 0);
    for (a, b, now) in &found.conflicts {
        let was = opened_before(*a, *b);
        let count = was.map_or(0, |w| w.ticks_conflict);
        match open(*a, *b) {
            Some(alert) if alert.ticks_conflict > count => {
                check_found(was, alert, now, t, ctx);
                evaluated += 1;
                hidden += u64::from(now.flags & AF_SUPPRESSED != 0);
            }
            // Not evaluated: an open alert is kept, and counts the cycle.
            Some(alert) => {
                assert!(short, "a conflict missed {ctx}: {a} {b} {now:?}");
                let missed = was.unwrap().ticks_unevaluated + 1;
                assert_eq!(
                    (alert.end_ns, alert.ticks_unevaluated),
                    (t, missed),
                    "{ctx}"
                );
            }
            None => {
                // One there for a later place only gives its place up to a pair lost by the minima of now.
                let gave_up = now.by == LostBy::Later && s.open_evicted > 0;
                assert!(was.is_none() || gave_up, "an alert lost {ctx}: {a} {b}");
                no_room += 1;
            }
        }
    }
    let all = found.conflicts.len() as u64;
    assert!(s.in_conflict >= evaluated && s.in_conflict <= all, "{ctx}");

    // An alert whose pair is not in conflict is as it was, or kept for a row that was left out, until
    // it closes: its hold is over, an aircraft of it is on the ground, or a new conflict needs its place.
    let in_conflict = |o: &Alert| {
        let key = (o.addr_a, o.addr_b);
        found
            .conflicts
            .binary_search_by_key(&key, |c| (c.0, c.1))
            .is_ok()
    };
    let left_out = s.rows_bad + s.rows_duplicate + s.rows_over_capacity > 0;
    let finished = &r.alerts.items[was.finished..];
    let track = |addr| st.obs.iter().find(|o| o.addr == addr);
    // Alerts kept for a row that was left out that gave their place up as there for a later place only, and those
    // that did or landed.
    let (mut closed, mut gave_up, mut or_landed) = (0, 0, 0);
    for w in was.open.iter().filter(|w| !in_conflict(w)) {
        let pair = [w.addr_a, w.addr_b].map(track);
        let landed = pair.iter().flatten().any(|o| o.ground == ON_GROUND);
        let gone = pair.iter().any(Option::is_none);
        let hold = if gone {
            (5 * S).min(st.cfg.hysteresis_ns)
        } else {
            st.cfg.hysteresis_ns
        };
        match open(w.addr_a, w.addr_b) {
            Some(o) if o.end_ns == t => {
                assert!(
                    !landed && (short || (left_out && gone)),
                    "kept {ctx}: {o:?}"
                );
                assert_eq!(o.ticks_unevaluated, w.ticks_unevaluated + 1, "{ctx}");
            }
            Some(o) => {
                assert_eq!(alert_bits(o), alert_bits(w), "{ctx}");
                assert!(!landed && t - o.end_ns < hold, "not closed {ctx}: {o:?}");
            }
            None => {
                closed += 1;
                let over = landed || t - w.end_ns >= hold;
                assert!(over || s.open_evicted > 0, "closed {ctx}: {w:?}");
                if left_out && gone && (!landed || w.later_ds != 0) {
                    assert!(short || w.later_ds != 0, "closed {ctx}: {w:?}");
                    gave_up += u64::from(!landed);
                    or_landed += u64::from(landed);
                }
            }
        }
    }
    assert!(s.closed >= closed, "{ctx}");
    if !short {
        assert_eq!(s.in_conflict, all, "{ctx}");
        let dropped = no_room + gave_up..=no_room + gave_up + or_landed;
        assert!(
            dropped.contains(&s.open_dropped),
            "{ctx}: {dropped:?} {s:?}"
        );
        assert!(no_room > 0 || s.suppressed == hidden, "suppressed {ctx}");
    }
    let listed = finished.len() as u64;
    assert_eq!(listed + s.alerts_dropped, s.closed, "finished {ctx}");
    // A finished alert is as it was open, but for a cycle it was kept through and a landing; one that gave
    // up its place did so before a landing was looked for.
    for a in finished {
        if in_conflict(a) {
            assert!(
                a.later_ds != 0 && s.open_evicted > 0,
                "finished {ctx}: {a:?}"
            );
            continue;
        }
        let mut expected = *opened_before(a.addr_a, a.addr_b).unwrap();
        if a.ticks_unevaluated > expected.ticks_unevaluated {
            assert!(short || left_out, "{ctx}: {a:?}");
            (expected.ticks_unevaluated, expected.end_ns) = (expected.ticks_unevaluated + 1, t);
        }
        let mut ends = [a.addr_a, a.addr_b].map(track).into_iter().flatten();
        let evicted = s.open_evicted > 0 && a.flags & AF_GROUND_CLOSED == 0;
        if ends.any(|o| o.ground == ON_GROUND) && !evicted {
            (expected.end_ns, expected.flags) = (t, expected.flags | AF_GROUND_CLOSED);
        }
        assert_eq!(alert_bits(a), alert_bits(&expected), "finished {ctx}");
    }
    assert!(
        ca_open(st)
            .iter()
            .all(|o| in_conflict(o) || opened_before(o.addr_a, o.addr_b).is_some()),
        "an alert of no conflict {ctx}"
    );

    if let (Some(live), Some(table)) = (&r.inhibits, &table) {
        let receipts = |t: &InhibitTable| {
            let mut all: Vec<_> = suppressed_log(t).iter().map(|x| format!("{x:?}")).collect();
            all.sort();
            all
        };
        let (live_receipts, expected) = (receipts(live), receipts(table));
        if short || suppressed_overflow(table) > 0 {
            let known = |x| expected.binary_search(x).is_ok();
            assert!(
                suppressed_overflow(table) > 0 || live_receipts.iter().all(known),
                "{ctx}"
            );
        } else {
            assert_eq!(live_receipts, expected, "receipts {ctx}");
        }
    }
}

#[derive(Default)]
struct Reached {
    cycles: u64,
    evaluated: u64,
    in_conflict: u64,
    candidates_dropped: u64,
    tracks_unscanned: u64,
    not_evaluated: u64,
    ground_excluded: u64,
    rows_duplicate: u64,
    rows_bad: u64,
    pairs_chord: u64,
    opened: u64,
    closed: u64,
    out_of_order: u64,
    alt_lost: u64,
    alerts_dropped: u64,
    open_dropped: u64,
    rows_over_capacity: u64,
    eval_failed: u64,
    keep_alive_ticks: u64,
    fallback_runs: u64,
    suppressed: u64,
    receipts_by_area: u64,
    hidden_again: u64,
}

fn run_scenario(seed: u64, kind: Kind, cycles: u32, seen: &mut Reached) {
    let mut g = Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut c = config();
    c.grid_band_m = [5_000.0, 10_000.0, 40_000.0][g.below(3) as usize];
    if kind == Kind::Budget {
        c.eval_budget = 1 + g.below(12) as usize;
        c.max_candidates = [2, 16, 64][g.below(3) as usize];
        c.work_budget = [300, 2_000, 20_000][g.below(3) as usize];
    } else if g.below(5) == 0 {
        c.eval_budget = 1 + g.below(30) as usize;
    }
    if g.below(8) == 0 {
        c.max_tracks = 30;
    }
    if g.below(8) == 0 {
        c.max_open = 3;
    }
    let capacity = if g.below(4) == 0 { 2 } else { 256 };
    let no_key_table = g.below(5) == 0;
    let mut rows = make_rows(&mut g, kind, &ca_new(&c).unwrap());
    if seed % 3 == 1 {
        let mut g = Lcg(seed ^ 0xA7);
        cut_about(&mut g, &mut c, |g| {
            let o = rows[g.below(rows.len() as u64) as usize];
            (o.lat_deg, o.lon_deg)
        });
    }
    let mut new = rig(&c, capacity);
    // A fifth of the runs sort with no key table: the comparator that recomputes the key.
    if no_key_table {
        new.st.sort_keys = Vec::new();
        new.st.sort_keys_max = 0;
        seen.fallback_runs += 1;
    }
    if seed % 12 < 6 {
        new.inhibits = Some(inhibits_about(&mut Lcg(seed ^ 0x51), &rows, 1_005 * S));
    }
    let mut addr_max = rows.len() as u32 + 10;
    let mut t = 1_000 * S;
    let mut was_let_go: Vec<(u32, u32, i64)> = Vec::new();
    // Half of the runs with inhibits take 20 s a cycle, so that an alert an area has let go is held
    // again for the whole of the wait before it is hidden, and for exactly the wait.
    let step = if seed % 12 < 3 { 20 * S } else { 5 * S };
    for cycle in 0..cycles {
        // The same time twice is refused: the out-of-order path is part of the cycle.
        t = if g.below(40) == 0 { t } else { t + step };
        let ctx = format!("seed {seed} {kind:?} cycle {cycle}");
        let was = before(&new);
        let totals = counts(&ca_totals(&new.st));
        let out = crate::cycle::ca_cycle_inner(
            &mut new.st,
            t,
            &rows,
            &mut new.alerts,
            &mut new.events,
            &mut new.net,
            new.inhibits.as_mut(),
        );
        // Every count of the cycle is in the totals, a refused cycle's too.
        let counted = totals.iter().zip(counts(&out.stats)).map(|(a, b)| a + b);
        let counted: Vec<_> = counted.collect();
        assert_eq!(counts(&ca_totals(&new.st)), counted, "totals {ctx}");
        if out.stats.out_of_order == 0 {
            check(&new, &was, &rows, &out, &ctx);
        }
        // Hidden now by an area, and shown after one at the cycle before.
        let hidden = ca_open(&new.st).iter().filter(|a| a.area_shown == 1);
        seen.hidden_again += hidden
            .filter(|a| {
                let key = (a.addr_a, a.addr_b, a.start_ns);
                was_let_go.contains(&key)
            })
            .count() as u64;
        was_let_go.clear();
        let let_go = ca_open(&new.st).iter().filter(|a| a.area_shown > 1);
        was_let_go.extend(let_go.map(|a| (a.addr_a, a.addr_b, a.start_ns)));
        if let Some(table) = &new.inhibits {
            let by_area = suppressed_log(table).iter().filter(|r| r.source == 0);
            seen.receipts_by_area += by_area.count() as u64;
        }
        let s = out.stats;
        seen.tracks_unscanned += s.tracks_unscanned;
        seen.cycles += 1;
        seen.suppressed += s.suppressed;
        if let Some(table) = &mut new.inhibits {
            suppressed_clear(table);
        }
        seen.evaluated += s.evaluated;
        seen.in_conflict += s.in_conflict;
        seen.candidates_dropped += s.candidates_dropped;
        seen.not_evaluated += s.not_evaluated;
        seen.ground_excluded += s.ground_excluded;
        seen.rows_duplicate += s.rows_duplicate;
        seen.rows_bad += s.rows_bad;
        seen.pairs_chord += s.pairs_chord;
        seen.opened += s.opened;
        seen.closed += s.closed;
        seen.out_of_order += s.out_of_order;
        seen.alt_lost += s.alt_lost;
        seen.alerts_dropped += s.alerts_dropped;
        seen.open_dropped += s.open_dropped;
        seen.rows_over_capacity += s.rows_over_capacity;
        seen.eval_failed += s.eval_failed;
        seen.keep_alive_ticks += ca_open(&new.st)
            .iter()
            .map(|a| u64::from(a.ticks_unevaluated))
            .sum::<u64>();
        if cycle % 3 == 2 {
            alert_log_clear(&mut new.alerts);
            event_log_clear(&mut new.events);
        }
        advance(&mut g, &mut rows, &mut addr_max);
    }
}

// REQ: OA-CA-011, OA-CA-035
#[test]
fn the_cycle_equals_the_oracle_over_generated_traffic() {
    let mut seen = Reached::default();
    let kinds = [
        Kind::Hubs,
        Kind::Spread,
        Kind::Edges,
        Kind::Budget,
        Kind::Airport,
        Kind::Fast,
    ];
    for seed in 0..2_160u64 {
        run_scenario(seed, kinds[(seed % 6) as usize], 10, &mut seen);
    }
    assert!(seen.cycles >= 11_000, "{}", seen.cycles);
    // The traffic reaches every path the change touches.
    assert!(seen.evaluated > 10_000, "evaluated {}", seen.evaluated);
    assert!(seen.in_conflict > 500, "in_conflict {}", seen.in_conflict);
    assert!(
        seen.candidates_dropped > 100,
        "dropped {}",
        seen.candidates_dropped
    );
    assert!(
        seen.tracks_unscanned > 100,
        "unscanned {}",
        seen.tracks_unscanned
    );
    assert!(
        seen.not_evaluated > 100,
        "not_evaluated {}",
        seen.not_evaluated
    );
    assert!(seen.ground_excluded > 50, "ground {}", seen.ground_excluded);
    assert!(seen.rows_duplicate > 50, "dup {}", seen.rows_duplicate);
    assert!(seen.rows_bad > 50, "bad {}", seen.rows_bad);
    assert!(seen.pairs_chord > 50, "chord {}", seen.pairs_chord);
    assert!(
        seen.opened > 100 && seen.closed > 50,
        "{} {}",
        seen.opened,
        seen.closed
    );
    assert!(seen.out_of_order > 50, "ooo {}", seen.out_of_order);
    assert!(seen.alt_lost > 50, "alt lost {}", seen.alt_lost);
    assert!(
        seen.alerts_dropped > 5,
        "alerts dropped {}",
        seen.alerts_dropped
    );
    assert!(seen.open_dropped > 5, "open dropped {}", seen.open_dropped);
    assert!(
        seen.rows_over_capacity > 50,
        "cap {}",
        seen.rows_over_capacity
    );
    assert!(
        seen.keep_alive_ticks > 50,
        "keep alive {}",
        seen.keep_alive_ticks
    );
    assert!(seen.fallback_runs > 100, "fallback {}", seen.fallback_runs);
    assert!(
        seen.receipts_by_area > 200 && seen.suppressed < seen.in_conflict / 2,
        "by area {} suppressed {}",
        seen.receipts_by_area,
        seen.suppressed
    );
    assert!(seen.hidden_again > 20, "hidden again {}", seen.hidden_again);
    eprintln!(
        "cycles {} evaluated {} in_conflict {} eval_failed {} suppressed {} by area {} hidden again {}",
        seen.cycles,
        seen.evaluated,
        seen.in_conflict,
        seen.eval_failed,
        seen.suppressed,
        seen.receipts_by_area,
        seen.hidden_again
    );
}

// REQ: OA-CA-011
#[test]
fn the_sort_takes_the_key_table_when_it_holds_the_candidates_and_the_comparator_beyond() {
    // The table holds exactly the candidates (the boundary: `<=`), one fewer (comparator) and
    // many more; all three leave the candidates in the one total order.
    let c = CaConfig {
        max_candidates: 64,
        ..config()
    };
    let mut g = Lcg(7);
    let rows = make_rows(&mut g, Kind::Hubs, &ca_new(&c).unwrap());
    let run = |keys: Option<usize>| {
        let mut r = rig(&c, 64);
        if let Some(k) = keys {
            r.st.sort_keys = Vec::with_capacity(k);
            r.st.sort_keys_max = k;
        }
        let out = crate::cycle::ca_cycle(
            &mut r.st,
            10 * S,
            &rows,
            &mut r.alerts,
            &mut r.events,
            &mut r.net,
        );
        (out, r.st.cands.clone(), r.st.sort_keys.len())
    };
    let (out, cands, _) = run(None);
    let n = cands.len();
    assert!(n >= 8 && out.stats.candidates > 0, "{n}");
    for k in [n - 1, n, n + 1, 4 * n, 0] {
        let (o, cs, cap) = run(Some(k));
        assert_eq!(o, out, "{k}");
        assert_eq!(cs, cands, "{k}");
        // The table holds the sorted keys when the sort used it, and was not touched when not.
        assert_eq!(cap, if n <= k { n } else { 0 }, "{k}");
    }
}

// REQ: OA-CA-011
#[test]
fn a_frame_is_made_only_for_a_track_whose_pair_is_evaluated() {
    // Two tracks far apart (no pair), a third pair close: after the cycle only the tracks that
    // began an evaluated pair hold a frame.
    let c = config();
    let mut g = Lcg(3);
    let mut rows = Vec::new();
    for (k, (la, lo)) in [(41.0, -88.0), (41.03, -88.0), (10.0, 20.0), (-30.0, 100.0)]
        .into_iter()
        .enumerate()
    {
        let mut o = track(&mut g, la, lo, k as u32 + 1, false);
        o.r95_m = 0.0;
        o.alt_ft = 9_500.0;
        o.vrate_fpm = 0.0;
        o.ground = AIRBORNE;
        o.flags = 0;
        rows.push(o);
    }
    let mut r = rig(&c, 8);
    let out = crate::cycle::ca_cycle(
        &mut r.st,
        10 * S,
        &rows,
        &mut r.alerts,
        &mut r.events,
        &mut r.net,
    );
    assert_eq!(out.stats.evaluated, 1);
    assert_eq!(r.st.frames.len(), 4);
    let made: Vec<bool> = r.st.frames.iter().map(Option::is_some).collect();
    assert_eq!(made, [true, false, false, false]);
    assert_eq!(
        r.st.frames[0],
        Some(oa_geo::aeqd::frame_new(rows[0].lat_deg, rows[0].lon_deg))
    );
}

/// A level, known-altitude, stationary track for the hand-made pairs.
fn still(g: &mut Lcg, lat: f64, lon: f64, addr: u32, alt: f32) -> CaTrack {
    let mut o = track(g, lat, lon, addr, false);
    o.r95_m = 0.0;
    o.alt_ft = alt;
    o.vrate_fpm = 0.0;
    o.ground = AIRBORNE;
    o.flags = 0;
    o
}

/// One cycle over `rows`, held against the reference.
pub(crate) fn both(c: &CaConfig, rows: &[CaTrack]) -> (Rig, CycleOut) {
    let was = before(&rig(c, 64));
    let (r, out) = run_new(c, rows);
    check(&r, &was, rows, &out, "hand-made");
    (r, out)
}

/// The time of the live cycle alone over `rows`, microseconds, and its work for later places.
pub(crate) fn live_us(c: &CaConfig, rows: &[CaTrack]) -> (f64, u64) {
    let mut r = rig(c, 64);
    let start = std::time::Instant::now();
    crate::cycle::ca_cycle(
        &mut r.st,
        10 * S,
        rows,
        &mut r.alerts,
        &mut r.events,
        &mut r.net,
    );
    let us = start.elapsed().as_secs_f64() * 1.0e6;
    (us, crate::ca_totals(&r.st).ahead_work)
}

/// A configuration of one to five overlapping volumes that cut through the traffic [`track`] makes
/// within 0.2 degree of 41 N 88 W ([`cut_about`]).
fn cut_config(g: &mut Lcg) -> CaConfig {
    let mut c = config();
    cut_about(g, &mut c, |g| (g.range(40.8, 41.2), g.range(-88.2, -87.8)));
    c
}

/// Gives `c` one to five overlapping volumes of 4,000 m, 3 NM, 5 NM or 12,000 m, each about a
/// place of `centre`, whose altitude bands cut through the traffic [`track`] makes, over a default of
/// any of them.
pub(crate) fn cut_about(
    g: &mut Lcg,
    c: &mut CaConfig,
    mut centre: impl FnMut(&mut Lcg) -> (f64, f64),
) {
    let minima = [4_000.0, 5_556.0, 9_260.0, 12_000.0];
    c.default_volume = vol(minima[g.below(4) as usize], 300.0);
    c.n_volumes = 1 + g.below(5) as usize;
    for v in c.volumes.iter_mut().take(5) {
        let (lat, lon) = centre(g);
        let (tall, wide) = (g.range(0.02, 0.3), g.range(0.02, 0.3));
        let floor = g.range(8_500.0, 9_800.0);
        let e7 = |deg: f64, limit: f64| (deg.clamp(-limit, limit) * 1e7) as i32;
        *v = Volume {
            area: Area::Box {
                lat_min_e7: e7(lat - tall, 90.0),
                lat_max_e7: e7(lat + tall, 90.0),
                lon_min_e7: e7(lon - wide, 180.0),
                lon_max_e7: e7(lon + wide, 180.0),
            },
            alt_lo_ft: floor as i32,
            alt_hi_ft: (floor + g.range(50.0, 1_500.0)) as i32,
            ..vol(
                minima[g.below(4) as usize],
                [300.0, 600.0][g.below(2) as usize],
            )
        };
    }
}

// Derivation: the oracle's minimum of a pair is written apart from the cycle's, and the limit of
// an open alert is in what the two are compared by. The traffic holds alerts whose limit, the
// horizontal or the vertical, is over the midpoint's, by an aircraft's own place alone.
// REQ: OA-CA-008, OA-CA-011, OA-CA-070
#[test]
fn the_minimum_of_a_pair_equals_the_oracles_over_overlapping_volumes_and_bands() {
    let (mut over_midpoint, mut at_midpoint) = (0, 0);
    let (mut taller, mut as_tall) = (0, 0);
    for seed in 0..1_500u64 {
        let mut g = Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let c = cut_config(&mut g);
        let rows: Vec<CaTrack> = (1..=24)
            .map(|addr| {
                let (lat, lon) = (g.range(40.8, 41.2), g.range(-88.2, -87.8));
                let mut o = track(&mut g, lat, lon, addr, true);
                if g.below(10) == 0 {
                    o.flags |= F_SEP_INELIGIBLE;
                }
                o
            })
            .collect();
        let (r, _) = both(&c, &rows);
        for a in ca_open(&r.st) {
            let of = |addr| r.st.obs.iter().find(|o| o.addr == addr).unwrap();
            let (x, y) = (of(a.addr_a), of(a.addr_b));
            let alt = Some(f64::from(a.alt_ft)).filter(|z| z.is_finite());
            let middle = crate::volume_minima(&c, a.lat_e7, a.lon_e7, alt);
            let unsure = [x, y].map(|o| o.flags & (F_COAST | F_UNCERTAIN) != 0);
            let allowed = unsure.iter().filter(|u| **u).count() as f64 * COAST_V_ALLOWANCE_FT;
            if a.v_eff_ft.is_finite() {
                if f64::from(a.v_eff_ft) - allowed > middle.1 + 1.0 {
                    taller += 1;
                } else {
                    as_tall += 1;
                }
            }
            if (x.flags | y.flags) & F_SEP_INELIGIBLE != 0 {
                continue;
            }
            let given = f64::from(a.h_eff_m) - f64::from(x.r95_m) - f64::from(y.r95_m);
            if given > middle.0 + 1.0 {
                over_midpoint += 1;
            } else {
                at_midpoint += 1;
            }
        }
    }
    assert!(
        over_midpoint > 500 && at_midpoint > 500,
        "{over_midpoint} {at_midpoint}"
    );
    assert!(taller > 500 && as_tall > 500, "{taller} {as_tall}");
}

/// A configuration whose largest vertical minimum (5,000 ft, in a band the pairs do not reach) lets a
/// pair 1,000 ft apart through the grid, while the default (300 ft) is what the pair gets.
fn tall_config() -> CaConfig {
    let mut c = config();
    c.volumes[0] = Volume {
        alt_lo_ft: 90_000,
        ..vol(5_000.0, 5_000.0)
    };
    c.n_volumes = 1;
    c
}

// REQ: OA-CA-011
#[test]
fn a_pair_whose_vertical_loss_is_empty_skips_the_velocity_conversions_at_its_edge_exactly() {
    // Level pair, 2 km apart, inside the horizontal limit. Altitude gap 300 ft is not inside the
    // 300 ft limit (strict): no conflict; 299 ft is: a conflict.
    for (gap, conflict) in [
        (301.0f32, false),
        (300.0, false),
        (299.0, true),
        (0.0, true),
    ] {
        let mut g = Lcg(5);
        let rows = [
            still(&mut g, 41.0, -88.0, 1, 9_000.0),
            still(&mut g, 41.018, -88.0, 2, 9_000.0 + gap),
        ];
        let (r, out) = both(&tall_config(), &rows);
        assert_eq!(out.stats.evaluated, 1, "{gap}");
        assert_eq!(out.stats.in_conflict, u64::from(conflict), "{gap}");
        // The conversion at the origin was made only when the pair was not skipped.
        assert_eq!(r.st.origin_vel[0].is_some(), conflict, "{gap}");
        assert!(r.st.frames[0].is_some(), "{gap}");
    }
}

// REQ: OA-CA-011
#[test]
fn the_vertical_skip_is_not_taken_when_a_rate_or_altitude_is_unknown() {
    for (alt, rate) in [(f32::NAN, 0.0f32), (9_000.0 + 1_000.0, f32::NAN)] {
        let mut g = Lcg(6);
        let mut a = still(&mut g, 41.0, -88.0, 1, 9_000.0);
        let mut b = still(&mut g, 41.018, -88.0, 2, alt);
        a.vrate_fpm = 0.0;
        b.vrate_fpm = rate;
        let (r, out) = both(&tall_config(), &[a, b]);
        // The horizontal-only test: in conflict, flagged, and the conversion was made.
        assert_eq!(out.stats.in_conflict, 1);
        assert_eq!(
            out.stats.alt_unknown_pairs + out.stats.rate_unknown_pairs,
            1
        );
        assert!(r.st.origin_vel[0].is_some());
    }
}

// REQ: OA-CA-011
#[test]
fn the_chart_guard_of_the_skip_is_inclusive_at_ten_thousand_kilometres() {
    use crate::cycle::{chart_holds, CHART_HOLDS_M};
    assert_eq!(CHART_HOLDS_M, 1.0e7);
    assert!(chart_holds(0.0));
    assert!(chart_holds(CHART_HOLDS_M));
    assert!(chart_holds(CHART_HOLDS_M * (1.0 - f64::EPSILON)));
    assert!(!chart_holds(CHART_HOLDS_M * (1.0 + f64::EPSILON)));
    assert!(!chart_holds(f64::INFINITY));
    assert!(!chart_holds(f64::NAN));
}

// REQ: OA-CA-011
#[test]
fn the_origin_velocity_of_a_track_is_the_one_the_conversion_gives_at_the_antimeridian_and_poles() {
    // Tracks over the antimeridian, at both poles and on the equator, each near another: every
    // pair is evaluated (known altitudes inside the limit) and each track's cached velocity is the
    // direct conversion in its own frame, bit for bit.
    let spots = [
        (0.0, 179.9995),
        (0.0, -179.9995),
        (89.9999, 10.0),
        (89.9999, -170.0),
        (-89.9999, 10.0),
        (-89.9999, 100.0),
        (60.0, 179.9999),
        (60.0, -179.9999),
    ];
    let mut g = Lcg(8);
    let mut rows = Vec::new();
    for (k, (la, lo)) in spots.into_iter().enumerate() {
        let mut o = still(&mut g, la, lo, k as u32 + 1, 9_000.0);
        o.vel_east_mps = 120.0 + 7.0 * k as f32;
        o.vel_north_mps = -90.0 + 11.0 * k as f32;
        rows.push(o);
    }
    let mut c = config();
    c.grid_band_m = 40_000.0;
    let (r, out) = both(&c, &rows);
    assert!(out.stats.evaluated >= 3, "{}", out.stats.evaluated);
    let mut checked = 0;
    for (k, o) in r.st.obs.iter().enumerate() {
        if let Some(Some(v)) = r.st.origin_vel[k] {
            let f = oa_geo::aeqd::frame_new(o.lat_deg, o.lon_deg);
            let d = oa_geo::aeqd::try_frame_from_true_velocity_at(
                &f,
                0.0,
                0.0,
                f64::from(o.vel_east_mps),
                f64::from(o.vel_north_mps),
            )
            .unwrap();
            assert_eq!(
                [v.0.to_bits(), v.1.to_bits()],
                [d.0.to_bits(), d.1.to_bits()]
            );
            checked += 1;
        }
    }
    assert!(checked >= 3, "{checked}");
}

/// A fixed set of tracks and a cycle at each budget about the candidate count.
fn budget_rows() -> (CaConfig, Vec<CaTrack>) {
    let c = config();
    let mut g = Lcg(11);
    let rows = make_rows(&mut g, Kind::Hubs, &ca_new(&c).unwrap());
    (c, rows)
}

// REQ: OA-CA-011
#[test]
fn the_partial_sort_gives_the_oracles_cycle_below_at_and_above_the_budget() {
    let (c, rows) = budget_rows();
    let (_, full) = both(&c, &rows);
    let n = full.stats.candidates as usize;
    assert!(n >= 20, "{n}");
    for budget in [1, 2, n / 2, n - 1, n, n + 1, 3 * n] {
        let mut c = c;
        c.eval_budget = budget;
        let (r, out) = both(&c, &rows);
        assert_eq!(
            out.stats.evaluated + out.stats.eval_failed,
            n.min(budget) as u64,
            "{budget}"
        );
        assert_eq!(
            out.stats.not_evaluated,
            (n - n.min(budget)) as u64,
            "{budget}"
        );
        assert_eq!(r.st.cands.len(), n, "{budget}");
    }
}

// REQ: OA-CA-011
#[test]
fn the_partial_sort_orders_the_prefix_and_keeps_every_item() {
    use crate::cycle::order_first;
    let mut g = Lcg(13);
    for len in [0usize, 1, 2, 5, 40] {
        let items: Vec<u32> = (0..len).map(|_| g.below(1_000) as u32).collect();
        let mut want = items.clone();
        want.sort_unstable();
        for n in [0, 1, len.saturating_sub(1), len, len + 1] {
            let mut got = items.clone();
            order_first(&mut got, n, |a, b| a.cmp(b));
            let k = n.min(len);
            assert_eq!(got[..k], want[..k], "{len} {n}");
            let mut rest = got.clone();
            rest.sort_unstable();
            assert_eq!(rest, want, "{len} {n}");
        }
    }
}

// REQ: OA-CA-011
#[test]
fn a_flag_both_tracks_have_is_in_the_alert_once() {
    use crate::types::{AF_COAST, AF_RADAR_ONLY};
    let mut g = Lcg(9);
    let mut a = still(&mut g, 41.0, -88.0, 1, 9_000.0);
    let mut b = still(&mut g, 41.018, -88.0, 2, 9_000.0);
    a.flags = F_COAST | F_RADAR_ONLY;
    b.flags = F_COAST;
    let (r, out) = both(&config(), &[a, b]);
    assert_eq!(out.stats.in_conflict, 1);
    assert_eq!(ca_open(&r.st)[0].flags, AF_COAST | AF_RADAR_ONLY);
}

// REQ: OA-CA-011
#[test]
fn the_partial_sort_compares_less_than_a_whole_sort_and_exactly_as_a_selection_then_a_prefix() {
    use crate::cycle::order_first;
    let mut g = Lcg(17);
    let items: Vec<u32> = (0..500).map(|_| g.below(100_000) as u32).collect();
    type Cmp<'a> = dyn FnMut(&u32, &u32) -> core::cmp::Ordering + 'a;
    let counted = |f: &dyn Fn(&mut Vec<u32>, &mut Cmp)| {
        let mut v = items.clone();
        let mut calls = 0u32;
        f(&mut v, &mut |a, b| {
            calls += 1;
            a.cmp(b)
        });
        calls
    };
    let whole = counted(&|v, c| v.sort_unstable_by(c));
    for n in [1usize, 7, 100, 499, 500, 501] {
        let want = counted(&|v, c| {
            if n < v.len() {
                v.select_nth_unstable_by(n - 1, &mut *c);
                v[..n].sort_unstable_by(&mut *c);
            } else {
                v.sort_unstable_by(c);
            }
        });
        let got = counted(&|v, c| order_first(v, n, c));
        assert_eq!(got, want, "{n}");
        if n >= 500 {
            assert_eq!(got, whole, "{n}");
        }
    }
    assert!(counted(&|v, c| order_first(v, 7, c)) < whole);
}

// REQ: OA-CA-011
#[test]
fn a_coast_or_uncertain_track_widens_the_vertical_limit_by_the_allowance_once_per_track() {
    // Level pair 2 km apart, 350 ft apart: outside the 300 ft limit, inside 400 ft (one track
    // flagged) and 500 ft (both), the edges strict.
    for (fa, fb, gap, conflict) in [
        (0, 0, 350.0f32, false),
        (F_COAST, 0, 350.0, true),
        (0, F_COAST, 350.0, true),
        (F_UNCERTAIN, 0, 350.0, true),
        (0, F_UNCERTAIN, 350.0, true),
        (F_COAST, 0, 400.0, false),
        (F_COAST, 0, 399.0, true),
        (F_COAST, F_UNCERTAIN, 500.0, false),
        (F_COAST, F_UNCERTAIN, 499.0, true),
        (F_COAST | F_UNCERTAIN, 0, 450.0, false),
        (F_COAST | F_UNCERTAIN, 0, 399.0, true),
    ] {
        let mut g = Lcg(10);
        let mut a = still(&mut g, 41.0, -88.0, 1, 9_000.0);
        let mut b = still(&mut g, 41.018, -88.0, 2, 9_000.0 + gap);
        a.flags = fa;
        b.flags = fb;
        let (_, out) = both(&tall_config(), &[a, b]);
        assert_eq!(
            out.stats.in_conflict,
            u64::from(conflict),
            "{fa} {fb} {gap}"
        );
    }
}

/// One cycle alone.
fn run_new(c: &CaConfig, rows: &[CaTrack]) -> (Rig, CycleOut) {
    let mut r = rig(c, 64);
    let out = crate::cycle::ca_cycle(
        &mut r.st,
        10 * S,
        rows,
        &mut r.alerts,
        &mut r.events,
        &mut r.net,
    );
    (r, out)
}

// REQ: OA-CA-010, OA-CA-011
#[test]
fn a_big_airport_gives_the_references_alerts() {
    // Rows stacked in altitude over a small area: the comparison is inside `both`, and the vertical
    // skip and the ground exclusion are both taken.
    let (mut skipped, mut grounded, mut conflicts) = (0, 0, 0);
    for seed in 0..40u64 {
        let mut g = Lcg(1_000 + seed);
        let mut c = config();
        c.grid_band_m = [5_000.0, 10_000.0, 40_000.0][(seed % 3) as usize];
        let rows = make_rows(&mut g, Kind::Airport, &ca_new(&c).unwrap());
        let (r, out) = both(&c, &rows);
        assert_eq!(out.stats.tracks_unscanned, 0, "{seed}");
        skipped += out.stats.pairs_skipped_vertical;
        grounded += out.stats.ground_excluded;
        conflicts += out.stats.in_conflict;
        assert!(!r.st.cands.is_empty(), "{seed}");
    }
    assert!(skipped > 1_000 && grounded > 1_000 && conflicts > 100);
}

// REQ: OA-CA-010, OA-CA-011
#[test]
fn a_few_fast_tracks_leave_the_windows_of_the_rest_alone() {
    // Over a hundred aircraft in a few degrees, up to forty-five of them fast or uncertain: the
    // reference's alerts and pairs (the comparison inside `both`). The tracks that are not fast are
    // searched with a reach of their own.
    let (mut some_fast, mut cycles) = (0u64, 0u64);
    for seed in 0..60u64 {
        let mut g = Lcg(5_000 + seed);
        let mut c = config();
        c.grid_band_m = [5_000.0, 10_000.0, 40_000.0][(seed % 3) as usize];
        let rows = make_rows(&mut g, Kind::Fast, &ca_new(&c).unwrap());
        let (r, _) = both(&c, &rows);
        let (cut, vslow, rslow) = crate::grid::reach_of_slow(&r.st);
        let fast = (0..r.st.obs.len())
            .filter(|&k| crate::grid::weight(&r.st, r.st.speed[k], r.st.obs[k].r95_m) > cut)
            .count();
        assert!(fast <= crate::grid::FAST_TRACKS, "{seed}: {fast} fast");
        if fast > 0 {
            some_fast += 1;
            // The reach of the rest is under the reach of all.
            let vmax = r.st.speed.iter().copied().fold(0.0f64, f64::max);
            assert!(vslow <= vmax && rslow <= 20_000.0, "{seed}");
        }
        cycles += 1;
    }
    assert!(some_fast > 40, "{some_fast} of {cycles}");
}

// REQ: OA-CA-010, OA-CA-011
#[test]
fn the_window_of_a_track_that_is_not_fast_holds_every_pair_it_finds_and_no_more_than_before() {
    // For every pair of tracks that are not fast: exactly one of the two finds it, the one that
    // weighs more (the lower number if alike); the radius that finder's window is made for is at
    // least the accepted radius of the pair (so the window holds it), and at most the radius from
    // the largest speed and 95 % radius of those tracks (what the window was made for before).
    let (mut checked, mut tighter) = (0u64, 0u64);
    for seed in 0..60u64 {
        let mut g = Lcg(7_000 + seed);
        let mut c = config();
        c.grid_band_m = [5_000.0, 10_000.0, 40_000.0][(seed % 3) as usize];
        let rows = make_rows(&mut g, Kind::Fast, &ca_new(&c).unwrap());
        let (r, _) = both(&c, &rows);
        let st = &r.st;
        let (cut, vslow, rslow) = crate::grid::reach_of_slow(st);
        let weight = |k: usize| crate::grid::weight(st, st.speed[k], st.obs[k].r95_m);
        let slow: Vec<usize> = (0..st.obs.len()).filter(|&k| weight(k) <= cut).collect();
        for &i in &slow {
            let (vi, ri) = (st.speed[i], f64::from(st.obs[i].r95_m));
            let search = crate::grid::slow_search_radius(st, vi, ri, vslow, rslow, weight(i));
            let wide = crate::grid::cheap_radius(st, vi, vslow, ri, rslow);
            assert!(search <= wide, "{seed}: {search} over {wide}");
            // The radius is exactly twice the weight and the horizontal minimum, the flat
            // test's margin and the slack, or the wide one where that is less.
            let own = (2.0 * weight(i) + st.h_max_m) * 1.02 * (1.0 + 1e-9);
            assert_eq!(search, wide.min(own), "{seed}");
            tighter += u64::from(search < wide);
            for &j in &slow {
                if i == j {
                    assert!(!crate::grid::finds_slow_pair(weight(i), i, weight(j), j));
                    continue;
                }
                let finds = crate::grid::finds_slow_pair(weight(i), i, weight(j), j);
                assert_ne!(
                    finds,
                    crate::grid::finds_slow_pair(weight(j), j, weight(i), i),
                    "{seed}: {i} {j}"
                );
                if finds {
                    let pair = crate::grid::cheap_radius(
                        st,
                        vi,
                        st.speed[j],
                        ri,
                        f64::from(st.obs[j].r95_m),
                    );
                    assert!(search >= pair, "{seed}: {search} under {pair}");
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 50_000 && tighter > 1_000, "{checked} {tighter}");
}

// REQ: OA-CA-010, OA-CA-011
#[test]
fn the_pair_that_finds_a_pair_is_the_heavier_and_alike_the_lower_number() {
    use crate::grid::finds_slow_pair as finds;
    assert!(finds(2.0, 5, 1.0, 9) && finds(2.0, 9, 1.0, 5));
    assert!(!finds(1.0, 5, 2.0, 9) && !finds(1.0, 9, 2.0, 5));
    // Alike: the lower number finds it, and no track finds itself.
    assert!(finds(1.5, 5, 1.5, 9) && !finds(1.5, 9, 1.5, 5) && !finds(1.5, 5, 1.5, 5));
    // A weight that is NaN is found by neither (such a pair is never within its radius).
    assert!(!finds(f64::NAN, 1, 1.0, 2) && !finds(1.0, 1, f64::NAN, 2));
}

// REQ: OA-CA-010, OA-CA-011
#[test]
fn a_pair_of_the_heaviest_tracks_that_are_not_fast_is_found_at_the_edge_of_its_window() {
    // Forty fast tracks far to the north make the pair the tracks that are not fast. In the first
    // case the two weigh the same (an 8 km 95 % radius at 250 m/s), so the lower number finds it
    // with a window made for exactly the pair's radius; in the second the second track is the
    // heavier and finds it. The second track is 0.5 % beyond the radius, in the margin, at every
    // position in a cell, along a parallel and a meridian. The oracle finds it (the comparison
    // inside `both`); so must this.
    let mut found = 0;
    for (va, ra, reach) in [
        (
            250.0f32,
            8_000.0f32,
            120.0 * (250.0 + 250.0) + 5_000.0 + 8_000.0 + 8_000.0,
        ),
        (
            200.0,
            1_000.0,
            120.0 * (200.0 + 250.0) + 5_000.0 + 1_000.0 + 8_000.0,
        ),
    ] {
        for dir in 0..2 {
            for step in 0..260 {
                let mut g = Lcg(43);
                let c = config();
                let d = reach * 1.005;
                let (la, lo) = (0.003 * f64::from(step), 0.0004 * f64::from(step));
                let per_deg = 111_194.9;
                let (lb, lc) = if dir == 0 {
                    (la, lo + d / per_deg)
                } else {
                    (la + d / per_deg, lo)
                };
                let mut a = still(&mut g, la, lo, 1, 9_000.0);
                let mut b = still(&mut g, lb, lc, 2, 9_000.0);
                a.r95_m = ra;
                a.vel_east_mps = va;
                b.r95_m = 8_000.0;
                b.vel_east_mps = 250.0;
                let mut rows = vec![a, b];
                for k in 0..40u32 {
                    let mut f = still(&mut g, 55.0 + 0.01 * f64::from(k), 30.0, 10 + k, 30_000.0);
                    f.vel_east_mps = 330.0;
                    rows.push(f);
                }
                let (r, _) = both(&c, &rows);
                let (cut, _, _) = crate::grid::reach_of_slow(&r.st);
                assert!(
                    crate::grid::weight(&r.st, r.st.speed[0], r.st.obs[0].r95_m) <= cut
                        && crate::grid::weight(&r.st, r.st.speed[1], r.st.obs[1].r95_m) <= cut
                );
                found += r.st.cands.iter().filter(|k| (k.i, k.j) == (0, 1)).count();
            }
        }
    }
    assert!(found > 800, "{found}");
}

// REQ: OA-CA-010
#[test]
fn the_fast_tracks_are_those_of_the_greatest_look_ahead_speed_plus_radius() {
    use crate::grid::{reach_of_slow, weight, FAST_TRACKS};
    // Speed and 95 % radius in turn the larger part of the reach, 40 tracks, the reach of each
    // worked out here from the look-ahead (120 s) and the speed and radius the track has.
    let c = config();
    let mut g = Lcg(61);
    for case in 0..30u32 {
        let rows: Vec<CaTrack> = (0..40u32)
            .map(|k| {
                let mut t = still(&mut g, 0.02 * f64::from(k), f64::from(case), k + 1, 9_000.0);
                t.vel_east_mps = g.range(0.0, 300.0) as f32;
                t.r95_m = g.range(0.0, 19_000.0) as f32;
                t
            })
            .collect();
        let (r, _) = both(&c, &rows);
        let (cut, _, _) = reach_of_slow(&r.st);
        let reach: Vec<f64> = rows
            .iter()
            .map(|t| 120.0 * f64::from(t.vel_east_mps.abs()) + f64::from(t.r95_m))
            .collect();
        let mut sorted = reach.clone();
        sorted.sort_by(|a, b| b.partial_cmp(a).unwrap());
        // The cut is the 33rd largest reach; the tracks above it are the 32 largest.
        assert!(
            (cut - sorted[FAST_TRACKS]).abs() <= 1e-6 * cut,
            "{case}: {cut}"
        );
        let mut expect: Vec<usize> = (0..40)
            .filter(|&k| reach[k] > sorted[FAST_TRACKS] + 1e-6)
            .collect();
        let mut got: Vec<usize> = (0..r.st.obs.len())
            .filter(|&k| weight(&r.st, r.st.speed[k], r.st.obs[k].r95_m) > cut)
            .collect();
        // Tracks are in address order, the order they were given.
        expect.sort_unstable();
        got.sort_unstable();
        assert_eq!(got, expect, "{case}");
        assert_eq!(got.len(), FAST_TRACKS, "{case}");
    }
}

// REQ: OA-CA-010, OA-CA-011
#[test]
fn a_pair_just_inside_the_margin_of_the_radius_is_found_wherever_it_lies_in_its_cell() {
    // Two tracks that can each close the whole look-ahead (250 m/s, 120 s): the pair radius is
    // 65 km and a pair is accepted to 1 % more. A pair 0.5 % beyond the radius is in the margin,
    // both along a parallel and along a meridian, and the first track is moved across a cell so
    // that some positions have the second at the very edge of the window. `both` looks at every pair.
    let mut found = 0;
    for dir in 0..2 {
        for step in 0..260 {
            let mut g = Lcg(41);
            let c = config();
            let reach = 120.0 * (250.0 + 250.0) + 5_000.0;
            let d = reach * 1.005;
            let (la, lo) = (0.003 * f64::from(step), 0.0004 * f64::from(step));
            let per_deg = 111_194.9;
            let (lb, lc) = if dir == 0 {
                (la, lo + d / per_deg)
            } else {
                (la + d / per_deg, lo)
            };
            let mut a = still(&mut g, la, lo, 1, 9_000.0);
            let mut b = still(&mut g, lb, lc, 2, 9_000.0);
            for t in [&mut a, &mut b] {
                t.vel_east_mps = 250.0;
                t.vel_north_mps = 0.0;
            }
            let (r, out) = both(&c, &[a, b]);
            found += out.stats.candidates;
            let _ = r;
        }
    }
    // Most of the positions are inside the radius margin.
    assert!(found > 400, "{found}");
}

// REQ: OA-CA-010
#[test]
fn the_fast_tracks_are_the_widest_reaching_and_no_more_than_the_limit() {
    use crate::grid::{reach_of_slow, weight, FAST_TRACKS};
    let c = config();
    let mut g = Lcg(33);
    // Up to the limit, no track is fast: the reach of the rest is the reach of all.
    for n in [0usize, 1, FAST_TRACKS - 1, FAST_TRACKS] {
        let rows: Vec<CaTrack> = (0..n)
            .map(|k| track(&mut g, 0.01 * k as f64, 0.0, k as u32 + 1, true))
            .collect();
        let (r, _) = both(&c, &rows);
        let (cut, vslow, _) = reach_of_slow(&r.st);
        assert_eq!(cut, f64::INFINITY, "{n} tracks");
        let vmax = r.st.speed.iter().copied().fold(0.0f64, f64::max);
        assert_eq!(vslow, vmax, "{n} tracks");
    }
    // One more than the limit: exactly the limit's worth are fast, the widest reaching, and the
    // rest are not (a tie at the cut is not fast).
    let rows: Vec<CaTrack> = (0..=FAST_TRACKS)
        .map(|k| {
            let mut t = still(&mut g, 0.01 * k as f64, 0.0, k as u32 + 1, 9_000.0);
            t.vel_east_mps = (10 * k) as f32;
            t
        })
        .collect();
    let (r, _) = both(&c, &rows);
    let (cut, vslow, _) = reach_of_slow(&r.st);
    let fast: Vec<usize> = (0..r.st.obs.len())
        .filter(|&k| weight(&r.st, r.st.speed[k], r.st.obs[k].r95_m) > cut)
        .collect();
    assert_eq!(fast.len(), FAST_TRACKS);
    // The slowest track is the one that is not fast, and the reach of the rest is its speed.
    assert_eq!(vslow, 0.0);
    assert!(!fast.contains(&0));
    // Equal reach at the cut: tracks 1 and 2 alike in speed leave both at the cut, not fast.
    let mut alike = rows.clone();
    for t in &mut alike {
        t.vel_east_mps = 100.0;
    }
    let (r, _) = both(&c, &alike);
    let (cut, vslow, _) = reach_of_slow(&r.st);
    assert!(r
        .st
        .obs
        .iter()
        .enumerate()
        .all(|(k, o)| weight(&r.st, r.st.speed[k], o.r95_m) <= cut));
    assert_eq!(vslow, r.st.speed.iter().copied().fold(0.0f64, f64::max));
}

// REQ: OA-CA-010, OA-CA-011
#[test]
fn the_scan_pays_one_unit_for_a_run_of_cells_and_one_for_each_track_met_in_it() {
    // One level, still track at the equator: the window is the band of the track and one either
    // side (three band steps), one run of cells in each (three searches), and the track itself
    // met once. Two at one position: each meets both.
    let mut g = Lcg(21);
    let one = [still(&mut g, 0.0, 0.0, 1, 9_000.0)];
    let (_, out) = both(&config(), &one);
    assert_eq!(out.stats.grid_work, 3 + 3 + 1);
    let two = [one[0], still(&mut g, 0.0, 0.0, 2, 9_000.0)];
    let (_, out) = both(&config(), &two);
    assert_eq!(out.stats.grid_work, 2 * (3 + 3 + 2));
    assert_eq!(out.stats.candidates, 1);
    // Across the antimeridian the window of each band is two runs of cells, one either side.
    let across = [
        still(&mut g, 0.0, 179.99, 1, 9_000.0),
        still(&mut g, 0.0, -179.99, 2, 9_000.0),
    ];
    let (_, out) = both(&config(), &across);
    assert_eq!(out.stats.candidates, 1);
    let (_, one_across) = both(&config(), &across[..1]);
    assert_eq!(one_across.stats.grid_work, 3 + 2 * 3 + 1);
}

// REQ: OA-CA-010, OA-CA-011
#[test]
fn a_band_at_the_pole_whose_window_is_every_cell_finds_the_pair_near_and_not_the_far_one() {
    // Close to the pole the window of a band is all its cells (one run from the first): the pair
    // 0.4 km apart is found, the track across the pole (22 km away) is not paired.
    let mut g = Lcg(22);
    let rows = [
        still(&mut g, 89.9, 10.0, 1, 9_000.0),
        still(&mut g, 89.9, 12.0, 2, 9_000.0),
        still(&mut g, 89.9, -170.0, 3, 9_000.0),
    ];
    let (r, out) = both(&config(), &rows);
    assert_eq!(out.stats.candidates, 1, "{:?}", r.st.cands);
    assert_eq!((r.st.cands[0].i, r.st.cands[0].j), (0, 1));
}

// REQ: OA-CA-010, OA-CA-011
#[test]
fn a_work_budget_at_the_whole_scan_reaches_every_track_and_one_below_does_not() {
    let mut g = Lcg(23);
    let mut c = config();
    let rows = make_rows(&mut g, Kind::Airport, &ca_new(&c).unwrap());
    let (reference, full) = run_new(&c, &rows);
    let w = full.stats.grid_work;
    assert!(w > 1_000 && full.stats.tracks_unscanned == 0, "{w}");
    let n = reference.st.obs.len();
    let mut want = reference.st.cands.clone();
    want.sort_unstable();
    for budget in [w, w - 1, w - 2, w + 1, w / 2, 1, 2, 7] {
        c.work_budget = budget;
        let (r, out) = run_new(&c, &rows);
        let s = out.stats;
        if budget >= w {
            assert_eq!((s.grid_work, s.tracks_unscanned), (w, 0), "{budget}");
            assert_eq!(out.work_short, 0, "{budget}");
        } else {
            // The scan stops with the budget spent exactly, on the track it stood at.
            assert_eq!(s.grid_work, budget, "{budget}");
            assert!(s.tracks_unscanned >= 1, "{budget}");
            assert_eq!(out.work_short, s.tracks_unscanned, "{budget}");
            let stood = n - s.tracks_unscanned as usize;
            let mut got = r.st.cands.clone();
            got.sort_unstable();
            // The track that finds a pair is the higher of the two if that one is fast and the
            // lower is not, or if neither is and it weighs more, else the lower. Every pair found by a track before it, and none that
            // is not in the whole scan's, and none found by a track after it.
            let (cut, _, _) = crate::grid::reach_of_slow(&reference.st);
            let fast = |k: u32| {
                let k = k as usize;
                crate::grid::weight(
                    &reference.st,
                    reference.st.speed[k],
                    reference.st.obs[k].r95_m,
                ) > cut
            };
            let weight = |k: u32| {
                let k = k as usize;
                crate::grid::weight(
                    &reference.st,
                    reference.st.speed[k],
                    reference.st.obs[k].r95_m,
                )
            };
            let finder = |k: &Cand| {
                let (i, j) = (k.i, k.j);
                let by_j = (fast(j) && !fast(i))
                    || (!fast(i)
                        && !fast(j)
                        && crate::grid::finds_slow_pair(
                            weight(j),
                            j as usize,
                            weight(i),
                            i as usize,
                        ));
                if by_j {
                    j
                } else {
                    i
                }
            } as usize;
            assert!(
                got.iter().all(|k| want.binary_search(k).is_ok()),
                "{budget}"
            );
            assert!(got.iter().all(|k| finder(k) <= stood), "{budget}");
            assert!(
                want.iter()
                    .filter(|k| finder(k) < stood)
                    .all(|k| got.binary_search(k).is_ok()),
                "{budget}"
            );
            // Whichever finds it, a pair with an unreached track in it has a track at or after
            // `stood`, so an alert of it is kept alive (its address is at or after the first
            // unscanned one's).
            assert!(
                want.iter()
                    .filter(|k| got.binary_search(k).is_err())
                    .all(|k| k.j as usize >= stood),
                "{budget}"
            );
        }
    }
}

// REQ: OA-CA-010, OA-CA-011
#[test]
fn the_vertical_skip_is_exact_at_the_distance_the_pair_can_close_in_the_look_ahead() {
    // The largest vertical limit is 5,000 ft and the look-ahead 120 s. A pair closing at 1,200
    // ft/min (20 ft/s) closes 2,400 ft in the look-ahead: 7,400 ft apart it is just inside the
    // limit at the end (kept), 1 ft more it never is (skipped). Either order, either track
    // closing, and 100 ft more for each flagged track.
    let kept = |gap: f32, up: bool, fa: u8, fb: u8| {
        let mut g = Lcg(24);
        let (mut a, mut b) = (
            still(&mut g, 41.0, -88.0, 1, 9_000.0),
            still(&mut g, 41.018, -88.0, 2, 9_000.0 + gap),
        );
        // `b` is above `a`: it descends, or `a` climbs.
        if up {
            a.vrate_fpm = 1_200.0;
        } else {
            b.vrate_fpm = -1_200.0;
        }
        (a.flags, b.flags) = (fa, fb);
        let (_, out) = both(&tall_config(), &[a, b]);
        assert_eq!(out.stats.candidates + out.stats.pairs_skipped_vertical, 1);
        out.stats.candidates == 1
    };
    for up in [false, true] {
        for (gap, flags, keeps) in [
            (7_399.0, (0, 0), true),
            (7_400.0, (0, 0), true),
            (7_401.0, (0, 0), false),
            (7_499.0, (F_COAST, 0), true),
            (7_500.0, (F_COAST, 0), true),
            (7_501.0, (F_COAST, 0), false),
            (7_500.0, (0, F_UNCERTAIN), true),
            (7_501.0, (0, F_UNCERTAIN), false),
            (7_600.0, (F_COAST, F_UNCERTAIN), true),
            (7_601.0, (F_COAST, F_UNCERTAIN), false),
        ] {
            assert_eq!(
                kept(gap, up, flags.0, flags.1),
                keeps,
                "{gap} {up} {flags:?}"
            );
        }
    }
    // Level: the gap must be under the limit itself (strict).
    for (gap, keeps) in [(4_999.0, true), (5_000.0, false), (5_001.0, false)] {
        let mut g = Lcg(25);
        let rows = [
            still(&mut g, 41.0, -88.0, 1, 9_000.0),
            still(&mut g, 41.018, -88.0, 2, 9_000.0 + gap),
        ];
        let (_, out) = both(&tall_config(), &rows);
        assert_eq!(out.stats.candidates == 1, keeps, "{gap}");
        assert_eq!(out.stats.pairs_skipped_vertical == 1, !keeps, "{gap}");
    }
}
