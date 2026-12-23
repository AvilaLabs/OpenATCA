//! Tests of the minimum safe altitude warning. Every value here is made up for the test (no FAA
//! or facility value). The Guam scenario is SYNTHETIC: it models the kind of approach flown by
//! Korean Air 801 in 1997 (an early descent onto rising terrain), not its recorded track.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_msaw::calc::{
    alt_floor_ft, corridor_hit_ft, corridor_hit_linear, deg_to_e7, grade_of, lon_diff_e7,
    lowest_alt_ft, predicted_alt_ft, sample_points, sample_span_s, sample_time_s, violation_time_s,
    wrap_lon_deg, PathStart,
};
use oa_msaw::*;
use oa_safety::inhibit::{
    inhibit_config_none, inhibit_create, inhibits_new, inhibits_slice, suppressed_log, text_of,
    track_inhibit_create, InhibitConfig, InhibitRequest, InhibitTable, TrackCase,
    TrackInhibitRequest, NO_DURATION_LIMIT,
};
use oa_safety::net::{net_status, state_table_new, NetId, NetReport, NetState, Reason, StateTable};

const S: i64 = 1_000_000_000;

fn cfg() -> MsawConfig {
    MsawConfig {
        max_tracks: 64,
        max_open: 8,
        track_budget: 32,
        look_ahead_s: 60.0,
        warning_s: 20.0,
        samples: 13,
        hysteresis_ns: 5 * S,
        terrain_clearance_ft: 500,
        obstacle_clearance_ft: 500,
        max_speed_mps: 400.0,
        wide_degrade_share: 0.5,
        approach_allowance_ft: 300,
        approach_min_clearance_ft: 100,
        departure_min_clearance_ft: 100,
        velocity_uncertainty_mps: 5.0,
        max_altitude_age_s: 12.0,
        stale_hold_s: 30.0,
        altitude_loss_degrade_share: 0.5,
        terminal_lookahead_s: 15.0,
        capture_heading_deg: 30.0,
        corridors: Box::default(),
    }
}

fn blank_corridor() -> Corridor {
    Corridor {
        kind: CK_APPROACH,
        thr_lat_e7: 0,
        thr_lon_e7: 0,
        out_bearing_deg: 0.0,
        length_m: 1.0,
        near_half_width_m: 1.0,
        far_half_width_m: 1.0,
        thr_elev_ft: 0,
        faf_alt_ft: 0,
        land_from_m: 0.0,
        pave_half_m: 0.0,
        far_elev_ft: 0,
        path_angle_deg: 3.0,
        tch_ft: 50,
    }
}

/// Sets corridor `i` of a configuration, growing its slice with blank corridors where needed.
fn put_corridor(c: &mut MsawConfig, i: usize, k: Corridor) {
    let mut v = std::mem::take(&mut c.corridors).into_vec();
    if v.len() <= i {
        v.resize(i + 1, blank_corridor());
    }
    v[i] = k;
    c.corridors = v.into_boxed_slice();
}

/// Makes a configuration's slice exactly `n` corridors long (blank ones added).
fn set_corridor_count(c: &mut MsawConfig, n: usize) {
    let mut v = std::mem::take(&mut c.corridors).into_vec();
    v.resize(n, blank_corridor());
    c.corridors = v.into_boxed_slice();
}

struct Rig {
    st: MsawState,
    alerts: AlertLog,
    skips: SkipLog,
    net: StateTable,
    inh: Box<InhibitTable>,
}

fn rig(c: &MsawConfig) -> Rig {
    Rig {
        st: msaw_new(c).unwrap(),
        alerts: alert_log_new(1000).unwrap(),
        skips: skip_log_new(1000).unwrap(),
        net: state_table_new(10 * S, 2 * S).unwrap(),
        inh: Box::new(inhibits_new()),
    }
}

fn tr(addr: u32, lat: f64, lon: f64, ve: f32, vn: f32, alt: f32, vr: f32) -> MsawTrack {
    MsawTrack {
        lat_deg: lat,
        lon_deg: lon,
        addr,
        vel_east_mps: ve,
        vel_north_mps: vn,
        r95_m: 50.0,
        alt_ft: alt,
        vrate_fpm: vr,
        flags: 0,
        ground: AIRBORNE,
        alt_age_s: 0.0,
        alt_change_10s_ft: 0.0,
        ground_ft: f32::NAN,
    }
}

/// One cycle with floors from `world` (terrain, obstacle, chart in feet at a point).
fn cycle(
    r: &mut Rig,
    t: i64,
    rows: &[MsawTrack],
    world: &dyn Fn(i32, i32) -> FloorSample,
) -> CycleOut {
    cycle_with_lookup(r, t, rows, |point| world(point.lat_e7, point.lon_e7))
}

fn cycle_with_lookup(
    r: &mut Rig,
    t: i64,
    rows: &[MsawTrack],
    lookup: impl Fn(&SamplePoint) -> FloorSample,
) -> CycleOut {
    msaw_plan(&mut r.st, t, rows, &mut r.skips);
    let floors: Vec<FloorSample> = msaw_points(&r.st).iter().map(lookup).collect();
    msaw_evaluate(
        &mut r.st,
        &floors,
        &mut r.alerts,
        &mut r.skips,
        &mut r.net,
        &mut r.inh,
    )
}

fn flat(terrain: i32, mva: i32) -> impl Fn(i32, i32) -> FloorSample {
    move |_, _| FloorSample {
        terrain_ft: terrain,
        obstacle_ft: FLOOR_NONE,
        obstacle_covered: true,
        mva_ft: mva,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    }
}

fn state(r: &Rig, t: i64) -> NetState {
    net_status(&r.net, &r.inh, NetId::Msaw, t).state
}

type Edit = fn(&mut MsawConfig);

// REQ: OA-MSAW-001
#[test]
fn a_configuration_out_of_range_is_refused_naming_the_key() {
    assert!(msaw_check(&cfg()).is_ok());
    let cases: [(&str, Edit); 11] = [
        ("max_tracks", |c| c.max_tracks = 0),
        ("max_tracks", |c| c.max_tracks = MAX_TRACKS_LIMIT + 1),
        ("max_open", |c| c.max_open = MAX_OPEN_LIMIT + 1),
        ("track_budget", |c| c.track_budget = 0),
        ("look_ahead_s", |c| c.look_ahead_s = MAX_LOOK_AHEAD_S + 1.0),
        ("look_ahead_s", |c| c.look_ahead_s = f64::NAN),
        ("warning_s", |c| c.warning_s = 61.0),
        ("samples", |c| c.samples = 1),
        ("samples", |c| c.samples = MAX_SAMPLES + 1),
        ("hysteresis_ns", |c| c.hysteresis_ns = 0),
        ("terrain_clearance_ft", |c| c.terrain_clearance_ft = -1),
    ];
    for (key, f) in cases {
        let mut c = cfg();
        f(&mut c);
        let e = msaw_check(&c).unwrap_err();
        assert!(e.starts_with(key), "{key}: {e}");
        assert!(msaw_new(&c).is_err());
    }
    let mut c = cfg();
    c.max_speed_mps = 1000.0;
    c.look_ahead_s = 600.0;
    c.samples = 2;
    assert!(msaw_check(&c).unwrap_err().contains("query radius"));
    let mut c = cfg();
    set_corridor_count(&mut c, 1);
    c.corridors[0].length_m = 0.0;
    assert_eq!(msaw_check(&c).unwrap_err(), "corridor geometry");
    put_corridor(&mut c, 0, north_corridor());
    assert!(msaw_check(&c).is_ok());
    c.corridors[0].faf_alt_ft = MAX_CLEARANCE_FT + 1;
    assert_eq!(msaw_check(&c).unwrap_err(), "corridor elevation");
    set_corridor_count(&mut c, MAX_CORRIDORS + 1);
    assert_eq!(msaw_check(&c).unwrap_err(), "corridors");
    let mut c = cfg();
    c.velocity_uncertainty_mps = -1.0;
    assert_eq!(msaw_check(&c).unwrap_err(), "velocity_uncertainty_mps");
    let mut c = cfg();
    c.approach_min_clearance_ft = -1;
    assert_eq!(msaw_check(&c).unwrap_err(), "approach_min_clearance_ft");
}

// REQ: OA-MSAW-002
#[test]
fn aircraft_on_the_ground_are_excluded_and_counted() {
    let mut r = rig(&cfg());
    let mut g = tr(1, 40.0, -88.0, 0.0, 0.0, 600.0, 0.0);
    g.ground = ON_GROUND;
    let a = tr(2, 40.0, -88.0, 0.0, 100.0, 20_000.0, 0.0);
    let o = cycle(&mut r, S, &[g, a], &flat(500, 2000));
    assert_eq!(o.stats.ground_excluded, 1);
    assert_eq!(o.stats.evaluated, 1);
    assert_eq!(msaw_planned(&r.st).len(), 1);
    assert_eq!(o.stats.violations, 0);
    // The track on the ground is listed, per track.
    assert_eq!(r.skips.items.len(), 1);
    assert_eq!(
        (r.skips.items[0].addr, r.skips.items[0].why),
        (1, SkipWhy::GroundExcluded)
    );
    assert_eq!(o.report, NetReport::Running);
}

// REQ: OA-MSAW-003
#[test]
fn a_track_with_no_altitude_is_counted_and_listed_and_the_net_stays_running() {
    let mut r = rig(&cfg());
    let a = tr(7, 40.0, -88.0, 0.0, 100.0, f32::NAN, f32::NAN);
    let b = tr(8, 40.1, -88.0, 0.0, 100.0, 20_000.0, 0.0);
    let o = cycle(&mut r, S, &[a, b], &flat(500, 2000));
    assert_eq!(o.stats.alt_missing, 1);
    assert_eq!(r.skips.items.len(), 1);
    let s = r.skips.items[0];
    assert_eq!((s.addr, s.why, s.t_ns), (7, SkipWhy::AltitudeMissing, S));
    // A gap of one aircraft, not of the system.
    assert_eq!(o.report, NetReport::Running);
    assert!(matches!(state(&r, S), NetState::Running));
    // The other track was still evaluated.
    assert_eq!(o.stats.evaluated, 1);
}

// REQ: OA-MSAW-004
#[test]
fn no_terrain_or_chart_coverage_is_counted_and_never_treated_as_safe() {
    let mut r = rig(&cfg());
    // A low track, with no terrain coverage at all: no floor, no alert, and said so.
    let a = tr(1, 40.0, -88.0, 0.0, 100.0, 100.0, 0.0);
    let none_t = |_: i32, _: i32| FloorSample {
        terrain_ft: FLOOR_NONE,
        obstacle_ft: FLOOR_NONE,
        obstacle_covered: true,
        mva_ft: 2000,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    };
    let o = cycle(&mut r, S, &[a], &none_t);
    assert_eq!(o.stats.no_coverage, 1);
    assert_eq!(o.stats.violations, 0);
    assert_eq!(r.skips.items[0].why, SkipWhy::NoCoverage);
    assert!(matches!(
        o.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 1,
            ..
        }
    ));
    // No chart coverage is not a shortfall: the chart is not a floor.
    let none_m = |_: i32, _: i32| FloorSample {
        terrain_ft: 0,
        obstacle_ft: FLOOR_NONE,
        obstacle_covered: true,
        mva_ft: FLOOR_NONE,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    };
    let o = cycle(&mut r, 2 * S, &[a], &none_m);
    assert_eq!(o.stats.no_coverage, 0);
    assert_eq!(o.report, NetReport::Running);
    // Coverage that stops partway: the covered points are still judged, and the track is listed.
    let half = |lat: i32, _: i32| {
        if lat < 400_005_000 {
            FloorSample {
                terrain_ft: 0,
                obstacle_ft: FLOOR_NONE,
                obstacle_covered: true,
                mva_ft: 2000,
                gtm_clearance_ft: FLOOR_NONE,
                apt_clearance_ft: FLOOR_NONE,
                apt_ceiling_ft: FLOOR_NONE,
            }
        } else {
            FloorSample {
                terrain_ft: FLOOR_NONE,
                obstacle_ft: FLOOR_NONE,
                obstacle_covered: true,
                mva_ft: FLOOR_NONE,
                gtm_clearance_ft: FLOOR_NONE,
                apt_clearance_ft: FLOOR_NONE,
                apt_ceiling_ft: FLOOR_NONE,
            }
        }
    };
    let o = cycle(&mut r, 3 * S, &[a], &half);
    assert_eq!(o.stats.no_coverage, 1);
    assert_eq!(
        o.stats.violations, 1,
        "the covered part is below the terrain floor"
    );
    assert_ne!(r.alerts.items.len() + msaw_open_len(&r.st), 0);
    let open = msaw_open(&r.st);
    assert_ne!(open[0].flags & AF_PARTIAL_COVERAGE, 0);
}

// REQ: OA-MSAW-005
#[test]
fn over_budget_the_lowest_predicted_altitudes_are_evaluated_first_and_the_rest_counted() {
    let mut c = cfg();
    c.track_budget = 2;
    let mut r = rig(&c);
    let rows: Vec<MsawTrack> = (0..5u32)
        .map(|i| {
            let mut t = tr(
                10 + i,
                40.0 + f64::from(i) * 0.5,
                -88.0,
                0.0,
                50.0,
                8000.0 - 1000.0 * i as f32,
                0.0,
            );
            t.ground_ft = 0.0;
            t
        })
        .collect();
    let o = cycle(&mut r, S, &rows, &flat(0, 1000));
    assert_eq!(o.stats.evaluated, 2);
    assert_eq!(o.stats.over_budget, 3);
    // The two lowest, in address order.
    let kept: Vec<u32> = msaw_planned(&r.st).iter().map(|t| t.addr).collect();
    assert_eq!(kept, vec![13, 14]);
    let mut listed: Vec<u32> = r
        .skips
        .items
        .iter()
        .filter(|s| s.why == SkipWhy::OverBudget)
        .map(|s| s.addr)
        .collect();
    listed.sort_unstable();
    assert_eq!(listed, vec![10, 11, 12]);
    assert_eq!(
        o.report,
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            area: oa_safety::net::Area::Whole,
            count: 3
        }
    );
    // The order is by the altitude predicted at the end of the look-ahead: a higher aircraft
    // descending fast (5,000 ft at -6,000 fpm is at -1,000 ft in a minute) comes before a lower
    // one that is level (3,000 ft), and an equal prediction goes by address.
    let mut c = cfg();
    c.track_budget = 2;
    let mut r = rig(&c);
    let rows = [
        tr(30, 40.0, -88.0, 0.0, 50.0, 3000.0, 0.0),
        tr(31, 40.5, -88.0, 0.0, 50.0, 5000.0, -6000.0),
        tr(32, 41.0, -88.0, 0.0, 50.0, 4000.0, 0.0),
        tr(33, 41.5, -88.0, 0.0, 50.0, 3000.0, 0.0),
    ];
    cycle(&mut r, S, &rows, &flat(0, 1000));
    let kept: Vec<u32> = msaw_planned(&r.st).iter().map(|t| t.addr).collect();
    assert_eq!(
        kept,
        vec![30, 31],
        "the fast descent and the lowest level one; ties by address"
    );
    // Rows past the track capacity are counted too.
    let rows: Vec<MsawTrack> = (0..5u32)
        .map(|i| {
            tr(
                10 + i,
                40.0 + f64::from(i) * 0.5,
                -88.0,
                0.0,
                50.0,
                8000.0,
                0.0,
            )
        })
        .collect();
    let mut c = cfg();
    c.max_tracks = 2;
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &rows, &flat(0, 1000));
    assert_eq!(o.stats.rows_over_capacity, 3);
    assert!(matches!(
        o.report,
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            count: 3,
            ..
        }
    ));
}

/// The synthetic approach: heading north at 100 m/s from latitude 13.40 over a ridge that rises
/// 3,000 ft per 0.1 degree, descending early at 700 ft/min from 2,000 ft.
fn ridge(lat_e7: i32, _lon: i32) -> FloorSample {
    let lat = f64::from(lat_e7) / 1e7;
    let t = ((lat - 13.40) / 0.10 * 3000.0).max(0.0);
    FloorSample {
        terrain_ft: t.ceil() as i32,
        obstacle_ft: FLOOR_NONE,
        obstacle_covered: true,
        mva_ft: 100,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    }
}

fn approach(c: i64) -> MsawTrack {
    let s = c as f64;
    tr(
        801,
        13.40 + 0.0009 * s,
        144.80,
        0.0,
        100.0,
        (2000.0 - 700.0 / 60.0 * s) as f32,
        -700.0,
    )
}

// REQ: OA-MSAW-006
#[test]
fn guam_synthetic_an_early_descent_onto_rising_terrain_alerts_caution_then_warning() {
    let mut r = rig(&cfg());
    for c in 0..40 {
        cycle(&mut r, c * S, &[approach(c)], &ridge);
    }
    msaw_finish(&mut r.st, &mut r.alerts);
    assert_eq!(r.alerts.items.len(), 1);
    let a = r.alerts.items[0];
    assert_eq!(a.addr, 801);
    let caution = a.caution_ns.unwrap();
    let warning = a.warning_ns.unwrap();
    assert_eq!(
        caution, 0,
        "caution at the first cycle: the violation is 38 s ahead"
    );
    assert!(warning > caution && warning <= 25 * S, "warning {warning}");
    assert_eq!(a.peak, Grade::Warning);
    assert_eq!(a.worst_kind, FloorKind::Terrain);
    assert!(a.worst_margin_ft < 0.0);
}

fn inhibit_area(end_ns: i64) -> Box<InhibitTable> {
    let mut t = Box::new(inhibits_new());
    let cfg = InhibitConfig {
        max_duration_ns: [Some(3600 * S); 4],
        max_start_ahead_ns: Some(3600 * S),
        max_extent_e7: Some(20_000_000),
        max_alert_suppression_ns: None,
        allow_military_group_suppression: false,
    };
    let area = [
        (132_000_000, 1_446_000_000),
        (132_000_000, 1_450_000_000),
        (136_000_000, 1_450_000_000),
        (136_000_000, 1_446_000_000),
    ];
    // The ridge is in the area's band; the inhibition is the Guam one: on purpose, for nuisance.
    let r = InhibitRequest {
        net: NetId::Msaw,
        vertices: &area,
        alt_low_ft: -1000,
        alt_high_ft: 20_000,
        start_ns: 0,
        end_ns,
        reason: "NUISANCE ALERTS",
        author: "SUPERVISOR 1",
    };
    inhibit_create(&mut t, &cfg, &r, 0).unwrap();
    t
}

// REQ: OA-MSAW-007
#[test]
fn guam_synthetic_with_an_inhibition_there_is_no_alert_and_the_inhibition_is_visible() {
    let mut r = rig(&cfg());
    r.inh = inhibit_area(30 * S);
    for c in 0..25 {
        cycle(&mut r, c * S, &[approach(c)], &ridge);
    }
    assert!(
        r.alerts.items.is_empty() && msaw_open(&r.st).is_empty(),
        "hidden"
    );
    let t = msaw_totals(&r.st);
    assert!(t.suppressed >= 20, "{}", t.suppressed);
    assert_eq!(t.opened, 0);
    // The net says it is inhibited, and the inhibition is in the output with its end time.
    let s = net_status(&r.net, &r.inh, NetId::Msaw, 24 * S);
    assert_eq!(s.state, NetState::Inhibited);
    assert_eq!(s.inhibitions, 1);
    let i = inhibits_slice(&r.inh);
    assert_eq!(i.len(), 1);
    assert_eq!(i[0].end_ns, 30 * S);
    assert_eq!(text_of(&i[0].reason), "NUISANCE ALERTS");
    // Every hidden violation is recorded against the inhibition's id.
    let log = suppressed_log(&r.inh);
    assert_eq!(log.len() as u64, t.suppressed);
    assert!(log
        .iter()
        .all(|e| e.inhibition_id == i[0].id && e.net == NetId::Msaw));
    // It expires: from its end time on, the same violation alerts.
    let o = cycle(&mut r, 30 * S, &[approach(30)], &ridge);
    assert_eq!(o.stats.suppressed, 0);
    assert_eq!(o.stats.opened, 1);
    assert_eq!(msaw_open(&r.st)[0].peak, Grade::Warning);
}

// REQ: OA-MSAW-007
#[test]
fn an_inhibited_track_is_hidden_while_another_track_on_the_same_ridge_still_alerts() {
    let mut r = rig(&cfg());
    let mut limits = inhibit_config_none();
    limits.max_duration_ns[oa_safety::net::net_index(NetId::Msaw)] = Some(NO_DURATION_LIMIT);
    let request = TrackInhibitRequest {
        net: NetId::Msaw,
        addr: 801,
        case: TrackCase::BelowMinKnown,
        start_ns: 0,
        reason: "LOW LEVEL ROUTE",
        author: "P51",
    };
    let id = track_inhibit_create(&mut r.inh, &limits, &request, 0).unwrap();
    // Two aircraft on the same early descent over the same ridge, 0.01 degree apart in longitude.
    let beside = |c: i64| MsawTrack {
        addr: 802,
        lon_deg: 144.81,
        ..approach(c)
    };
    for c in 0..25 {
        cycle(&mut r, c * S, &[approach(c), beside(c)], &ridge);
    }
    let open = msaw_open(&r.st);
    assert_eq!(open.len(), 1, "one alert, the one of the other track");
    assert_eq!(open[0].addr, 802);
    let totals = msaw_totals(&r.st);
    assert_eq!(totals.opened, 1);
    assert!(totals.suppressed >= 20, "{}", totals.suppressed);
    // Each hidden violation is recorded against the track inhibition's id and address.
    let log = suppressed_log(&r.inh);
    assert!(!log.is_empty());
    assert!(log
        .iter()
        .all(|e| e.inhibition_id == id && e.addr_a == 801 && e.source == 3));
    // Removing it makes the same track alert at once.
    oa_safety::inhibit::inhibit_remove(&mut r.inh, id, "P51", 25 * S).unwrap();
    let o = cycle(&mut r, 25 * S, &[approach(25), beside(25)], &ridge);
    assert_eq!(o.stats.opened, 1);
    assert_eq!(msaw_open(&r.st).len(), 2);
}

// REQ: OA-MSAW-007
#[test]
fn an_inhibition_of_another_net_or_another_band_hides_nothing() {
    let mut r = rig(&cfg());
    // The band is above the aircraft: no suppression.
    let mut t = Box::new(inhibits_new());
    let cfgi = InhibitConfig {
        max_duration_ns: [Some(3600 * S); 4],
        max_start_ahead_ns: Some(3600 * S),
        max_extent_e7: Some(20_000_000),
        max_alert_suppression_ns: None,
        allow_military_group_suppression: false,
    };
    let area = [
        (132_000_000, 1_446_000_000),
        (132_000_000, 1_450_000_000),
        (136_000_000, 1_450_000_000),
        (136_000_000, 1_446_000_000),
    ];
    for (net, lo, hi) in [
        (NetId::ConflictAlert, -1000, 20_000),
        (NetId::Msaw, 10_000, 20_000),
    ] {
        let q = InhibitRequest {
            net,
            vertices: &area,
            alt_low_ft: lo,
            alt_high_ft: hi,
            start_ns: 0,
            end_ns: 100 * S,
            reason: "X",
            author: "Y",
        };
        inhibit_create(&mut t, &cfgi, &q, 0).unwrap();
    }
    r.inh = t;
    let o = cycle(&mut r, S, &[approach(1)], &ridge);
    assert_eq!(o.stats.suppressed, 0);
    assert_eq!(o.stats.opened, 1);
}

// REQ: OA-MSAW-008
#[test]
fn the_floor_is_the_higher_of_terrain_and_obstacle_with_clearances_and_the_chart_is_none() {
    let c = cfg();
    let s = |t, o, m| FloorSample {
        terrain_ft: t,
        obstacle_ft: o,
        obstacle_covered: true,
        mva_ft: m,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    };
    assert_eq!(
        floor_of(&s(1000, FLOOR_NONE, 1200), None, &c),
        Some((1500, FloorKind::Terrain))
    );
    assert_eq!(
        floor_of(&s(1000, 1200, 1200), None, &c),
        Some((1700, FloorKind::Obstacle))
    );
    // The chart altitude is no floor, however high.
    assert_eq!(
        floor_of(&s(1000, 1200, 3000), None, &c),
        Some((1700, FloorKind::Obstacle))
    );
    // A tie goes to the terrain, then the obstacle.
    assert_eq!(
        floor_of(&s(1000, 1000, 1500), None, &c),
        Some((1500, FloorKind::Terrain))
    );
    // No coverage: no floor.
    assert_eq!(floor_of(&s(FLOOR_NONE, 0, 0), None, &c), None);
    assert!(floor_of(&s(0, 0, FLOOR_NONE), None, &c).is_some());
    // No obstacle is not no coverage.
    assert!(floor_of(&s(0, FLOOR_NONE, 0), None, &c).is_some());
}

/// A made-up corridor for a runway end at 40.0 N, 88.0 W landed north: it runs south from the
/// threshold 5 NM (9,260 m), 556 m either side at the threshold widening to 1,852 m; the
/// threshold is 600 ft and the fix is published at 2,250 ft (the 3 degree path at that distance
/// is about 2,245 ft).
fn north_corridor() -> Corridor {
    Corridor {
        kind: CK_APPROACH,
        thr_lat_e7: 400_000_000,
        thr_lon_e7: -880_000_000,
        out_bearing_deg: 180.0,
        length_m: 9260.0,
        near_half_width_m: 556.0,
        far_half_width_m: 1852.0,
        thr_elev_ft: 600,
        faf_alt_ft: 2250,
        land_from_m: 0.0,
        pave_half_m: 0.0,
        far_elev_ft: 0,
        path_angle_deg: 3.0,
        tch_ft: 50,
    }
}

fn corridor_cfg() -> MsawConfig {
    let mut c = cfg();
    put_corridor(&mut c, 0, north_corridor());
    set_corridor_count(&mut c, 1);
    c
}

/// Degrees of latitude south of the threshold for `m` metres.
fn south_m(m: f64) -> f64 {
    40.0 - m / 111_194.926_644_558_74
}

/// What a corridor with a surface of `ft` says: the approach clearance of `cfg()`.
fn hit(ft: i32) -> CorridorHit {
    CorridorHit {
        surface_ft: Some(ft),
        clearance_ft: 100,
        kinds: 0,
    }
}

fn surf(ft: i32) -> Option<CorridorHit> {
    Some(hit(ft))
}

// REQ: OA-MSAW-009
#[test]
fn a_corridor_gives_its_floor_only_where_the_whole_query_circle_is_inside() {
    let c = corridor_cfg();
    let k = north_corridor();
    let at = |m: f64, cross_m: f64, r: f64| {
        let lat = (south_m(m) * 1e7).round() as i32;
        let lon = ((-88.0 + cross_m / (111_194.926_644_558_74 * 40.0f64.to_radians().cos())) * 1e7)
            .round() as i32;
        corridor_hit_ft(&k, lat, lon, r, &c).map(|h| h.surface_ft.unwrap())
    };
    // The surface is the 3 degree path from 50 ft over the 600 ft threshold, less the 300 ft
    // allowance, at the centre of the circle, rounded up.
    assert_eq!(at(4630.0, 0.0, 100.0), Some(1147));
    // The whole circle inside: on the centreline at 2 NM with a 500 m circle.
    assert!(at(3704.0, 0.0, 500.0).is_some());
    // Straddling the threshold end, the far end or a side: none.
    assert_eq!(at(400.0, 0.0, 500.0), None);
    assert_eq!(at(9000.0, 0.0, 500.0), None);
    assert_eq!(at(3704.0, 700.0, 500.0), None);
    // Just outside the side (half-width 556 + 0.14 * 1,000 m at 1 km is 696 m): none; just
    // inside with room for the circle: some.
    assert_eq!(at(1000.0, 800.0, 10.0), None);
    assert!(at(1000.0, 600.0, 10.0).is_some());
    // The other side of the line, and the runway side of the threshold, are not in it.
    assert_eq!(at(-2000.0, 0.0, 10.0), None);
    assert_eq!(at(3704.0, -1200.0, 10.0), None);
    assert!(at(3704.0, -800.0, 10.0).is_some());
    // The highest surface of two corridors that hold the circle.
    let mut two = c.clone();
    put_corridor(
        &mut two,
        1,
        Corridor {
            faf_alt_ft: 3250,
            land_from_m: 0.0,
            pave_half_m: 0.0,
            far_elev_ft: 0,
            path_angle_deg: 4.0,
            tch_ft: 50,
            ..north_corridor()
        },
    );
    set_corridor_count(&mut two, 2);
    let p = SamplePoint {
        lat_e7: (south_m(4630.0) * 1e7).round() as i32,
        lon_e7: -880_000_000,
        radius_m: 100.0,
        track_deg: 0,
    };
    let one = corridor_hit_linear(&c, &p).unwrap().surface_ft.unwrap();
    let both = corridor_hit_linear(&two, &p).unwrap().surface_ft.unwrap();
    assert!(both > one);
    assert_eq!(
        corridor_hit_linear(&cfg(), &p),
        None,
        "no corridor configured"
    );
    // The floor inside: the higher of the surface and terrain or obstacle plus the approach
    // clearance, and no chart floor; outside: the normal floor with the chart.
    let s = FloorSample {
        terrain_ft: 650,
        obstacle_ft: 1000,
        obstacle_covered: true,
        mva_ft: 3000,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    };
    assert_eq!(floor_of(&s, None, &c), Some((1500, FloorKind::Obstacle)));
    assert_eq!(
        floor_of(&s, surf(900), &c),
        Some((1100, FloorKind::Obstacle))
    );
    assert_eq!(
        floor_of(&s, surf(1500), &c),
        Some((1500, FloorKind::Procedure))
    );
    let low = FloorSample {
        terrain_ft: 1700,
        obstacle_ft: FLOOR_NONE,
        ..s
    };
    assert_eq!(
        floor_of(&low, surf(1500), &c),
        Some((1800, FloorKind::Terrain))
    );
    // Terrain and the obstacle data are needed in a corridor; the chart is not.
    let nochart = FloorSample {
        mva_ft: FLOOR_NONE,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
        ..s
    };
    assert!(floor_of(&nochart, surf(900), &c).is_some());
    assert!(floor_of(&nochart, None, &c).is_some());
    let noterrain = FloorSample {
        terrain_ft: FLOOR_NONE,
        ..s
    };
    assert_eq!(floor_of(&noterrain, surf(900), &c), None);
    let noobst = FloorSample {
        obstacle_covered: false,
        ..s
    };
    assert_eq!(floor_of(&noobst, surf(900), &c), None);
    assert_eq!(floor_of(&noobst, None, &c), None);
}

/// A flat world at `terrain_ft` with the chart at 100 ft, except a ridge of `ridge_ft` 3 NM
/// south of the threshold (a kilometre wide, whatever the longitude).
fn ridge_world(terrain_ft: i32, ridge_ft: i32) -> impl Fn(i32, i32) -> FloorSample {
    move |lat_e7, _| {
        let m_south = (40.0 - f64::from(lat_e7) / 1e7) * 111_194.926_644_558_74;
        FloorSample {
            terrain_ft: if (m_south - 5556.0).abs() < 600.0 {
                ridge_ft
            } else {
                terrain_ft
            },
            obstacle_ft: FLOOR_NONE,
            obstacle_covered: true,
            mva_ft: 100,
            gtm_clearance_ft: FLOOR_NONE,
            apt_clearance_ft: FLOOR_NONE,
            apt_ceiling_ft: FLOOR_NONE,
        }
    }
}

/// An aircraft heading north at 70 m/s, `m` metres south of the threshold at `c` seconds into
/// the cycles, with the altitude of the 3 degree path (650 ft at the threshold) plus `above` ft.
fn final_track(c: i64, start_m: f64, above: f64, vr: f32) -> MsawTrack {
    let d = start_m - 70.0 * c as f64;
    let alt = 650.0 + 0.1728 * d + above;
    tr(77, south_m(d), -88.0, 0.0, 70.0, alt as f32, vr)
}

// REQ: OA-MSAW-042
#[test]
fn a_normal_three_degree_approach_in_its_corridor_does_not_alert() {
    let mut r = rig(&corridor_cfg());
    for c in 0..=30 {
        let o = cycle(
            &mut r,
            c * S,
            &[final_track(c, 8000.0, 0.0, -722.0)],
            &ridge_world(600, 600),
        );
        assert_eq!(o.stats.violations, 0, "cycle {c}");
        assert_eq!(o.report, NetReport::Running);
    }
}

// REQ: OA-MSAW-042
#[test]
fn guam_synthetic_an_early_descent_in_the_corridor_over_a_ridge_alerts() {
    // The ridge is 700 ft, 3 NM from the threshold; the aircraft has descended early to 650 ft
    // inside the corridor and flies level into it. The surface (about 1,400 ft there) is above
    // it, and so would terrain plus the approach clearance be (800 ft).
    let mut r = rig(&corridor_cfg());
    let a = |c: i64| {
        let d = 9000.0 - 70.0 * c as f64;
        tr(801, south_m(d), -88.0, 0.0, 70.0, 650.0, 0.0)
    };
    for c in 0..=20 {
        cycle(&mut r, c * S, &[a(c)], &ridge_world(600, 700));
    }
    msaw_finish(&mut r.st, &mut r.alerts);
    assert_eq!(r.alerts.items.len(), 1);
    assert_eq!(r.alerts.items[0].worst_kind, FloorKind::Procedure);
    // The same with a surface far below the ridge (the fix published at 0 ft): the terrain
    // clearance alone alerts, in the corridor.
    let mut c = corridor_cfg();
    c.corridors[0].faf_alt_ft = 0;
    c.corridors[0].thr_elev_ft = 0;
    c.corridors[0].tch_ft = 0;
    c.corridors[0].path_angle_deg = 0.1;
    let mut r = rig(&c);
    for k in 0..=40 {
        cycle(&mut r, k * S, &[a(k)], &ridge_world(600, 700));
    }
    msaw_finish(&mut r.st, &mut r.alerts);
    assert_eq!(r.alerts.items.len(), 1);
    assert_eq!(r.alerts.items[0].worst_kind, FloorKind::Terrain);
    assert_eq!(r.alerts.items[0].worst_floor_ft, 800);
    // The same aircraft on the path (50 ft above it) does not alert over a 600 ft ridge.
    let mut r = rig(&corridor_cfg());
    for k in 0..=20 {
        let o = cycle(
            &mut r,
            k * S,
            &[final_track(k, 9000.0, 50.0, -722.0)],
            &ridge_world(600, 600),
        );
        assert_eq!(o.stats.violations, 0, "cycle {k}");
    }
}

// REQ: OA-MSAW-042
#[test]
fn outside_the_corridor_or_straddling_its_edge_the_normal_floor_applies() {
    // A stationary aircraft at 400 ft, 1,200 m south of the threshold: inside the corridor the
    // floor there is the surface (about 250 ft), clear; 1,500 m east of the line it is outside,
    // and the normal floor (terrain 0 plus 500 ft) alerts.
    let mut k = corridor_cfg();
    k.corridors[0].thr_elev_ft = 0;
    k.corridors[0].faf_alt_ft = 1800;
    let world = flat(0, 100);
    let still = |cross_m: f64| {
        let lon = -88.0 + cross_m / (111_194.926_644_558_74 * 40.0f64.to_radians().cos());
        // Slowly north, toward the threshold: a track with a ground track, aligned with the box.
        tr(5, south_m(1200.0), lon, 0.0, 2.5, 400.0, 0.0)
    };
    let mut r = rig(&k);
    let o = cycle(&mut r, S, &[still(0.0)], &world);
    assert_eq!(o.stats.violations, 0);
    let mut r = rig(&k);
    let o = cycle(&mut r, S, &[still(1500.0)], &world);
    assert_eq!(o.stats.violations, 1);
    assert_eq!(msaw_open(&r.st)[0].worst_kind, FloorKind::Terrain);
    // 500 m east: the centre is inside, but the circle (50 m growing 5 m per second) leaves the
    // side after 34 s, and from there the normal floor applies: beyond the 15 s terminal
    // look-ahead, so only a corridor look-ahead of 60 s sees it.
    let mut r = rig(&k);
    let o = cycle(&mut r, S, &[still(500.0)], &world);
    assert_eq!(o.stats.violations, 0);
    k.terminal_lookahead_s = 60.0;
    let mut r = rig(&k);
    let o = cycle(&mut r, S, &[still(500.0)], &world);
    assert_eq!(o.stats.violations, 1);
    assert_eq!(msaw_open(&r.st)[0].worst_floor_ft, 500);
    assert_eq!(msaw_open(&r.st)[0].worst_kind, FloorKind::Terrain);
}

// REQ: OA-MSAW-010
#[test]
fn the_grade_follows_the_time_to_the_violation() {
    assert_eq!(grade_of(0.0, 20.0), Grade::Warning);
    assert_eq!(grade_of(20.0, 20.0), Grade::Warning);
    assert_eq!(grade_of(20.1, 20.0), Grade::Caution);
    // Already below the floor: a warning at once.
    let mut r = rig(&cfg());
    let o = cycle(
        &mut r,
        S,
        &[tr(1, 40.0, -88.0, 0.0, 0.0, 1000.0, 0.0)],
        &flat(2000, 100),
    );
    assert_eq!(o.stats.violations, 1);
    let a = msaw_open(&r.st)[0];
    assert_eq!((a.peak, a.ttv_min_s), (Grade::Warning, 0.0));
    // A descent that reaches the floor in about 45 s is a caution at first sight.
    let mut r = rig(&cfg());
    cycle(
        &mut r,
        S,
        &[tr(1, 40.0, -88.0, 0.0, 0.0, 3000.0, -2000.0)],
        &flat(1000, 100),
    );
    let a = msaw_open(&r.st)[0];
    assert_eq!(a.peak, Grade::Caution);
    assert!(a.warning_ns.is_none() && a.caution_ns == Some(S));
    assert!((44.0..=46.0).contains(&a.ttv_min_s), "{}", a.ttv_min_s);
    // Beyond the look-ahead: nothing.
    let mut r = rig(&cfg());
    let o = cycle(
        &mut r,
        S,
        &[tr(1, 40.0, -88.0, 0.0, 0.0, 3000.0, -300.0)],
        &flat(1000, 100),
    );
    assert_eq!(o.stats.violations, 0);
}

// REQ: OA-MSAW-011
#[test]
fn one_alert_per_track_ends_after_the_hysteresis() {
    let mut r = rig(&cfg());
    let low = tr(1, 40.0, -88.0, 0.0, 0.0, 1000.0, 0.0);
    let high = tr(1, 40.0, -88.0, 0.0, 0.0, 9000.0, 0.0);
    for c in 1..=3 {
        cycle(&mut r, c * S, &[low], &flat(2000, 100));
    }
    assert_eq!(msaw_open_len(&r.st), 1);
    assert_eq!(msaw_open(&r.st)[0].cycles, 3);
    // Clear for four seconds: still open; for more than five: ended.
    cycle(&mut r, 7 * S, &[high], &flat(2000, 100));
    assert_eq!(msaw_open_len(&r.st), 1);
    assert!(r.alerts.items.is_empty());
    let o = cycle(&mut r, 9 * S, &[high], &flat(2000, 100));
    assert_eq!(o.stats.closed, 1);
    assert_eq!(r.alerts.items.len(), 1);
    assert_eq!(
        (r.alerts.items[0].start_ns, r.alerts.items[0].end_ns),
        (S, 3 * S)
    );
    assert_eq!(msaw_open_len(&r.st), 0);
    // The end of the run ends what is open.
    cycle(&mut r, 20 * S, &[low], &flat(2000, 100));
    assert_eq!(msaw_finish(&mut r.st, &mut r.alerts), 0);
    assert_eq!(r.alerts.items.len(), 2);
}

// REQ: OA-MSAW-012
#[test]
fn a_full_open_table_logs_the_alert_at_once_and_counts_it() {
    let mut c = cfg();
    c.max_open = 1;
    let mut r = rig(&c);
    let rows = [
        tr(1, 40.0, -88.0, 0.0, 0.0, 1000.0, 0.0),
        tr(2, 40.5, -88.0, 0.0, 0.0, 1000.0, 0.0),
    ];
    let o = cycle(&mut r, S, &rows, &flat(2000, 100));
    assert_eq!((o.stats.opened, o.stats.open_full), (1, 1));
    assert_eq!(
        (o.stats.open_full_caution, o.stats.open_full_warning),
        (0, 1)
    );
    assert_eq!(r.alerts.items.len(), 1, "the second alert is not lost");
    assert_eq!(r.alerts.items[0].addr, 2);
    assert_eq!(r.alerts.items[0].peak, Grade::Warning);
    let totals = msaw_totals(&r.st);
    assert_eq!(
        (
            totals.open_full,
            totals.open_full_caution,
            totals.open_full_warning
        ),
        (1, 0, 1)
    );
    assert!(matches!(
        o.report,
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            ..
        }
    ));
}

// Mutation killed: classify a refused caution using anything other than the core's actual grade.
// REQ: OA-MSAW-012
#[test]
fn a_full_open_table_counts_and_logs_a_refused_caution_grade() {
    let mut c = cfg();
    c.max_open = 1;
    let mut r = rig(&c);
    let rows = [
        tr(1, 40.0, -88.0, 0.0, 0.0, 3000.0, -2000.0),
        tr(2, 40.5, -88.0, 0.0, 0.0, 3000.0, -2000.0),
    ];
    let o = cycle(&mut r, S, &rows, &flat(1000, 100));
    assert_eq!((o.stats.opened, o.stats.open_full), (1, 1));
    assert_eq!(
        (o.stats.open_full_caution, o.stats.open_full_warning),
        (1, 0)
    );
    assert_eq!(r.alerts.items.len(), 1);
    assert_eq!(r.alerts.items[0].addr, 2);
    assert_eq!(r.alerts.items[0].peak, Grade::Caution);
    let totals = msaw_totals(&r.st);
    assert_eq!(
        (
            totals.open_full,
            totals.open_full_caution,
            totals.open_full_warning
        ),
        (1, 1, 0)
    );
}

// REQ: OA-MSAW-013
#[test]
fn a_full_log_counts_what_it_drops_and_the_net_reads_degraded() {
    let mut r = rig(&cfg());
    r.alerts = alert_log_new(0).unwrap();
    r.skips = skip_log_new(0).unwrap();
    let rows = [tr(1, 40.0, -88.0, 0.0, 0.0, f32::NAN, 0.0)];
    let o = cycle(&mut r, S, &rows, &flat(0, 0));
    assert_eq!(o.stats.skips_dropped, 1);
    assert_eq!(r.skips.overflow, 1);
    assert!(matches!(
        o.report,
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            count: 2,
            ..
        }
    ));
    let low = [tr(1, 40.0, -88.0, 0.0, 0.0, 100.0, 0.0)];
    cycle(&mut r, 2 * S, &low, &flat(2000, 100));
    let dropped = msaw_finish(&mut r.st, &mut r.alerts);
    assert_eq!(dropped, 1);
    assert_eq!(r.alerts.overflow, 1);
    assert_eq!(msaw_totals(&r.st).alerts_dropped, 1);
}

// REQ: OA-MSAW-014
#[test]
fn a_cycle_out_of_order_or_with_the_wrong_floors_publishes_unavailable() {
    let mut r = rig(&cfg());
    cycle(&mut r, 5 * S, &[], &flat(0, 0));
    assert_eq!(state(&r, 5 * S), NetState::Running);
    let o = cycle(&mut r, 5 * S, &[], &flat(0, 0));
    assert_eq!(o.stats.out_of_order, 1);
    assert_eq!(
        o.report,
        NetReport::Unavailable {
            reason: Reason::SurveillanceLost
        }
    );
    let rows = [tr(1, 40.0, -88.0, 0.0, 0.0, 9000.0, 0.0)];
    msaw_plan(&mut r.st, 6 * S, &rows, &mut r.skips);
    let o = msaw_evaluate(
        &mut r.st,
        &[],
        &mut r.alerts,
        &mut r.skips,
        &mut r.net,
        &mut r.inh,
    );
    assert_eq!(o.stats.floor_mismatch, 1);
    assert_eq!(
        o.report,
        NetReport::Unavailable {
            reason: Reason::InputMissing
        }
    );
    assert!(matches!(state(&r, 6 * S), NetState::Unavailable { .. }));
    // A net that has not reported for longer than the limit reads unavailable on the table.
    assert!(matches!(
        state(&r, 100 * S),
        NetState::Unavailable {
            reason: Reason::StateStale
        }
    ));
}

// REQ: OA-MSAW-082
#[test]
fn a_failed_cycle_is_published_unavailable_with_the_cycle_failed_reason() {
    // A table of 1 s staleness: a report made at 3 s and read at 3 s is 0 s old, so it is read as
    // published, not as stale. The reason is the one passed, not an input shortfall.
    let mut net = state_table_new(S, S).unwrap();
    let inh = inhibits_new();
    assert!(msaw_publish_cycle_failed(&mut net, 3 * S));
    assert_eq!(
        net_status(&net, &inh, NetId::Msaw, 3 * S).state,
        NetState::Unavailable {
            reason: Reason::CycleFailed
        }
    );
}

// REQ: OA-MSAW-015, OA-MSAW-046
#[test]
fn the_sample_points_follow_the_straight_path_with_a_radius_that_covers_the_gaps() {
    let c = cfg();
    let start = PathStart {
        lat_deg: 40.0,
        lon_deg: -88.0,
        ve: 100.0,
        vn: 0.0,
        r95_m: 50.0,
    };
    let mut out = [SamplePoint {
        lat_e7: 0,
        lon_e7: 0,
        radius_m: 0.0,
        track_deg: -1,
    }; 13];
    assert_eq!(sample_points(&start, &c, &mut out), Some(13));
    assert_eq!((out[0].lat_e7, out[0].lon_e7), (400_000_000, -880_000_000));
    // 100 m/s east for 60 s at 40 N: about 6 km, 0.0704 degrees of longitude.
    let dlon = f64::from(out[12].lon_e7 + 880_000_000) / 1e7;
    assert!((dlon - 0.0704).abs() < 0.001, "{dlon}");
    assert_eq!(out[12].lat_e7, 400_000_000);
    // Radius: 50 m, plus 5 m/s of velocity uncertainty times the prediction time, plus half the
    // 5 s step at 100 m/s (250 m).
    assert!((f64::from(out[0].radius_m) - 300.0).abs() < 0.01);
    assert!((f64::from(out[3].radius_m) - 375.0).abs() < 0.01);
    assert!((f64::from(out[12].radius_m) - 600.0).abs() < 0.01);
    // Times and spans.
    assert_eq!(sample_time_s(12, 13, 60.0), 60.0);
    assert_eq!(sample_span_s(0, 13, 60.0), (0.0, 2.5));
    assert_eq!(sample_span_s(12, 13, 60.0), (57.5, 60.0));
    // A short output slice is filled to its length; a bad start is refused.
    let mut small = [out[0]; 3];
    assert_eq!(sample_points(&start, &c, &mut small), Some(3));
    let bad = PathStart {
        lat_deg: 89.0,
        ..start
    };
    assert_eq!(sample_points(&bad, &c, &mut out), None);
    let bad = PathStart {
        ve: f64::NAN,
        ..start
    };
    assert_eq!(sample_points(&bad, &c, &mut out), None);
}

/// Metres per degree of latitude, which is the metres per degree of longitude at the equator.
const M_PER_DEG_AT_EQUATOR: f64 = 111_194.926_644_558_74;

fn path_lons_e7(lon_deg: f64, ve: f64) -> [i32; 13] {
    let start = PathStart {
        lat_deg: 0.0,
        lon_deg,
        ve,
        vn: 0.0,
        r95_m: 50.0,
    };
    let mut out = [SamplePoint {
        lat_e7: 0,
        lon_e7: 0,
        radius_m: 0.0,
        track_deg: -1,
    }; 13];
    assert_eq!(sample_points(&start, &cfg(), &mut out), Some(13));
    let mut lons = [0_i32; 13];
    for (lon, p) in lons.iter_mut().zip(out.iter()) {
        *lon = p.lon_e7;
        assert_eq!(p.lat_e7, 0);
    }
    lons
}

// REQ: OA-MSAW-093
#[test]
fn an_eastbound_path_across_the_antimeridian_wraps_its_longitude_to_the_west() {
    let lons = path_lons_e7(179.99, 100.0);
    assert_eq!(lons[0], 1_799_900_000);
    assert_eq!(lons[2], 1_799_989_932);
    // The first point past the line (180.0034898 degrees) is -179.9965102, not 180.
    assert_eq!(lons[3], -1_799_965_102);
    assert_eq!(lons[12], -1_799_560_407);
    for pair in lons[3..].windows(2) {
        assert!(pair[1] > pair[0], "{pair:?}");
    }
}

// REQ: OA-MSAW-093
#[test]
fn a_westbound_path_across_the_antimeridian_wraps_its_longitude_to_the_east() {
    let lons = path_lons_e7(-179.99, -100.0);
    assert_eq!(lons[0], -1_799_900_000);
    assert_eq!(lons[2], -1_799_989_932);
    assert_eq!(lons[3], 1_799_965_102);
    assert_eq!(lons[12], 1_799_560_407);
    for pair in lons[3..].windows(2) {
        assert!(pair[1] < pair[0], "{pair:?}");
    }
}

// REQ: OA-MSAW-093
#[test]
fn a_point_at_exactly_180_degrees_is_kept_and_the_next_one_east_of_it_wraps() {
    let still = path_lons_e7(180.0, 0.0);
    assert!(still.iter().all(|lon| *lon == 1_800_000_000), "{still:?}");
    let east = path_lons_e7(180.0, 100.0);
    assert_eq!(east[0], 1_800_000_000);
    // 100 m/s for 5 s at the equator is 0.0044966 degrees, past the line.
    assert_eq!(east[1], -1_799_955_034);
    // The line itself, from the west, is not moved either.
    let west = path_lons_e7(-180.0, 0.0);
    assert!(west.iter().all(|lon| *lon == -1_800_000_000), "{west:?}");
}

// REQ: OA-MSAW-093
#[test]
fn a_longitude_is_carried_across_the_line_by_whole_turns_and_only_outside_the_range() {
    assert_eq!(wrap_lon_deg(180.5), -179.5);
    assert_eq!(wrap_lon_deg(-180.5), 179.5);
    assert_eq!(wrap_lon_deg(540.0), 180.0);
    assert_eq!(wrap_lon_deg(-540.0), 180.0);
    assert_eq!(wrap_lon_deg(180.0), 180.0);
    assert_eq!(wrap_lon_deg(-180.0), -180.0);
    assert_eq!(wrap_lon_deg(0.0), 0.0);
    assert_eq!(wrap_lon_deg(179.999_999_9), 179.999_999_9);
    assert!(wrap_lon_deg(f64::NAN).is_nan());
    assert_eq!(wrap_lon_deg(f64::INFINITY), f64::INFINITY);
}

// REQ: OA-MSAW-093
#[test]
fn a_path_that_does_not_cross_the_antimeridian_is_projected_as_before() {
    for (start, ve) in [
        (179.90, 100.0),
        (-179.90, -100.0),
        (0.0, 100.0),
        (-88.0, -100.0),
    ] {
        let lons = path_lons_e7(start, ve);
        for (k, lon) in lons.iter().enumerate() {
            let ts = 60.0 * (k as f64) / 12.0;
            let plain = start + ve * ts / M_PER_DEG_AT_EQUATOR;
            assert_eq!(*lon, deg_to_e7(plain), "start {start} point {k}");
        }
    }
}

// REQ: OA-MSAW-016, OA-MSAW-020, OA-MSAW-022
#[test]
fn a_descent_between_two_points_is_judged_at_the_lowest_altitude_of_the_span() {
    // 600 ft/min is 10 ft/s: over a 5 s step the aircraft drops 50 ft between sample times.
    let low = lowest_alt_ft(1000.0, -600.0, 2.5, 7.5);
    assert_eq!(low, 925.0);
    assert_eq!(lowest_alt_ft(1000.0, 600.0, 2.5, 7.5), 1025.0);
    assert_eq!(predicted_alt_ft(1000.0, -600.0, 0.0), 1000.0);
    assert_eq!(alt_floor_ft(924.9), 924);
    assert_eq!(alt_floor_ft(-0.5), -1);
    assert_eq!(alt_floor_ft(f64::NAN), i32::MIN);
    // The violation time is where the line crosses the floor, inside the span.
    let t = violation_time_s(1000.0, -600.0, 960, 2.5, 7.5);
    assert!((t - 4.0).abs() < 1e-9, "{t}");
    assert_eq!(violation_time_s(900.0, -600.0, 960, 2.5, 7.5), 2.5);
    assert_eq!(violation_time_s(900.0, 600.0, 960, 2.5, 7.5), 2.5);
    // A rate that rounds to nothing (a denormal, which a proof found gave 0/0) gives the earliest time.
    assert_eq!(violation_time_s(960.0, -1.0e-320, 960, 2.5, 7.5), 2.5);
    // A floor that a point's span just dips under is caught: 1,030 ft at 8 s sample, floor 1,000.
    let mut r = rig(&cfg());
    let a = tr(1, 40.0, -88.0, 0.0, 0.0, 1060.0, -600.0);
    let o = cycle(&mut r, S, &[a], &flat(500, 100));
    assert_eq!(o.stats.violations, 1);
}

// REQ: OA-MSAW-017
#[test]
fn the_report_gives_the_reason_of_highest_priority_and_the_whole_count() {
    let s = CycleStats::default();
    assert_eq!(net_report_of(&s), NetReport::Running);
    let alt = CycleStats {
        alt_missing: 2,
        ..s
    };
    // Altitude gaps are per aircraft: counted, and no shortfall of the net.
    assert_eq!(net_report_of(&alt), NetReport::Running);
    let stale = CycleStats { alt_stale: 3, ..s };
    assert_eq!(net_report_of(&stale), NetReport::Running);
    let input = CycleStats {
        no_coverage: 1,
        rows_bad: 1,
        rows_lost_upstream: 1,
        ..alt
    };
    assert!(matches!(
        net_report_of(&input),
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 3,
            ..
        }
    ));
    let work = CycleStats {
        over_budget: 4,
        ..input
    };
    assert!(matches!(
        net_report_of(&work),
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            count: 7,
            ..
        }
    ));
    // Rows told lost upstream degrade the next cycle once.
    let mut r = rig(&cfg());
    msaw_note_lost_input(&mut r.st, 3);
    let o = cycle(&mut r, S, &[], &flat(0, 0));
    assert!(matches!(
        o.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 3,
            ..
        }
    ));
    let o = cycle(&mut r, 2 * S, &[], &flat(0, 0));
    assert_eq!(o.report, NetReport::Running);
}

// REQ: OA-MSAW-018
#[test]
fn an_unknown_vertical_rate_predicts_a_descent_and_is_flagged() {
    let mut r = rig(&cfg());
    let a = tr(1, 40.0, -88.0, 0.0, 0.0, 1000.0, f32::NAN);
    let o = cycle(&mut r, S, &[a], &flat(2000, 100));
    assert_eq!(o.stats.rate_unknown, 1);
    assert_eq!(o.stats.violations, 1);
    assert_ne!(msaw_open(&r.st)[0].flags & AF_RATE_UNKNOWN, 0);
    // The published rate stays unknown (NaN), not the rate assumed for the prediction.
    assert!(msaw_open(&r.st)[0].vrate_fpm.is_nan());
    // 5000 ft less 1000 ft over the 60 s look-ahead is 4000 ft, above the 2500 ft floor: nothing.
    let b = tr(2, 41.0, -88.0, 0.0, 0.0, 5000.0, f32::NAN);
    let o = cycle(&mut r, 2 * S, &[b], &flat(2000, 100));
    assert_eq!(o.stats.violations, 0);
}

// The floor in these tests is the terrain 2000 ft plus the 500 ft clearance: 2500 ft. The track is
// stationary, so only the altitude changes along the 60 s look-ahead.

// REQ: OA-MSAW-018
#[test]
fn an_unknown_rate_is_predicted_as_a_1000_fpm_descent_and_alerts_where_that_crosses_the_floor() {
    // 3000 ft at 1000 fpm: 3000 - 1000 = 2000 ft at 60 s, below 2500 ft. It crosses 2500 ft after
    // 500 ft / (1000 / 60 ft/s) = 30 s, inside the look-ahead.
    let mut r = rig(&cfg());
    let a = tr(1, 40.0, -88.0, 0.0, 0.0, 3000.0, f32::NAN);
    let o = cycle(&mut r, S, &[a], &flat(2000, 100));
    assert_eq!(o.stats.rate_unknown, 1);
    assert_eq!(o.stats.violations, 1);
    let open = msaw_open(&r.st);
    assert_eq!(open.len(), 1);
    assert_ne!(open[0].flags & AF_RATE_UNKNOWN, 0);
    assert!(open[0].vrate_fpm.is_nan());
}

// REQ: OA-MSAW-018
#[test]
fn the_same_aircraft_with_a_known_level_rate_does_not_alert() {
    // 3000 ft level stays 500 ft above the 2500 ft floor for the whole look-ahead.
    let mut r = rig(&cfg());
    let a = tr(1, 40.0, -88.0, 0.0, 0.0, 3000.0, 0.0);
    let o = cycle(&mut r, S, &[a], &flat(2000, 100));
    assert_eq!(o.stats.rate_unknown, 0);
    assert_eq!(o.stats.violations, 0);
    assert!(msaw_open(&r.st).is_empty());
}

// REQ: OA-MSAW-018
#[test]
fn an_unknown_rate_well_above_the_terrain_does_not_alert() {
    // 5000 ft at 1000 fpm: 5000 - 1000 = 4000 ft at 60 s, 1500 ft above the 2500 ft floor.
    let mut r = rig(&cfg());
    let a = tr(1, 40.0, -88.0, 0.0, 0.0, 5000.0, f32::NAN);
    let o = cycle(&mut r, S, &[a], &flat(2000, 100));
    assert_eq!(o.stats.rate_unknown, 1);
    assert_eq!(o.stats.violations, 0);
    assert!(msaw_open(&r.st).is_empty());
}

// REQ: OA-MSAW-018
#[test]
fn an_unknown_rate_is_counted_and_does_not_degrade_the_net() {
    // A track with no rate is protected on the conservative side (predicted descending) and
    // flagged on its alert, so it is a gap of that aircraft, not of the system: counted, and the
    // net keeps running.
    let mut r = rig(&cfg());
    let rows = [
        tr(1, 40.0, -88.0, 0.0, 0.0, 5000.0, f32::NAN),
        tr(2, 41.0, -88.0, 0.0, 0.0, 5000.0, f32::NAN),
        tr(3, 42.0, -88.0, 0.0, 0.0, 5000.0, 0.0),
    ];
    let o = cycle(&mut r, S, &rows, &flat(2000, 100));
    assert_eq!(o.stats.rate_unknown, 2);
    assert_eq!(o.report, NetReport::Running);
    let s = CycleStats {
        rate_unknown: 2,
        ..CycleStats::default()
    };
    assert_eq!(net_report_of(&s), NetReport::Running);
}

// REQ: OA-MSAW-019
#[test]
fn a_bad_row_is_counted_and_listed_and_an_unusable_radius_takes_the_largest_and_none_is_shrunk() {
    let mut r = rig(&cfg());
    let mut rows = vec![
        tr(1, f64::NAN, -88.0, 0.0, 0.0, 5000.0, 0.0),
        tr(2, 40.0, -88.0, 900.0, 0.0, 5000.0, 0.0),
        tr(3, 40.0, -88.0, 0.0, 0.0, 5.0e5, 0.0),
        tr(4, 40.0, -88.0, 0.0, 0.0, 5000.0, 9.0e4),
        tr(5, 88.0, -88.0, 0.0, 0.0, 5000.0, 0.0),
    ];
    let mut ok = tr(6, 40.0, -88.0, 0.0, 0.0, 5000.0, 0.0);
    ok.r95_m = f32::NAN;
    rows.push(ok);
    let mut big = tr(7, 40.1, -88.0, 0.0, 0.0, 5000.0, 0.0);
    big.r95_m = 1.0e6;
    rows.push(big);
    let o = cycle(&mut r, S, &rows, &flat(0, 100));
    assert_eq!(o.stats.rows_bad, 5);
    assert_eq!(
        r.skips
            .items
            .iter()
            .filter(|s| s.why == SkipWhy::BadRow)
            .count(),
        5
    );
    assert_eq!(o.stats.r95_held, 2);
    assert!(msaw_points(&r.st)
        .iter()
        .all(|p| f64::from(p.radius_m) <= 10_000.0 + 400.0 * 2.5));
    // The two wide ones (unusable and 1,000 km held to 10 km) are flagged and counted; they are all
    // of the airborne tracks, more than the share: the net reads degraded with them in the count.
    assert_eq!(o.stats.wide, 2);
    assert_eq!(o.stats.wide_degrade, 2);
    assert!(matches!(
        o.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 7,
            ..
        }
    ));
}

// REQ: OA-MSAW-019
#[test]
fn a_radius_of_a_few_kilometres_is_looked_up_whole_flagged_and_alerts_say_so() {
    let mut c = cfg();
    c.wide_degrade_share = 0.9;
    let mut r = rig(&c);
    let mut wide = tr(1, 40.0, -88.0, 0.0, 0.0, 700.0, 0.0);
    wide.r95_m = 3000.0;
    let narrow = tr(2, 41.0, -88.0, 0.0, 0.0, 20_000.0, 0.0);
    let o = cycle(&mut r, S, &[wide, narrow], &flat(600, 100));
    assert_eq!(
        (o.stats.wide, o.stats.wide_degrade, o.stats.r95_held),
        (1, 0, 0)
    );
    assert!(msaw_points(&r.st).iter().any(|p| p.radius_m >= 3000.0));
    assert_eq!(o.stats.violations, 1);
    assert_ne!(msaw_open(&r.st)[0].flags & AF_WIDE_UNCERTAINTY, 0);
    assert_eq!(o.report, NetReport::Running);
}

// REQ: OA-MSAW-023
#[test]
fn a_capacity_above_its_bound_is_refused_naming_the_key() {
    let mut c = cfg();
    c.max_tracks = MAX_TRACKS_LIMIT;
    c.samples = MAX_SAMPLES;
    assert_eq!(msaw_check(&c).unwrap_err(), "max_tracks times samples");
    assert!(alert_log_new(usize::MAX)
        .unwrap_err()
        .contains("alert_log_capacity"));
    assert!(skip_log_new(usize::MAX)
        .unwrap_err()
        .contains("skip_log_capacity"));
    // A capacity within the bounds is allocated whole at the start and never grows after.
    let c = cfg();
    let st = msaw_new(&c).unwrap();
    assert_eq!(msaw_open_len(&st), 0);
    assert_eq!(MAX_SAMPLES, 32);
}

// REQ: OA-MSAW-024
#[test]
fn the_same_cycles_give_the_same_alerts() {
    let run = || {
        let mut r = rig(&cfg());
        for c in 0..40 {
            cycle(
                &mut r,
                c * S,
                &[approach(c), tr(9, 40.0, -88.0, 0.0, 0.0, f32::NAN, 0.0)],
                &ridge,
            );
        }
        msaw_finish(&mut r.st, &mut r.alerts);
        (
            r.alerts.items.clone(),
            r.skips.items.len(),
            msaw_totals(&r.st),
        )
    };
    assert_eq!(run(), run());
}

// REQ: OA-MSAW-021
#[test]
fn a_higher_floor_never_removes_an_alert_over_a_sweep() {
    let c = cfg();
    for terrain in [-500, 0, 800, 5000] {
        for mva in [0, 1500, 4000] {
            for obstacle in [FLOOR_NONE, 100, 3000] {
                for bump in [0, 1, 700] {
                    let a = FloorSample {
                        terrain_ft: terrain,
                        obstacle_ft: obstacle,
                        obstacle_covered: true,
                        mva_ft: mva,
                        gtm_clearance_ft: FLOOR_NONE,
                        apt_clearance_ft: FLOOR_NONE,
                        apt_ceiling_ft: FLOOR_NONE,
                    };
                    let b = FloorSample {
                        terrain_ft: terrain + bump,
                        obstacle_ft: if obstacle == FLOOR_NONE {
                            FLOOR_NONE
                        } else {
                            obstacle + bump
                        },
                        obstacle_covered: true,
                        mva_ft: mva + bump,
                        gtm_clearance_ft: FLOOR_NONE,
                        apt_clearance_ft: FLOOR_NONE,
                        apt_ceiling_ft: FLOOR_NONE,
                    };
                    for surface in [None, Some(0), Some(1500), Some(9000)] {
                        let (fa, _) = floor_of(&a, surface.map(hit), &c).unwrap();
                        let (fb, _) = floor_of(&b, surface.map(hit), &c).unwrap();
                        assert!(fa <= fb);
                        for alt in [-100, 0, 1000, 2000, 6000] {
                            if violates(alt, fa) {
                                assert!(violates(alt, fb));
                            }
                        }
                    }
                }
            }
        }
    }
}

// REQ: OA-MSAW-044
#[test]
fn no_obstacle_data_is_no_coverage_and_the_net_reads_degraded() {
    let mut r = rig(&cfg());
    let a = tr(1, 40.0, -88.0, 0.0, 100.0, 100.0, 0.0);
    let no_dof = |_: i32, _: i32| FloorSample {
        terrain_ft: 0,
        obstacle_ft: FLOOR_NONE,
        obstacle_covered: false,
        mva_ft: 2000,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    };
    let o = cycle(&mut r, S, &[a], &no_dof);
    assert_eq!(o.stats.no_coverage, 1);
    assert_eq!(
        o.stats.violations, 0,
        "nothing is judged against a floor that is not known"
    );
    assert_eq!(r.skips.items[0].why, SkipWhy::NoCoverage);
    assert!(matches!(
        o.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 1,
            ..
        }
    ));
}

// REQ: OA-MSAW-045
#[test]
fn a_track_flagged_with_no_altimeter_setting_is_counted_listed_and_evaluated() {
    let mut r = rig(&cfg());
    let mut a = tr(1, 40.0, -88.0, 0.0, 100.0, 100.0, 0.0);
    a.flags |= F_QNH_MISSING;
    let o = cycle(&mut r, S, &[a], &flat(0, 2000));
    assert_eq!(o.stats.qnh_missing, 1);
    assert_eq!(o.stats.evaluated, 1);
    assert_eq!(
        o.stats.violations, 1,
        "evaluated, and below the chart floor"
    );
    assert!(r
        .skips
        .items
        .iter()
        .any(|s| s.why == SkipWhy::QnhMissing && s.addr == 1));
    assert!(matches!(
        o.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 1,
            ..
        }
    ));
    assert_ne!(msaw_open(&r.st)[0].flags & AF_QNH_MISSING, 0);
    // A track with a setting is not counted.
    let mut r = rig(&cfg());
    let b = tr(2, 40.0, -88.0, 0.0, 100.0, 5000.0, 0.0);
    let o = cycle(&mut r, S, &[b], &flat(0, 2000));
    assert_eq!(o.stats.qnh_missing, 0);
    assert_eq!(o.report, NetReport::Running);
}

/// A made-up departure corridor from the departure end at 40.0 N, 88.0 W heading north: 5 NM,
/// 556 m either side at the end widening to 1,852 m.
fn departure_corridor() -> Corridor {
    Corridor {
        kind: CK_DEPARTURE,
        thr_lat_e7: 400_000_000,
        thr_lon_e7: -880_000_000,
        out_bearing_deg: 0.0,
        length_m: 9260.0,
        near_half_width_m: 556.0,
        far_half_width_m: 1852.0,
        thr_elev_ft: 600,
        faf_alt_ft: 0,
        land_from_m: 0.0,
        pave_half_m: 0.0,
        far_elev_ft: 0,
        path_angle_deg: 3.0,
        tch_ft: 50,
    }
}

// REQ: OA-MSAW-053
#[test]
fn a_departure_climbing_normally_does_not_alert_and_one_levelling_off_below_its_floor_does() {
    let mut c = cfg();
    put_corridor(&mut c, 0, departure_corridor());
    set_corridor_count(&mut c, 1);
    c.departure_min_clearance_ft = 100;
    // Terrain 1,000 ft everywhere, the chart at 6,000 ft: inside the corridor only terrain plus
    // the departure clearance (1,100 ft) is the floor, the chart does not apply.
    let world = flat(1000, 6000);
    let dep = |k: i64, alt: f32, vr: f32| {
        let along = 600.0 + 70.0 * k as f64;
        tr(
            9,
            40.0 + along / 111_194.926_644_558_74,
            -88.0,
            0.0,
            70.0,
            alt,
            vr,
        )
    };
    let mut r = rig(&c);
    for k in 0..=30 {
        let o = cycle(
            &mut r,
            k * S,
            &[dep(k, 1200.0 + 25.0 * k as f32, 1500.0)],
            &world,
        );
        assert_eq!(o.stats.violations, 0, "cycle {k}");
    }
    // Levelling off at 1,050 ft, 50 ft below terrain plus the clearance.
    let mut r = rig(&c);
    for k in 0..=30 {
        cycle(&mut r, k * S, &[dep(k, 1050.0, 0.0)], &world);
    }
    msaw_finish(&mut r.st, &mut r.alerts);
    assert_eq!(r.alerts.items.len(), 1);
    assert_eq!(r.alerts.items[0].worst_kind, FloorKind::Terrain);
    assert_eq!(r.alerts.items[0].worst_floor_ft, 1100);
    // The same flight outside the corridor (3 km east of the line) is held to terrain plus the
    // general clearance (500 ft), not the corridor's 100 ft.
    let mut r = rig(&c);
    for k in 0..=30 {
        let mut t = dep(k, 1200.0 + 25.0 * k as f32, 1500.0);
        t.lon_deg = -88.0 + 3000.0 / (111_194.926_644_558_74 * 40.0f64.to_radians().cos());
        cycle(&mut r, k * S, &[t], &world);
    }
    msaw_finish(&mut r.st, &mut r.alerts);
    assert_eq!(r.alerts.items.len(), 1);
    assert_eq!(r.alerts.items[0].worst_kind, FloorKind::Terrain);
    assert_eq!(r.alerts.items[0].worst_floor_ft, 1500);
}

// REQ: OA-MSAW-053
#[test]
fn a_runway_corridor_holds_the_threshold_elevation_and_the_approach_clearance_and_no_chart() {
    let mut c = cfg();
    let mut k = departure_corridor();
    k.kind = CK_RUNWAY;
    k.length_m = 2500.0;
    put_corridor(&mut c, 0, k);
    set_corridor_count(&mut c, 1);
    let at = |along_m: f64| {
        let p = SamplePoint {
            lat_e7: (((40.0 + along_m / 111_194.926_644_558_74) * 1e7).round()) as i32,
            lon_e7: -880_000_000,
            radius_m: 100.0,
            track_deg: 0,
        };
        corridor_hit_linear(&c, &p)
    };
    assert_eq!(
        at(1000.0),
        Some(CorridorHit {
            surface_ft: Some(600 - 300),
            clearance_ft: 0,
            kinds: KB_RUNWAY,
        })
    );
    assert_eq!(at(2450.0), None, "the circle reaches past the far end");
    assert_eq!(at(50.0), None, "the circle reaches past the near end");
}

// REQ: OA-MSAW-054
#[test]
fn the_corridor_index_gives_the_answer_of_looking_at_every_corridor() {
    let mut state = 12345u64;
    let mut rnd = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 11) as f64) / ((1u64 << 53) as f64)
    };
    let mut c = cfg();
    for k in 0..400 {
        put_corridor(
            &mut c,
            k,
            Corridor {
                kind: [CK_APPROACH, CK_RUNWAY, CK_DEPARTURE][k % 3],
                thr_lat_e7: 400_000_000 + (rnd() * 1.0e7) as i32 - 5_000_000,
                thr_lon_e7: -880_000_000 + (rnd() * 1.0e7) as i32 - 5_000_000,
                out_bearing_deg: rnd() * 360.0,
                length_m: 1000.0 + rnd() * 20_000.0,
                near_half_width_m: 100.0 + rnd() * 600.0,
                far_half_width_m: 100.0 + rnd() * 2000.0,
                thr_elev_ft: (rnd() * 3000.0) as i32,
                faf_alt_ft: (rnd() * 6000.0) as i32,
                land_from_m: 0.0,
                pave_half_m: 0.0,
                far_elev_ft: 0,
                path_angle_deg: 3.0,
                tch_ft: 50,
            },
        );
    }
    set_corridor_count(&mut c, 400);
    let ix = corridor_index_new(&c).unwrap();
    assert!(ix.len() >= 400);
    let (mut inside, mut outside) = (0u32, 0u32);
    for _ in 0..20_000 {
        let p = SamplePoint {
            lat_e7: 400_000_000 + (rnd() * 1.0e7) as i32 - 5_000_000,
            lon_e7: -880_000_000 + (rnd() * 1.0e7) as i32 - 5_000_000,
            radius_m: (rnd() * 700.0) as f32,
            track_deg: (rnd() * 361.0) as i16 - 1,
        };
        let (fast, slow) = (corridor_hit_at(&c, &ix, &p), corridor_hit_linear(&c, &p));
        assert_eq!(fast, slow, "{p:?}");
        if slow.is_some() {
            inside += 1;
        } else {
            outside += 1;
        }
    }
    assert!(
        inside > 500 && outside > 500,
        "{inside} inside, {outside} outside"
    );
}

// REQ: OA-MSAW-093
#[test]
fn the_corridor_index_and_hit_are_those_of_the_same_geometry_away_from_the_line_across_180() {
    let mut state = 987_654_321u64;
    let mut rnd = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 11) as f64) / ((1u64 << 53) as f64)
    };
    // Longitudes (1e-7 degree) within 0.3 degree of the line, wrapped; `plain` moves them to the
    // same geometry 180 degrees from the line, where no wrap exists.
    let wrap = |l: i64| -> i32 {
        let l = if l > 1_800_000_000 {
            l - 3_600_000_000
        } else {
            l
        };
        l as i32
    };
    let plain = |l: i32| -> i32 {
        let l = if l < 0 {
            i64::from(l) + 3_600_000_000
        } else {
            i64::from(l)
        };
        (l - 1_800_000_000) as i32
    };
    let (mut c, mut p_cfg) = (cfg(), cfg());
    for k in 0..200 {
        let lon = 1_800_000_000 + (rnd() * 6.0e6) as i64 - 3_000_000;
        let base = Corridor {
            kind: [CK_APPROACH, CK_RUNWAY, CK_DEPARTURE][k % 3],
            thr_lat_e7: 400_000_000 + (rnd() * 4.0e6) as i32 - 2_000_000,
            thr_lon_e7: wrap(lon),
            out_bearing_deg: rnd() * 360.0,
            length_m: 1000.0 + rnd() * 20_000.0,
            near_half_width_m: 100.0 + rnd() * 600.0,
            far_half_width_m: 100.0 + rnd() * 2000.0,
            thr_elev_ft: (rnd() * 3000.0) as i32,
            faf_alt_ft: (rnd() * 6000.0) as i32,
            land_from_m: 0.0,
            pave_half_m: 0.0,
            far_elev_ft: 0,
            path_angle_deg: 3.0,
            tch_ft: 50,
        };
        put_corridor(&mut c, k, base);
        put_corridor(
            &mut p_cfg,
            k,
            Corridor {
                thr_lon_e7: plain(base.thr_lon_e7),
                ..base
            },
        );
    }
    set_corridor_count(&mut c, 200);
    set_corridor_count(&mut p_cfg, 200);
    let (ix, p_ix) = (
        corridor_index_new(&c).unwrap(),
        corridor_index_new(&p_cfg).unwrap(),
    );
    let (mut across, mut hits) = (0u32, 0u32);
    for _ in 0..20_000 {
        let lon = wrap(1_800_000_000 + (rnd() * 8.0e6) as i64 - 4_000_000);
        let p = SamplePoint {
            lat_e7: 400_000_000 + (rnd() * 4.0e6) as i32 - 2_000_000,
            lon_e7: lon,
            radius_m: (rnd() * 700.0) as f32,
            track_deg: (rnd() * 361.0) as i16 - 1,
        };
        let q = SamplePoint {
            lon_e7: plain(lon),
            ..p
        };
        let (fast, slow) = (corridor_hit_at(&c, &ix, &p), corridor_hit_linear(&c, &p));
        assert_eq!(fast, slow, "{p:?}");
        assert_eq!(fast, corridor_hit_at(&p_cfg, &p_ix, &q), "{p:?}");
        across += u32::from(lon < 0);
        hits += u32::from(slow.is_some());
    }
    assert!(
        across > 5000 && across < 15_000 && hits > 300,
        "{across} west of the line, {hits} hits"
    );
}

// REQ: OA-MSAW-057
#[test]
fn below_the_chart_but_above_the_alert_floor_is_listed_and_counted_and_never_an_alert() {
    // An aircraft level at 2,600 ft over 1,100 ft terrain (1,500 ft above it) with the chart at
    // 3,000 ft: 400 ft below the MVA, far above terrain plus 500 ft.
    let mut r = rig(&cfg());
    let a = tr(7, 40.0, -88.0, 0.0, 80.0, 2600.0, 0.0);
    let o = cycle(&mut r, S, &[a], &flat(1100, 3000));
    assert_eq!(o.stats.violations, 0);
    assert_eq!(o.stats.below_mva, 1);
    assert_eq!(r.skips.items.len(), 1);
    assert_eq!(r.skips.items[0].why, SkipWhy::BelowMva);
    assert_eq!(o.report, NetReport::Running, "not a shortfall of the net");
    assert_eq!(msaw_open_len(&r.st), 0);
    // Above the chart: nothing. Below terrain plus the clearance: an alert, and no below-MVA row.
    let mut r = rig(&cfg());
    let o = cycle(
        &mut r,
        S,
        &[tr(7, 40.0, -88.0, 0.0, 80.0, 3100.0, 0.0)],
        &flat(1100, 3000),
    );
    assert_eq!((o.stats.below_mva, o.stats.violations), (0, 0));
    let o = cycle(
        &mut r,
        2 * S,
        &[tr(7, 40.0, -88.0, 0.0, 80.0, 1500.0, 0.0)],
        &flat(1100, 3000),
    );
    assert_eq!((o.stats.below_mva, o.stats.violations), (0, 1));
    // No chart at all: no row and the net still runs.
    let mut r = rig(&cfg());
    let o = cycle(
        &mut r,
        S,
        &[tr(7, 40.0, -88.0, 0.0, 80.0, 2600.0, 0.0)],
        &flat(1100, FLOOR_NONE),
    );
    assert_eq!((o.stats.below_mva, o.stats.no_coverage), (0, 0));
    assert_eq!(o.report, NetReport::Running);
}

// REQ: OA-MSAW-058
#[test]
fn an_area_clearance_replaces_the_general_one_outside_the_corridors() {
    let c = cfg();
    let s = FloorSample {
        terrain_ft: 1000,
        obstacle_ft: FLOOR_NONE,
        obstacle_covered: true,
        mva_ft: FLOOR_NONE,
        gtm_clearance_ft: 200,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    };
    assert_eq!(floor_of(&s, None, &c), Some((1200, FloorKind::Terrain)));
    let general = FloorSample {
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
        ..s
    };
    assert_eq!(
        floor_of(&general, None, &c),
        Some((1500, FloorKind::Terrain))
    );
    // In a corridor the corridor's clearance holds, but the area's own clearance is a lower bound
    // there too: a deliberate site setting is never undercut (OA-MSAW-067).
    assert_eq!(floor_of(&s, surf(0), &c), Some((1200, FloorKind::Terrain)));
    let tight = FloorSample {
        gtm_clearance_ft: 50,
        ..s
    };
    assert_eq!(
        floor_of(&tight, surf(0), &c),
        Some((1100, FloorKind::Terrain))
    );
}

/// The capture box of the A2.08 standard: 1 NM either side of the centreline all along.
fn box_cfg() -> MsawConfig {
    let mut c = corridor_cfg();
    c.corridors[0].near_half_width_m = 1852.0;
    c.corridors[0].far_half_width_m = 1852.0;
    c
}

/// Metres east of the centreline in degrees of longitude at 40 N.
fn east_deg(m: f64) -> f64 {
    -88.0 + m / (111_194.926_644_558_74 * 40.0f64.to_radians().cos())
}

// REQ: OA-MSAW-060
#[test]
fn an_approach_inside_the_capture_box_is_judged_by_the_surface_and_outside_it_by_the_general_floor()
{
    let world = ridge_world(600, 600);
    // 400 ft below the path, 8,000 m out: under the surface, above terrain plus 500 ft.
    let mut t = final_track(0, 8000.0, -400.0, 0.0);
    t.lon_deg = east_deg(0.8 * 1852.0);
    let mut r = rig(&box_cfg());
    let o = cycle(&mut r, S, &[t], &world);
    assert_eq!(o.stats.violations, 1);
    assert_eq!(msaw_open(&r.st)[0].worst_kind, FloorKind::Procedure);
    // 1.2 NM off the centreline is outside the box: the general rules, no alert.
    t.lon_deg = east_deg(1.2 * 1852.0);
    let mut r = rig(&box_cfg());
    let o = cycle(&mut r, S, &[t], &world);
    assert_eq!(o.stats.violations, 0);
}

fn airport_world(terrain: i32, tower_top: i32) -> impl Fn(i32, i32) -> FloorSample {
    move |_, _| FloorSample {
        terrain_ft: terrain,
        obstacle_ft: tower_top,
        obstacle_covered: true,
        mva_ft: FLOOR_NONE,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: 200,
        apt_ceiling_ft: terrain + 3000,
    }
}

// REQ: OA-MSAW-059
#[test]
fn a_visual_base_leg_in_an_airport_area_alerts_only_for_a_tower_and_the_floor_is_never_an_inhibit()
{
    // 900 ft AGL over flat terrain, descending 500 ft/min: 1,000 ft in a minute, above terrain
    // plus 200 ft (800) and below terrain plus the general 500 ft (1,100).
    let base = tr(5, 40.0, -88.0, 70.0, 0.0, 1500.0, -500.0);
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[base], &airport_world(600, FLOOR_NONE));
    assert_eq!(o.stats.violations, 0);
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[base], &flat(600, FLOOR_NONE));
    assert_eq!(o.stats.violations, 1, "the general floor would alert");
    // 150 ft above a 1,000 ft tower (top 1,600 ft) within the radius: the area's 200 ft holds for
    // the obstacle as for terrain, and the track alerts; at 250 ft above it, it does not.
    let level = tr(5, 40.0, -88.0, 70.0, 0.0, 1750.0, 0.0);
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[level], &airport_world(600, 1600));
    assert_eq!(o.stats.violations, 1);
    assert_eq!(msaw_open(&r.st)[0].worst_kind, FloorKind::Obstacle);
    assert_eq!(msaw_open(&r.st)[0].worst_floor_ft, 1800);
    let clear = tr(5, 40.0, -88.0, 70.0, 0.0, 1850.0, 0.0);
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[clear], &airport_world(600, 1600));
    assert_eq!(o.stats.violations, 0);
    // Above the area's ceiling the general clearance holds again.
    let high = tr(5, 40.0, -88.0, 70.0, 0.0, 4000.0, -3500.0);
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[high], &airport_world(600, FLOOR_NONE));
    assert_eq!(o.stats.violations, 1);
    assert_eq!(msaw_open(&r.st)[0].worst_floor_ft, 800);
}

// REQ: OA-MSAW-004, OA-MSAW-011, OA-MSAW-039
#[test]
fn resilience_terrain_gap_during_active_warning_recovers_with_clean_control() {
    let mut config = cfg();
    config.wide_degrade_share = 0.4;
    let mut r = rig(&config);
    let hazard = tr(21, 40.0, -88.0, 0.0, 0.0, 1550.0, -600.0);
    let control = tr(22, 40.2, -88.0, 0.0, 0.0, 2600.0, 0.0);
    let full = flat(900, FLOOR_NONE);

    let opened = cycle(&mut r, S, &[hazard, control], &full);
    assert_eq!(opened.stats.violations, 1);
    let warning_ns = msaw_open(&r.st)
        .iter()
        .find(|alert| alert.addr == 21)
        .and_then(|alert| alert.warning_ns)
        .expect("synthetic terrain hazard enters warning");
    assert!(!msaw_open(&r.st).iter().any(|alert| alert.addr == 22));

    // The terrain tile covering the hazard is temporarily unavailable. Its paired control keeps
    // full coverage, and the already published warning remains open while the net degrades.
    let temporary_terrain_gap = |lat: i32, lon: i32| {
        let sample = full(lat, lon);
        if (399_000_000..401_000_000).contains(&lat) {
            FloorSample {
                terrain_ft: FLOOR_NONE,
                ..sample
            }
        } else {
            sample
        }
    };
    let degraded = cycle(&mut r, 2 * S, &[hazard, control], &temporary_terrain_gap);
    assert_eq!(degraded.stats.no_coverage, 1);
    assert!(matches!(
        degraded.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 1,
            ..
        }
    ));
    assert_eq!(
        msaw_open(&r.st)
            .iter()
            .find(|alert| alert.addr == 21)
            .and_then(|alert| alert.warning_ns),
        Some(warning_ns),
        "terrain loss must not clear the active warning"
    );

    let recovered = cycle(&mut r, 3 * S, &[hazard, control], &full);
    assert_eq!(recovered.report, NetReport::Running);
    assert_eq!(recovered.stats.violations, 1);
    assert_eq!(recovered.stats.opened, 0);
    assert!(!msaw_open(&r.st).iter().any(|alert| alert.addr == 22));
    assert_eq!(
        msaw_open(&r.st)
            .iter()
            .find(|alert| alert.addr == 21)
            .and_then(|alert| alert.warning_ns),
        Some(warning_ns),
        "restored terrain must resume evaluation without replacing the warning"
    );
}

// REQ: OA-MSAW-064
#[test]
fn an_airport_area_keeps_the_general_look_ahead_and_only_a_capture_box_shortens_it() {
    // 2,000 ft, 1,200 ft above the area floor (terrain 600 + 200), descending 1,500 ft/min: 1,625 ft
    // in 15 s, 500 ft in 60 s. The area's 200 ft clearance holds, with the general 60 s: the path
    // reaches 500 ft, below the area floor.
    let arrival = tr(9, 40.0, -88.0, 70.0, 0.0, 2000.0, -1500.0);
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[arrival], &airport_world(600, FLOOR_NONE));
    assert_eq!(o.stats.violations, 1);
    // A path that stays above the area floor in 60 s is clear.
    let gentle = tr(9, 40.0, -88.0, 70.0, 0.0, 2000.0, -500.0);
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[gentle], &airport_world(600, FLOOR_NONE));
    assert_eq!(o.stats.violations, 0);
    // Below the area's floor now: an alert at once, with a time to violation of zero.
    let low = tr(9, 40.0, -88.0, 70.0, 0.0, 700.0, 0.0);
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[low], &airport_world(600, FLOOR_NONE));
    assert_eq!(o.stats.violations, 1);
    assert_eq!(msaw_open(&r.st)[0].ttv_min_s, 0.0);
}

// REQ: OA-MSAW-064
#[test]
fn the_guam_descent_in_a_terminal_area_alerts_as_early_as_outside_it() {
    let first = |terminal: bool| {
        let mut r = rig(&cfg());
        for c in 0..60 {
            let world = |la: i32, lo: i32| {
                let mut s = ridge(la, lo);
                if terminal {
                    s.apt_clearance_ft = 500;
                    s.apt_ceiling_ft = 100_000;
                }
                s
            };
            cycle(&mut r, c * S, &[approach(c)], &world);
        }
        msaw_finish(&mut r.st, &mut r.alerts);
        assert_eq!(r.alerts.items.len(), 1, "the alert is not lost");
        r.alerts.items[0].start_ns
    };
    // The area does not shorten the look-ahead (only a capture box does).
    assert_eq!((first(false), first(true)), (0, 0));
}

// REQ: OA-MSAW-065
#[test]
fn an_altitude_past_the_hold_is_not_monitored_is_counted_and_listed_and_ends_an_open_alert() {
    let mut old = tr(9, 40.0, -88.0, 70.0, 0.0, 700.0, 0.0);
    let mut r = rig(&cfg());
    // An alert opens on a fresh altitude below the area floor (800 ft).
    cycle(&mut r, S, &[old], &airport_world(600, FLOOR_NONE));
    assert_eq!(msaw_open_len(&r.st), 1);
    old.alt_age_s = 40.0;
    // Another aircraft in the air keeps the lost share within what degrades the net.
    let other = tr(12, 40.5, -88.0, 70.0, 0.0, 20_000.0, 0.0);
    let o = cycle(
        &mut r,
        2 * S,
        &[old, other],
        &airport_world(600, FLOOR_NONE),
    );
    assert_eq!(
        (o.stats.alt_stale, o.stats.evaluated, o.stats.violations),
        (1, 1, 0)
    );
    assert!(r
        .skips
        .items
        .iter()
        .any(|s| s.why == SkipWhy::AltitudeStale));
    assert_eq!(r.skips.items.last().unwrap().why, SkipWhy::ProtectionLost);
    assert_eq!(
        o.report,
        NetReport::Running,
        "a gap of the aircraft, not of the net"
    );
    // The alert stays open, protection lost, and is counted whatever the share.
    assert_eq!(
        (o.stats.protection_lost, o.stats.protection_lost_open),
        (1, 1)
    );
    assert_eq!(msaw_open_len(&r.st), 1);
    assert_eq!(msaw_open(&r.st)[0].end_reason, END_LOST_ALTITUDE_STALE);
    // It ends with the reason when the track is gone.
    cycle(&mut r, 3 * S, &[other], &airport_world(600, FLOOR_NONE));
    assert_eq!(msaw_open_len(&r.st), 0);
    assert_eq!(r.alerts.items.len(), 1);
    assert_eq!(r.alerts.items[0].end_reason, END_LOST_ALTITUDE_STALE);
    // An unknown age is taken as fresh and counted.
    old.alt_age_s = f32::NAN;
    let o = cycle(&mut r, 4 * S, &[old], &airport_world(600, FLOOR_NONE));
    assert_eq!((o.stats.alt_stale, o.stats.alt_age_unknown), (0, 1));
}

// REQ: OA-MSAW-068
#[test]
fn a_stale_altitude_within_the_hold_is_extrapolated_down_never_up_and_says_so() {
    let world = airport_world(600, FLOOR_NONE);
    let mut t = tr(9, 40.0, -88.0, 70.0, 0.0, 900.0, -600.0);
    let mut r = rig(&cfg());
    // 20 s stale: 900 - 600 * 20 / 60 = 700 ft, below the floor now: an alert, flagged.
    t.alt_age_s = 20.0;
    let o = cycle(&mut r, 2 * S, &[t], &world);
    assert_eq!((o.stats.alt_extrapolated, o.stats.violations), (1, 1));
    assert_eq!(
        r.skips.items.last().unwrap().why,
        SkipWhy::AltitudeExtrapolated
    );
    assert_eq!(
        msaw_open(&r.st)[0].flags & AF_STALE_EXTRAPOLATED,
        AF_STALE_EXTRAPOLATED
    );
    // A climb is never extrapolated: the altitude is judged as it was.
    let mut up = tr(10, 40.0, -88.0, 70.0, 0.0, 900.0, 600.0);
    up.alt_age_s = 20.0;
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[up], &world);
    assert_eq!((o.stats.alt_extrapolated, o.stats.violations), (1, 0));
    // An unknown rate on a stale altitude is carried down at 1,000 ft/min: 900 - 333 = 567 ft, below
    // the floor, flagged.
    let mut flat = tr(11, 40.0, -88.0, 70.0, 0.0, 900.0, f32::NAN);
    flat.alt_age_s = 20.0;
    let o = cycle(&mut r, 2 * S, &[flat], &world);
    assert_eq!(o.stats.violations, 1);
    assert_ne!(msaw_open(&r.st)[0].flags & AF_RATE_UNKNOWN, 0);
    // Any age above nothing carries a descent on: 4 s at 600 ft/min takes 800 ft to 760 ft.
    let mut fresh = tr(13, 40.0, -88.0, 70.0, 0.0, 800.0, -600.0);
    fresh.alt_age_s = 4.0;
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[fresh], &world);
    assert_eq!((o.stats.alt_extrapolated, o.stats.violations), (0, 1));
}

// REQ: OA-MSAW-068
#[test]
fn a_fresh_altitude_of_unknown_rate_is_carried_on_as_a_1000_fpm_descent() {
    // The floor is 2000 + 500 = 2500 ft. A fresh altitude 4 s old at 2550 ft carried on at
    // 1000 ft/min is 2550 - 1000 * 4 / 60 = 2483.33 ft, which is what the alert reports.
    let mut r = rig(&cfg());
    let mut a = tr(1, 40.0, -88.0, 0.0, 0.0, 2550.0, f32::NAN);
    a.alt_age_s = 4.0;
    let o = cycle(&mut r, S, &[a], &flat(2000, 100));
    assert_eq!((o.stats.alt_extrapolated, o.stats.violations), (0, 1));
    assert!((f64::from(msaw_open(&r.st)[0].alt_ft) - 2483.333).abs() < 0.01);
    // A known level rate carries nothing on: 2550 ft stays above the floor, no alert.
    let mut r = rig(&cfg());
    let mut b = tr(2, 40.0, -88.0, 0.0, 0.0, 2550.0, 0.0);
    b.alt_age_s = 4.0;
    let o = cycle(&mut r, S, &[b], &flat(2000, 100));
    assert_eq!(o.stats.violations, 0);
    assert!(msaw_open(&r.st).is_empty());
}

// REQ: OA-MSAW-068
#[test]
fn an_altitude_newer_than_the_cycle_is_judged_as_measured_not_carried_back() {
    // An age below zero (the altitude is newer than the cycle time) carries nothing: the floor is
    // 2500 ft and a climb of 3000 ft/min carried back 4 s would read 2550 - 200 = 2350 ft.
    let mut r = rig(&cfg());
    let mut a = tr(1, 40.0, -88.0, 0.0, 0.0, 2550.0, 3000.0);
    a.alt_age_s = -4.0;
    let o = cycle(&mut r, S, &[a], &flat(2000, 100));
    assert_eq!((o.stats.alt_extrapolated, o.stats.violations), (0, 0));
    assert!(msaw_open(&r.st).is_empty());
}

// REQ: OA-MSAW-068
#[test]
fn an_alert_stays_open_while_its_altitude_is_stale_within_the_hold_and_ends_lost_after() {
    let world = airport_world(600, FLOOR_NONE);
    let mut t = tr(9, 40.0, -88.0, 70.0, 0.0, 700.0, 0.0);
    let mut r = rig(&cfg());
    cycle(&mut r, S, &[t], &world);
    assert_eq!(msaw_open_len(&r.st), 1);
    // Stale from 13 s to 29 s, and now clear (carried level at 2,000 ft): held open past the 5 s
    // hysteresis.
    t.alt_ft = 2000.0;
    for (k, age) in [(2, 13.0f32), (10, 21.0), (20, 29.0)] {
        t.alt_age_s = age;
        cycle(&mut r, k * S, &[t], &world);
        assert_eq!(msaw_open_len(&r.st), 1, "held open at {k} s");
    }
    // Past the hold it stays open, lost; it ends, lost, when the track is gone.
    t.alt_age_s = 31.0;
    cycle(&mut r, 21 * S, &[t], &world);
    assert_eq!(msaw_open_len(&r.st), 1);
    cycle(&mut r, 22 * S, &[], &world);
    assert_eq!(msaw_open_len(&r.st), 0);
    assert_eq!(r.alerts.items[0].end_reason, END_LOST_ALTITUDE_STALE);
}

// REQ: OA-MSAW-069
#[test]
fn the_net_degrades_when_more_than_the_share_of_airborne_tracks_lose_their_altitude() {
    let world = flat(500, 2000);
    let rows = |n_lost: u32| -> Vec<MsawTrack> {
        (0..4u32)
            .map(|k| {
                let mut t = tr(
                    k + 1,
                    40.0 + f64::from(k) * 0.1,
                    -88.0,
                    0.0,
                    100.0,
                    20_000.0,
                    0.0,
                );
                if k < n_lost {
                    t.alt_ft = f32::NAN;
                }
                t
            })
            .collect()
    };
    let mut r = rig(&cfg());
    // Two of four is the share, not more: running. Three of four is more: input missing.
    let o = cycle(&mut r, S, &rows(2), &world);
    assert_eq!(o.report, NetReport::Running);
    let o = cycle(&mut r, 2 * S, &rows(3), &world);
    assert!(matches!(
        o.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 3,
            ..
        }
    ));
    assert_eq!(o.stats.alt_loss, 3);
}

/// The strip along a runway north from 1 NM before the threshold at 40 N, 88 W, 4,352 m long and
/// 600 m either side, with the runway itself from 1,852 m.
fn runway_strip() -> Corridor {
    Corridor {
        kind: CK_RUNWAY,
        thr_lat_e7: (south_m(1852.0) * 1e7).round() as i32,
        thr_lon_e7: -880_000_000,
        out_bearing_deg: 0.0,
        length_m: 4352.0,
        near_half_width_m: 600.0,
        far_half_width_m: 600.0,
        thr_elev_ft: 600,
        faf_alt_ft: 600,
        land_from_m: 1852.0,
        pave_half_m: 30.0,
        far_elev_ft: 600,
        path_angle_deg: 3.0,
        tch_ft: 50,
    }
}

/// The 3 degree final to the threshold at 600 ft, the runway strip, terrain 300 ft (below runway
/// level) and a 100 ft allowance.
fn landing_cfg() -> MsawConfig {
    let mut c = corridor_cfg();
    c.approach_allowance_ft = 100;
    c.corridors[0].faf_alt_ft = 2000;
    put_corridor(&mut c, 1, runway_strip());
    set_corridor_count(&mut c, 2);
    c
}

fn landing_world(obstacle_top: i32, obstacle_m_short: f64) -> impl Fn(i32, i32) -> FloorSample {
    move |lat_e7, _| {
        let m_south = (40.0 - f64::from(lat_e7) / 1e7) * 111_194.926_644_558_74;
        FloorSample {
            terrain_ft: 300,
            obstacle_ft: if (m_south - obstacle_m_short).abs() < 250.0 {
                obstacle_top
            } else {
                FLOOR_NONE
            },
            obstacle_covered: true,
            mva_ft: 100,
            gtm_clearance_ft: FLOOR_NONE,
            apt_clearance_ft: FLOOR_NONE,
            apt_ceiling_ft: FLOOR_NONE,
        }
    }
}

// REQ: OA-MSAW-070
#[test]
fn a_normal_three_degree_landing_from_8_nm_to_touchdown_gives_no_alert() {
    let c = landing_cfg();
    let world = landing_world(FLOOR_NONE, 0.0);
    let mut r = rig(&c);
    let mut landed = 0;
    // 8 NM out to 3 s after passing the 50 ft threshold crossing height: the roll-out is the
    // aircraft on the ground.
    for k in 0..=250 {
        let t = final_track(k, 14_816.0, 0.0, -722.0);
        if t.alt_ft < 600.0 {
            break;
        }
        let o = cycle(&mut r, k * S, &[t], &world);
        assert_eq!(o.stats.violations, 0, "cycle {k}");
        landed += o.stats.landings;
    }
    assert!(landed > 0, "the path was seen reaching the runway");
    msaw_finish(&mut r.st, &mut r.alerts);
    assert!(r.alerts.items.is_empty());
}

// REQ: OA-MSAW-070
#[test]
fn a_final_300_ft_below_the_path_at_1_nm_alerts_on_the_surface() {
    let c = landing_cfg();
    let world = landing_world(FLOOR_NONE, 0.0);
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[final_track(0, 2100.0, -300.0, -722.0)], &world);
    assert_eq!(o.stats.violations, 1);
    assert_eq!(msaw_open(&r.st)[0].worst_kind, FloorKind::Procedure);
    // On the path it does not.
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[final_track(0, 2100.0, 0.0, -722.0)], &world);
    assert_eq!(o.stats.violations, 0);
}

// REQ: OA-MSAW-070
#[test]
fn a_final_that_will_hit_a_200_ft_obstacle_half_a_mile_short_alerts_and_one_above_it_does_not() {
    let c = landing_cfg();
    // A 150 ft tower (750 ft MSL), 926 m short of the threshold: no clearance is added on the
    // final, so the 3 degree path (810 ft there) clears it.
    let mut r = rig(&c);
    let o = cycle(
        &mut r,
        S,
        &[final_track(0, 1900.0, 0.0, -722.0)],
        &landing_world(750, 926.0),
    );
    assert_eq!(o.stats.violations, 0);
    // A 200 ft tower (800 ft MSL) that the path will hit, 100 ft low: an alert on the obstacle.
    let mut r = rig(&c);
    let o = cycle(
        &mut r,
        S,
        &[final_track(0, 1900.0, -100.0, -722.0)],
        &landing_world(800, 926.0),
    );
    assert_eq!(o.stats.violations, 1);
    assert_eq!(msaw_open(&r.st)[0].worst_kind, FloorKind::Obstacle);
}

// REQ: OA-MSAW-070
#[test]
fn a_path_that_reaches_the_runway_elevation_short_of_the_runway_is_no_landing_and_alerts() {
    let c = landing_cfg();
    let world = landing_world(FLOOR_NONE, 0.0);
    // 150 ft under the path 1,200 m out, descending 722 ft/min: it reaches 600 ft about 500 m short
    // of the threshold, in the strip's lead-in, which is not the runway.
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[final_track(0, 1200.0, -150.0, -722.0)], &world);
    assert_eq!(o.stats.violations, 1);
    assert_eq!(o.stats.landings, 0);
}

// REQ: OA-MSAW-070
#[test]
fn a_point_over_the_pavement_gets_the_interpolated_runway_elevation_and_the_margin_gives_none() {
    let mut k = runway_strip();
    k.far_elev_ft = 660;
    let at = |along_m: f64, cross_m: f64| {
        runway_elev_at(
            &k,
            ((south_m(1852.0 - along_m) * 1e7).round()) as i32,
            ((-88.0 + cross_m / (111_194.926_644_558_74 * 40.0f64.to_radians().cos())) * 1e7)
                .round() as i32,
            0.0,
        )
    };
    // The runway runs from 1,852 m (600 ft) to 4,352 m (660 ft) along the strip.
    assert_eq!(at(1900.0, 0.0), Some(600 + 60 * 48 / 2500));
    assert_eq!(at(3103.0, 0.0), Some(630));
    assert_eq!(at(4300.0, 0.0), Some(658));
    // Short of the threshold (the lead-in), past the far end, and in the margin beside the pavement
    // (30 m half-width, 60 m allowed): no landing.
    assert_eq!(at(1500.0, 0.0), None);
    assert_eq!(at(4400.0, 0.0), None);
    assert!(at(3000.0, 85.0).is_some());
    assert_eq!(at(3000.0, 95.0), None);
    // The strip itself still holds a wider circle, with clearance nil, for the floor.
    assert!(k.near_half_width_m > 500.0);
    // The predicate of a violation is the plain comparison.
    assert!(violates(599, 600) && !violates(600, 600));
}

// REQ: OA-MSAW-067
#[test]
fn an_explicit_area_clearance_is_a_lower_bound_inside_a_corridor_too() {
    let c = cfg();
    let s = FloorSample {
        terrain_ft: 1000,
        obstacle_ft: FLOOR_NONE,
        obstacle_covered: true,
        mva_ft: FLOOR_NONE,
        gtm_clearance_ft: 400,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    };
    // The corridor's 100 ft would give 1,100: the site's 400 ft holds.
    assert_eq!(floor_of(&s, surf(0), &c), Some((1400, FloorKind::Terrain)));
    // An airport area's clearance is not an explicit one: the corridor stays as it is.
    let apt = FloorSample {
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: 400,
        apt_ceiling_ft: 4000,
        ..s
    };
    let resolved = with_airport_area(&apt, 2000);
    assert_eq!(
        floor_of(&resolved, surf(0), &c),
        Some((1100, FloorKind::Terrain))
    );
}

// REQ: OA-MSAW-075
#[test]
fn a_3_5_degree_approach_flown_on_its_path_does_not_alert() {
    let mut c = landing_cfg();
    c.corridors[0].path_angle_deg = 3.5;
    let world = landing_world(FLOOR_NONE, 0.0);
    // 6.1 ft per 100 m of the 3.5 degree path from 50 ft over the 600 ft threshold.
    let on_path = |k: i64| {
        let d = 9000.0 - 70.0 * k as f64;
        let alt = 650.0 + d / 0.3048 * 0.061_164;
        tr(77, south_m(d), -88.0, 0.0, 70.0, alt as f32, -840.0)
    };
    let mut r = rig(&c);
    for k in 0..=100 {
        let t = on_path(k);
        if t.alt_ft < 600.0 {
            break;
        }
        let o = cycle(&mut r, k * S, &[t], &world);
        assert_eq!(o.stats.violations, 0, "cycle {k}");
    }
    // Flown on the steeper path against a surface taken at 3 degrees it would be above it too;
    // flown on the 3 degree path against the 3.5 degree surface it alerts.
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[final_track(0, 6000.0, -250.0, -722.0)], &world);
    assert_eq!(o.stats.violations, 1);
}

/// Terrain by distance south of 40 N and the east offset (metres), for the landing tests.
fn terrain_world(f: impl Fn(f64, f64) -> i32) -> impl Fn(i32, i32) -> FloorSample {
    move |lat_e7, lon_e7| {
        let m_south = (40.0 - f64::from(lat_e7) / 1e7) * 111_194.926_644_558_74;
        let east =
            (f64::from(lon_e7) / 1e7 + 88.0) * 111_194.926_644_558_74 * 40.0f64.to_radians().cos();
        FloorSample {
            terrain_ft: f(m_south, east),
            obstacle_ft: FLOOR_NONE,
            obstacle_covered: true,
            mva_ft: 100,
            gtm_clearance_ft: FLOOR_NONE,
            apt_clearance_ft: FLOOR_NONE,
            apt_ceiling_ft: FLOOR_NONE,
        }
    }
}

/// A track over the runway at `d` m south of 40 N (negative: north of the threshold), `east` m east
/// of the centreline.
fn over_runway(d: f64, east: f64, alt: f32, vr: f32) -> MsawTrack {
    let lon = -88.0 + east / (111_194.926_644_558_74 * 40.0f64.to_radians().cos());
    tr(78, south_m(d), lon, 0.0, 70.0, alt, vr)
}

// REQ: OA-MSAW-070
#[test]
fn a_go_around_a_low_pass_and_a_departure_over_the_runway_are_no_landing_and_alert_on_terrain_ahead(
) {
    let c = landing_cfg();
    // Terrain 1,500 ft from 200 m past the far end (strip end at 2,500 m north of the threshold).
    let world = terrain_world(|m, _| if m < -2700.0 { 1500 } else { 300 });
    // A go-around climbing 800 ft/min from the runway elevation.
    let mut r = rig(&c);
    let o = cycle(
        &mut r,
        S,
        &[over_runway(-1500.0, 0.0, 610.0, 800.0)],
        &world,
    );
    assert_eq!((o.stats.violations, o.stats.landings), (1, 0));
    // A low pass, level 40 ft above the runway: never reaches its elevation.
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[over_runway(-500.0, 0.0, 640.0, 0.0)], &world);
    assert_eq!((o.stats.violations, o.stats.landings), (1, 0));
    // A departure climbing 400 ft/min that will not clear it.
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[over_runway(-300.0, 0.0, 610.0, 400.0)], &world);
    assert_eq!((o.stats.violations, o.stats.landings), (1, 0));
    // The same track descending onto the runway is a landing, and the terrain beyond the runway is
    // the roll-out's.
    let mut r = rig(&c);
    let o = cycle(
        &mut r,
        S,
        &[over_runway(-300.0, 0.0, 640.0, -300.0)],
        &world,
    );
    assert_eq!((o.stats.violations, o.stats.landings), (0, 1));
}

// REQ: OA-MSAW-070
#[test]
fn a_runway_rising_to_its_far_end_is_landed_on_at_the_elevation_where_the_aircraft_is() {
    let mut c = landing_cfg();
    c.corridors[1].far_elev_ft = 660;
    // The terrain is the runway's own: 600 ft at the threshold, 660 ft at the far end.
    let world = terrain_world(|m, _| 600 + (60.0 * ((-m) / 2500.0)).clamp(0.0, 60.0) as i32);
    let mut r = rig(&c);
    let o = cycle(
        &mut r,
        S,
        &[over_runway(-2300.0, 0.0, 654.0, -300.0)],
        &world,
    );
    assert_eq!((o.stats.violations, o.stats.landings), (0, 1));
    // The threshold elevation alone (600 ft) would not have let it land: the same height 20 ft
    // below the rising runway still does, but a track 20 ft above the surface that is not
    // descending does not reach it.
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[over_runway(-2300.0, 0.0, 690.0, 0.0)], &world);
    assert_eq!(o.stats.landings, 0);
}

// REQ: OA-MSAW-070
#[test]
fn a_canyon_in_the_strip_margin_is_not_landed_on_and_a_missing_setting_is_no_landing() {
    let c = landing_cfg();
    // Terrain 800 ft beside the pavement (more than 100 m from the centreline), 300 ft on it.
    let canyon = terrain_world(|_, e| if e.abs() > 100.0 { 800 } else { 300 });
    let mut r = rig(&c);
    let o = cycle(
        &mut r,
        S,
        &[over_runway(-1000.0, 300.0, 590.0, 0.0)],
        &canyon,
    );
    assert_eq!((o.stats.violations, o.stats.landings), (1, 0));
    // With no altimeter setting the altitude is biased and 500 ft below a 600 ft runway: no landing.
    let flat_runway = terrain_world(|_, _| 600);
    let mut low = over_runway(-1000.0, 0.0, 500.0, 0.0);
    low.flags |= F_QNH_MISSING;
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[low], &flat_runway);
    assert_eq!((o.stats.violations, o.stats.landings), (1, 0));
    // The same track with a setting is a track at the runway and lands.
    let mut r = rig(&c);
    let o = cycle(
        &mut r,
        S,
        &[over_runway(-1000.0, 0.0, 500.0, 0.0)],
        &flat_runway,
    );
    assert_eq!((o.stats.violations, o.stats.landings), (0, 1));
}

// REQ: OA-MSAW-065
#[test]
fn a_flicker_of_the_altitude_does_not_split_the_episode_and_the_count_is_published() {
    let world = airport_world(600, FLOOR_NONE);
    let low = tr(9, 40.0, -88.0, 70.0, 0.0, 700.0, 0.0);
    let mut gone = low;
    gone.alt_ft = f32::NAN;
    let mut r = rig(&cfg());
    cycle(&mut r, S, &[low], &world);
    // The altitude goes for one cycle: the alert is held, protection lost.
    let o = cycle(&mut r, 2 * S, &[gone], &world);
    assert_eq!(
        (o.stats.protection_lost, o.stats.protection_lost_open),
        (1, 1)
    );
    assert_eq!(msaw_open_len(&r.st), 1);
    // It returns, still in violation: the same episode goes on.
    cycle(&mut r, 3 * S, &[low], &world);
    msaw_finish(&mut r.st, &mut r.alerts);
    assert_eq!(r.alerts.items.len(), 1);
    assert_eq!(r.alerts.items[0].start_ns, S);
    assert_eq!(r.alerts.items[0].end_reason, END_CLEAR);
}

// REQ: OA-MSAW-010, OA-MSAW-042, OA-MSAW-064
#[test]
fn resilience_approach_warns_when_the_crossing_enters_the_terminal_horizon() {
    let config = landing_cfg();
    let mut r = rig(&config);
    // The adapted terrain floor is 1,430 ft. At 20 ft/s down from 1,800 ft the
    // aircraft crosses it at 18.5 s, entering the 15 s horizon at the fourth tick.
    let terrain = |_, _| FloorSample {
        gtm_clearance_ft: 430,
        ..flat(1000, FLOOR_NONE)(0, 0)
    };
    for elapsed in 0..=4_u16 {
        let track = over_runway(
            3500.0 - 70.0 * f64::from(elapsed),
            0.0,
            1800.0 - 20.0 * f32::from(elapsed),
            -1200.0,
        );
        let now = (i64::from(elapsed) + 1) * S;
        let out = cycle(&mut r, now, &[track], &terrain);
        assert_eq!(out.report, NetReport::Running);
        assert_eq!(
            out.stats.violations,
            u64::from(elapsed == 4),
            "tick {elapsed}"
        );
    }
    let alert = &msaw_open(&r.st)[0];
    assert_eq!(alert.warning_ns, Some(5 * S));
    assert!((alert.ttv_min_s - 14.5).abs() < 0.01);
}

// REQ: OA-MSAW-010
#[test]
fn resilience_linear_descent_sweep_matches_warning_and_lookahead_edges() {
    let config = cfg();
    let floor_ft = 1400.0;
    let descent_ft_s = 10.0;
    let terrain = flat(900, FLOOR_NONE);

    // The fixture supplies a constant terrain floor and a constant -600 ft/min descent.
    // The crossings exercise both sides of the 20 s warning boundary and the 60 s horizon.
    // At exactly 60 s the track touches the floor; the predicted path never goes below it.
    for (case, crossing_s) in [15.0_f64, 20.0, 25.0, 55.0, 60.0, 65.0]
        .into_iter()
        .enumerate()
    {
        let mut r = rig(&config);
        let altitude_ft = floor_ft + descent_ft_s * crossing_s;
        let track = tr(
            u32::try_from(case + 1).unwrap(),
            40.0,
            -88.0,
            0.0,
            0.0,
            altitude_ft as f32,
            -600.0,
        );
        let out = cycle(&mut r, S, &[track], &terrain);
        let inside_prediction = crossing_s < config.look_ahead_s;
        assert_eq!(
            out.stats.violations,
            u64::from(inside_prediction),
            "t={crossing_s}"
        );

        if inside_prediction {
            let alert = &msaw_open(&r.st)[0];
            let expected_warning = crossing_s <= config.warning_s;
            assert_eq!(
                alert.peak,
                if expected_warning {
                    Grade::Warning
                } else {
                    Grade::Caution
                }
            );
            assert_eq!(
                alert.warning_ns.is_some(),
                expected_warning,
                "t={crossing_s}"
            );
            assert!(
                (f64::from(alert.ttv_min_s) - crossing_s).abs() < 0.01,
                "t={crossing_s}: {}",
                alert.ttv_min_s
            );
        } else {
            assert!(msaw_open(&r.st).is_empty(), "t={crossing_s}");
        }
    }
}

// REQ: OA-MSAW-010, OA-MSAW-015, OA-MSAW-070
#[test]
fn resilience_go_around_warns_before_reaching_high_ground_past_the_runway() {
    let config = landing_cfg();
    let mut r = rig(&config);
    // The threshold is at 40 N. The aircraft starts 300 m north of it and climbs
    // at 10 ft/s while covering 70 m/s. It reaches the terrain step at about 34.3 s,
    // well below its floor, so a 20 s warning is due by about 14.3 s into the flight.
    let north_of_threshold = 2700.0;
    let collision_s = (north_of_threshold - 300.0) / 70.0;
    assert!(800.0 + 10.0 * collision_s < 2100.0);
    let lookup = |point: &SamplePoint| {
        let north_m = (f64::from(point.lat_e7) / 1e7 - 40.0) * 111_194.926_644_558_74;
        let terrain_ft = if north_m + f64::from(point.radius_m) >= north_of_threshold {
            1600
        } else {
            300
        };
        flat(terrain_ft, FLOOR_NONE)(0, 0)
    };
    for elapsed in 0..=14_u16 {
        let track = over_runway(
            -(300.0 + 70.0 * f64::from(elapsed)),
            0.0,
            800.0 + 10.0 * f32::from(elapsed),
            600.0,
        );
        let now = (i64::from(elapsed) + 1) * S;
        let out = cycle_with_lookup(&mut r, now, &[track], lookup);
        assert_eq!(out.stats.landings, 0, "tick {elapsed}");
        if elapsed == 0 {
            let alert = &msaw_open(&r.st)[0];
            assert_eq!(alert.peak, Grade::Caution);
            assert_eq!(alert.warning_ns, None);
        }
    }
    let warning = msaw_open(&r.st)[0].warning_ns.expect("warning by tick 14");
    let elapsed_at_warning_s = i32::try_from((warning - S) / S).unwrap();
    assert!(f64::from(elapsed_at_warning_s) <= collision_s - config.warning_s);
}

// Small offline MSAW qualification. This is a made-up flat terrain case, separate from the Guam
// illustration and from recorded traffic. Truth is declared from the synthetic terrain and
// vertical path before asking the net for an alert.
#[test]
fn synthetic_terrain_warning_scores_declared_violation_and_preserves_warning_through_gaps() {
    const TERRAIN_FT: i32 = 900;
    const CLEARANCE_FT: i32 = 500;
    const FLOOR_FT: i32 = TERRAIN_FT + CLEARANCE_FT;
    const START_ALT_FT: i32 = 1700;
    const DESCENT_FPM: i32 = -600;
    const WARNING_LEAD_S: i64 = 20;
    const VIOLATION_S: i64 = 30;
    const WARNING_EXPECTED_S: i64 = VIOLATION_S - WARNING_LEAD_S;
    const WANT_ALERT: bool = true;
    const NUISANCE_WANTS_ALERT: bool = false;

    // The true altitude is 1,700 - 10t ft. Against a synthetic 1,400 ft floor, the strict
    // below-floor interval begins at t=30 s. A 20 s warning threshold therefore calls for the
    // warning at t=10 s. The control track stays above the floor for the full 60 s look-ahead.
    assert_eq!(FLOOR_FT, 1400);
    assert_eq!(
        START_ALT_FT - FLOOR_FT,
        -DESCENT_FPM / 60 * VIOLATION_S as i32
    );
    let truth_violation_interval_s = (VIOLATION_S, 60);
    let expected_warning_time_s = WARNING_EXPECTED_S;

    let mut r = rig(&cfg());
    let hazard = tr(
        901,
        40.0,
        -88.0,
        0.0,
        0.0,
        START_ALT_FT as f32,
        DESCENT_FPM as f32,
    );
    let control = tr(902, 40.2, -88.0, 0.0, 0.0, 2600.0, -600.0);
    let full_coverage = flat(TERRAIN_FT, FLOOR_NONE);

    // Metrics: misses / declared desired-warning cases; nuisance alerts / declared no-alert
    // control cases. Lead time is the independently declared first violation time minus the
    // observed warning time. All denominators are counts of these two synthetic tracks.
    let first = cycle(&mut r, 0, &[hazard, control], &full_coverage);
    assert_eq!(first.stats.violations, 1);
    let caution = msaw_open(&r.st)
        .iter()
        .find(|alert| alert.addr == 901)
        .expect("declared hazard has an open caution");
    assert_eq!(caution.caution_ns, Some(0));
    assert_eq!(caution.warning_ns, None);
    assert!(!msaw_open(&r.st).iter().any(|alert| alert.addr == 902));

    let mut at_ten = hazard;
    at_ten.alt_ft = 1600.0;
    let second = cycle(&mut r, 10 * S, &[at_ten, control], &full_coverage);
    assert_eq!(second.stats.violations, 1);
    let warning = msaw_open(&r.st)
        .iter()
        .find(|alert| alert.addr == 901)
        .expect("declared hazard remains open");
    let observed_warning = warning.warning_ns.map(|time_ns| time_ns / S);
    let lead_time_s = observed_warning.map_or(0, |time_s| VIOLATION_S - time_s);
    let misses = usize::from(WANT_ALERT && warning.warning_ns.is_none());
    let desired_denominator = usize::from(WANT_ALERT);
    let nuisance_alerts = usize::from(
        !NUISANCE_WANTS_ALERT && msaw_open(&r.st).iter().any(|alert| alert.addr == 902),
    );
    let nuisance_denominator = usize::from(!NUISANCE_WANTS_ALERT);
    assert_eq!((misses, desired_denominator), (0, 1));
    assert_eq!((nuisance_alerts, nuisance_denominator), (0, 1));
    let observed_warning_s = observed_warning.expect("declared warning was detected");
    assert_eq!(observed_warning_s, expected_warning_time_s);
    assert_eq!(lead_time_s, WARNING_LEAD_S);
    assert_eq!(truth_violation_interval_s.0, VIOLATION_S);
    assert!(truth_violation_interval_s.1 > truth_violation_interval_s.0);

    // During the active warning, the hazard loses altitude and the control loses floor coverage.
    // Both are explicit input gaps. The active warning stays published and the net degrades.
    let mut lost_altitude = at_ten;
    lost_altitude.alt_ft = f32::NAN;
    lost_altitude.vrate_fpm = f32::NAN;
    let no_control_coverage = |lat: i32, lon: i32| {
        let sample = full_coverage(lat, lon);
        if (402_000_000..403_000_000).contains(&lat) {
            FloorSample {
                obstacle_covered: false,
                ..sample
            }
        } else {
            sample
        }
    };
    let degraded = cycle(
        &mut r,
        11 * S,
        &[lost_altitude, control],
        &no_control_coverage,
    );
    assert_eq!(
        (degraded.stats.alt_missing, degraded.stats.no_coverage),
        (1, 1)
    );
    assert!(matches!(
        degraded.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            ..
        }
    ));
    let preserved = msaw_open(&r.st)
        .iter()
        .find(|alert| alert.addr == 901)
        .expect("input loss must not clear the warning");
    assert_eq!(preserved.warning_ns, Some(expected_warning_time_s * S));
    assert_eq!(preserved.end_reason, END_LOST_ALTITUDE_MISSING);
}

#[test]
fn synthetic_per_second_descent_and_level_off_score_warning_and_safe_control() {
    const TERRAIN_FT: i32 = 900;
    const FLOOR_FT: i32 = TERRAIN_FT + 500;
    const WARNING_S: i64 = 10;
    const VIOLATION_ENTRY_S: i64 = 30;

    // Declared truth comes from the input trajectories: the hazard descends 10 ft/s from 1,700
    // ft and is strictly below the 1,400 ft floor after t=30. The control descends only through
    // t=10, then levels at 1,850 ft. Its desired alert is false for the whole scripted window.
    assert_eq!(FLOOR_FT, 1400);
    let mut r = rig(&cfg());
    let full = flat(TERRAIN_FT, FLOOR_NONE);
    let mut detected_warning_s = None;
    let mut hazard_warning_survived_gap = false;
    let mut control_alerted = false;

    for tick in 0..=30 {
        let hazard_alt = if tick == 11 {
            f32::NAN
        } else {
            1700.0 - 10.0 * tick as f32
        };
        let hazard_rate = if tick == 11 { f32::NAN } else { -600.0 };
        let hazard = tr(911, 40.0, -88.0, 0.0, 0.0, hazard_alt, hazard_rate);
        let control_alt = if tick < 10 {
            1900.0 - 5.0 * tick as f32
        } else {
            1850.0
        };
        let control_rate = if tick < 10 { -300.0 } else { 0.0 };
        let control = tr(912, 40.2, -88.0, 0.0, 0.0, control_alt, control_rate);
        let gap_world = |lat, lon| {
            let sample = full(lat, lon);
            if tick == 11 && (402_000_000..403_000_000).contains(&lat) {
                FloorSample {
                    obstacle_covered: false,
                    ..sample
                }
            } else {
                sample
            }
        };
        let out = cycle(&mut r, tick * S, &[hazard, control], &gap_world);
        let hazard_open = msaw_open(&r.st).iter().find(|alert| alert.addr == 911);
        if let Some(alert) = hazard_open {
            if let Some(warning_ns) = alert.warning_ns {
                detected_warning_s.get_or_insert(warning_ns / S);
            }
        }
        control_alerted |= msaw_open(&r.st).iter().any(|alert| alert.addr == 912);
        if tick == 11 {
            assert_eq!((out.stats.alt_missing, out.stats.no_coverage), (1, 1));
            assert_eq!(
                hazard_open.map(|alert| alert.warning_ns),
                Some(Some(WARNING_S * S))
            );
        }
        if tick == 12 {
            hazard_warning_survived_gap =
                hazard_open.and_then(|alert| alert.warning_ns) == Some(WARNING_S * S);
        }
    }

    // Case denominators are one truth-positive hazard and one truth-negative control. Warning
    // lead is the declared floor crossing time minus the observed warning time.
    let desired_warning_deadline_s = VIOLATION_ENTRY_S - cfg().warning_s as i64;
    let misses =
        usize::from(detected_warning_s.is_none_or(|time_s| time_s > desired_warning_deadline_s));
    let desired_denominator = 1;
    let nuisance_alerts = usize::from(control_alerted);
    let no_alert_denominator = 1;
    assert_eq!((misses, desired_denominator), (0, 1));
    assert_eq!((nuisance_alerts, no_alert_denominator), (0, 1));
    let observed_warning_s = detected_warning_s.expect("descent warning was not emitted");
    let lead_s = VIOLATION_ENTRY_S - observed_warning_s;
    assert_eq!(observed_warning_s, WARNING_S);
    assert_eq!(lead_s, VIOLATION_ENTRY_S - WARNING_S);
    assert!(hazard_warning_survived_gap);
}

// REQ: OA-MSAW-004, OA-MSAW-011, OA-MSAW-065
#[test]
fn resilience_simultaneous_altitude_and_coverage_loss_preserve_active_warnings() {
    let mut r = rig(&cfg());
    let rows = [
        tr(1, 40.0, -88.0, 0.0, 0.0, 1550.0, -600.0),
        tr(2, 40.2, -88.0, 0.0, 0.0, 1550.0, -600.0),
        tr(3, 40.5, -88.0, 0.0, 0.0, 1550.0, -600.0),
    ];
    // All three predictions cross the 1,400 ft floor in 15 s.
    let full = flat(900, FLOOR_NONE);
    let first = cycle(&mut r, S, &rows, &full);
    assert_eq!(first.stats.violations, 3);
    assert!(msaw_open(&r.st)
        .iter()
        .all(|alert| { alert.warning_ns == Some(S) && (alert.ttv_min_s - 15.0).abs() < 0.01 }));

    let mut interrupted = rows;
    interrupted[0].alt_ft = f32::NAN;
    let partial = |lat, lon| FloorSample {
        obstacle_covered: !(402_000_000..403_000_000).contains(&lat),
        ..full(lat, lon)
    };
    // Keep both input failures active beyond the five-second alert hysteresis.
    for tick in 2..=8 {
        let out = cycle(&mut r, tick * S, &interrupted, &partial);
        assert_eq!(
            (
                out.stats.protection_lost_open,
                out.stats.no_coverage,
                out.stats.violations
            ),
            (1, 1, 1)
        );
        assert!(matches!(
            out.report,
            NetReport::Degraded {
                reason: Reason::InputMissing,
                count: 1,
                ..
            }
        ));
    }
    let alerts = msaw_open(&r.st);
    assert_eq!(
        alerts.len(),
        3,
        "each open warning must survive the input outage"
    );
    assert_eq!(alerts[0].end_reason, END_LOST_ALTITUDE_MISSING);
    assert_ne!(alerts[1].flags & AF_PARTIAL_COVERAGE, 0);
    assert_eq!(
        alerts[2].end_ns,
        8 * S,
        "the covered flight keeps being evaluated"
    );

    let recovered = cycle(&mut r, 9 * S, &rows, &full);
    assert_eq!(recovered.report, NetReport::Running);
    assert_eq!(recovered.stats.violations, 3);
    assert_eq!(recovered.stats.opened, 0);

    // A later clear, fully covered path goes through the ordinary hysteresis.
    let mut clear = rows;
    clear[1].alt_ft = 1800.0;
    clear[1].vrate_fpm = 600.0;
    for tick in 10..=14 {
        cycle(&mut r, tick * S, &clear, &full);
        assert_eq!(msaw_open_len(&r.st), 3);
    }
    let settled = cycle(&mut r, 15 * S, &clear, &full);
    assert_eq!(settled.stats.closed, 1);
    assert_eq!(r.alerts.items[0].addr, 2);
    msaw_finish(&mut r.st, &mut r.alerts);
    assert_eq!(r.alerts.items.len(), 3);
    assert!(r
        .alerts
        .items
        .iter()
        .all(|alert| { alert.start_ns == S && alert.end_reason == END_CLEAR }));
}

// REQ: OA-MSAW-064
#[test]
fn only_a_capture_box_shortens_the_look_ahead_a_strip_and_a_departure_corridor_keep_the_general_one(
) {
    // Terrain 1,500 ft from 400 m north of the threshold, 27 s ahead of a level track 1,500 m out.
    let ridge = terrain_world(|m, _| if m < -400.0 { 1500 } else { 300 });
    let level = |d: f64| over_runway(d, 0.0, 1000.0, 0.0);
    // In the capture box: the terminal 15 s does not reach it.
    let c = landing_cfg();
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[level(1500.0)], &ridge);
    assert_eq!(o.stats.violations, 0, "the box looks 15 s ahead");
    // The same track in the strip alone (no box): the general 60 s reaches it.
    let mut c = landing_cfg();
    let second = c.corridors[1];
    put_corridor(&mut c, 0, second);
    set_corridor_count(&mut c, 1);
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[level(1500.0)], &ridge);
    assert_eq!(o.stats.violations, 1, "the strip looks 60 s ahead");
    // A box that a departure corridor overlaps keeps the general one too.
    let mut c = landing_cfg();
    let mut dep = departure_corridor();
    dep.thr_lat_e7 = c.corridors[0].thr_lat_e7;
    dep.out_bearing_deg = 180.0;
    put_corridor(&mut c, 2, dep);
    set_corridor_count(&mut c, 3);
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[level(1500.0)], &ridge);
    assert_eq!(o.stats.violations, 1, "a departure corridor over the box");
    // Inside a box with a warning of 20 s and a look-ahead of 15 s every violation found is within
    // 15 s: a warning, never a caution.
    let mut r = rig(&landing_cfg());
    let o = cycle(
        &mut r,
        S,
        &[over_runway(1500.0, 0.0, 700.0, -900.0)],
        &terrain_world(|_, _| 650),
    );
    assert_eq!(o.stats.violations, 1);
    assert_eq!(msaw_open(&r.st)[0].peak, Grade::Warning);
    let ttv = msaw_open(&r.st)[0].ttv_min_s;
    assert!(ttv <= 15.0, "{ttv}");
}

// REQ: OA-MSAW-005
#[test]
fn over_budget_the_tracks_are_ranked_by_height_above_their_own_ground() {
    let mut c = cfg();
    c.track_budget = 1;
    // Two tracks at 5,000 ft: one over 4,900 ft ground, one over 0 ft ground.
    let mut high_ground = tr(20, 40.0, -88.0, 0.0, 50.0, 5000.0, 0.0);
    high_ground.ground_ft = 4900.0;
    let mut low_ground = tr(21, 41.0, -88.0, 0.0, 50.0, 5000.0, 0.0);
    low_ground.ground_ft = 0.0;
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[low_ground, high_ground], &flat(0, 1000));
    assert_eq!(o.stats.evaluated, 1);
    assert_eq!(
        msaw_planned(&r.st)[0].addr,
        20,
        "100 ft above the ground first"
    );
    // A track with no ground given is ranked first (nothing is known of its height).
    let mut unknown = low_ground;
    unknown.addr = 22;
    unknown.ground_ft = f32::NAN;
    let mut r = rig(&c);
    cycle(&mut r, S, &[high_ground, unknown], &flat(0, 1000));
    assert_eq!(msaw_planned(&r.st)[0].addr, 22);
}

// REQ: OA-MSAW-070
#[test]
fn only_a_fresh_descending_altitude_with_a_real_setting_and_a_whole_circle_on_the_pavement_lands() {
    let c = landing_cfg();
    let world = terrain_world(|m, _| if m < -2700.0 { 1500 } else { 300 });
    let at = |vr: f32, change: f32, flags: u16| {
        let mut t = over_runway(-300.0, 0.0, 640.0, vr);
        t.alt_change_10s_ft = change;
        t.flags |= flags;
        let mut r = rig(&c);
        let o = cycle(&mut r, S, &[t], &world);
        (o.stats.violations, o.stats.landings)
    };
    // A go-around that starts at -500 ft/min qualifies while it is descending (the roll-out is not
    // judged) and is judged the moment its rate is above zero.
    assert_eq!(at(-500.0, -30.0, 0), (0, 1));
    assert_eq!(at(500.0, 30.0, 0), (1, 0));
    // A slow climb never qualifies, nor a track that has risen over the last 10 s whatever its
    // rate says, nor one whose history is not known.
    assert_eq!(at(250.0, 10.0, 0), (1, 0));
    assert_eq!(at(-500.0, 10.0, 0), (1, 0));
    assert_eq!(at(-500.0, f32::NAN, 0), (1, 0));
    // Cold correction is deliberately one-sided for warning: a lowered altitude is not exact enough
    // to establish touchdown and suppress the remaining forecast.
    assert_eq!(at(-500.0, -30.0, F_COLD_CORRECTED), (1, 0));
    assert_eq!(at(-500.0, -30.0, F_QNH_MISSING), (1, 0));
    // A circle wider than the pavement and its margin does not land: r95 of 100 m on a runway whose
    // pavement is 30 m either side and 60 m allowed.
    let mut wide = over_runway(-300.0, 0.0, 640.0, -500.0);
    wide.r95_m = 100.0;
    let mut r = rig(&c);
    let o = cycle(&mut r, S, &[wide], &world);
    assert_eq!((o.stats.violations, o.stats.landings), (1, 0));
}

// REQ: OA-MSAW-070
#[test]
fn the_roll_out_points_are_counted_and_those_off_the_runway_apart() {
    let c = landing_cfg();
    let world = terrain_world(|m, _| if m < -2700.0 { 1500 } else { 300 });
    let mut r = rig(&c);
    let o = cycle(
        &mut r,
        S,
        &[over_runway(-2000.0, 0.0, 620.0, -300.0)],
        &world,
    );
    assert_eq!(o.stats.landings, 1);
    assert!(o.stats.rollout_points > 0);
    assert!(o.stats.rollout_off_runway > 0 && o.stats.rollout_off_runway <= o.stats.rollout_points);
}

// REQ: OA-MSAW-079
#[test]
fn the_box_rules_apply_to_an_aligned_track_and_a_reciprocal_or_crossing_one_gets_the_general_rules()
{
    // On the 3 degree path 2,500 m south of the threshold (1,082 ft over a 600 ft terrain): inside
    // the box the floor is the surface, and the track is clear; under the general floor (terrain
    // plus 500 ft is 1,100 ft) it is below at once. The corridor runs south from the threshold, so
    // the inbound course is north (0 degrees).
    let world = ridge_world(600, 600);
    let run = |ve: f32, vn: f32| {
        let mut r = rig(&corridor_cfg());
        let mut t = final_track(0, 2500.0, 0.0, -722.0);
        t.vel_east_mps = ve;
        t.vel_north_mps = vn;
        let o = cycle(&mut r, S, &[t], &world);
        (
            o.stats.violations,
            msaw_open(&r.st).first().map(|a| a.track_deg),
        )
    };
    assert_eq!(run(0.0, 70.0), (0, None), "aligned: the box rules");
    assert_eq!(
        run(23.9, 65.8),
        (0, None),
        "20 degrees off the inbound course is aligned"
    );
    assert_eq!(run(0.0, -70.0).0, 1, "reciprocal: the general rules");
    assert_eq!(run(70.0, 0.0).0, 1, "crossing: the general rules");
    assert_eq!(run(45.0, 53.6).0, 1, "40 degrees off: the general rules");
    // The alert says what the track was doing and which rules held its worst point.
    let mut r = rig(&corridor_cfg());
    let mut t = final_track(0, 2500.0, 0.0, -722.0);
    t.vel_north_mps = -70.0;
    cycle(&mut r, S, &[t], &world);
    let a = msaw_open(&r.st)[0];
    assert_eq!((a.track_deg, a.worst_kinds), (180, 0));
    // A track too slow to have a ground track is aligned with no box.
    assert_eq!(run(0.0, 1.0).0, 1);
}

// REQ: OA-MSAW-079
#[test]
fn overlapping_boxes_each_hold_the_track_aligned_with_it_and_parallel_ones_both() {
    let mut c = cfg();
    let wide = |bearing: f64, faf: i32| Corridor {
        near_half_width_m: 2000.0,
        far_half_width_m: 2000.0,
        out_bearing_deg: bearing,
        faf_alt_ft: faf,
        ..north_corridor()
    };
    // A runs south from the threshold, B (a crossing runway) east of it, C is A's parallel with a
    // higher path angle.
    put_corridor(&mut c, 0, wide(180.0, 2250));
    put_corridor(&mut c, 1, wide(90.0, 2250));
    put_corridor(
        &mut c,
        2,
        Corridor {
            path_angle_deg: 4.0,
            ..wide(180.0, 2250)
        },
    );
    let point = |deg: i16| SamplePoint {
        lat_e7: (south_m(1000.0) * 1e7).round() as i32,
        lon_e7: -880_000_000
            + (1000.0 / (111_194.926_644_558_74 * 40.0f64.to_radians().cos()) * 1e7) as i32,
        radius_m: 100.0,
        track_deg: deg,
    };
    let surface = |n: usize, deg: i16| {
        let mut k = c.clone();
        set_corridor_count(&mut k, n);
        corridor_hit_linear(&k, &point(deg)).map(|h| h.surface_ft.unwrap())
    };
    let (a, b, ac) = (
        surface(1, 0),
        surface(2, 270).unwrap(),
        surface(3, 0).unwrap(),
    );
    // The track aligned with A takes A's surface although B holds the point too, and the one aligned
    // with B takes B's.
    assert_eq!(surface(2, 0), a);
    assert_eq!(surface(2, 270), Some(b));
    // Between them, aligned with neither: the general rules.
    assert_eq!(surface(2, 45), None);
    assert_eq!(surface(2, -1), None);
    // Parallel boxes aligned with the track: the higher surface of the two.
    assert!(ac > a.unwrap());
    let index = corridor_index_new(&{
        let mut k = c.clone();
        set_corridor_count(&mut k, 3);
        k
    })
    .unwrap();
    let mut k = c.clone();
    set_corridor_count(&mut k, 3);
    assert_eq!(
        corridor_hit_at(&k, &index, &point(0)),
        corridor_hit_linear(&k, &point(0))
    );
}

// REQ: OA-MSAW-079
#[test]
fn a_runway_strip_holds_a_track_aligned_with_either_direction_of_the_runway() {
    let mut c = cfg();
    let mut k = departure_corridor();
    k.kind = CK_RUNWAY;
    k.length_m = 2500.0;
    put_corridor(&mut c, 0, k);
    set_corridor_count(&mut c, 1);
    let at = |deg: i16| {
        let p = SamplePoint {
            lat_e7: (((40.0_f64 + 1000.0 / 111_194.926_644_558_74) * 1e7).round()) as i32,
            lon_e7: -880_000_000,
            radius_m: 100.0,
            track_deg: deg,
        };
        corridor_hit_linear(&c, &p).is_some()
    };
    assert!(at(0) && at(180) && at(20) && at(160) && at(340));
    assert!(!at(90) && !at(270) && !at(45) && !at(-1));
    assert_eq!(track_deg_of(0.0, 70.0), 0);
    assert_eq!(track_deg_of(70.0, 0.0), 90);
    assert_eq!(track_deg_of(-70.0, 0.0), 270);
    assert_eq!(track_deg_of(0.0, -70.0), 180);
    assert_eq!(track_deg_of(-1.0, 1.0), -1);
    assert!((bearing_gap_deg(350.0, 10.0) - 20.0).abs() < 1e-9);
}

#[derive(Clone, Copy)]
enum SurveillancePerturbation {
    Late,
    Missing,
    Duplicate,
    Reordered,
}

fn next_seed(value: &mut u32) -> u32 {
    *value ^= *value << 13;
    *value ^= *value >> 17;
    *value ^= *value << 5;
    *value
}

// REQ: OA-MSAW-004, OA-MSAW-010, OA-MSAW-011
#[test]
fn seeded_surveillance_perturbations_preserve_terrain_warning_and_safe_control() {
    // Sixteen fixed seeds each select one perturbation at one of three ticks around the declared
    // warning transition. Late altitude is at most three seconds old and carries its age. The
    // independent truth is a flat 1,400 ft floor and a 1,700 - 10t ft descent: violation begins
    // strictly after t=30, and a 20 s warning is due at t=10. The level control stays at 2,600 ft.
    const SEEDS: u32 = 16;
    const WARNING_S: i64 = 10;
    const MAX_WARNING_DELAY_S: i64 = 1;
    let full = flat(900, FLOOR_NONE);
    let mut desired_cases = 0;
    let mut misses = 0;
    let mut safe_cases = 0;
    let mut false_alerts = 0;
    let mut warning_times = Vec::new();

    for seed in 1..=SEEDS {
        let mut rng = seed;
        let perturbation = match seed % 4 {
            0 => SurveillancePerturbation::Late,
            1 => SurveillancePerturbation::Missing,
            2 => SurveillancePerturbation::Duplicate,
            _ => SurveillancePerturbation::Reordered,
        };
        let perturb_tick = 9 + (next_seed(&mut rng) % 3) as i64;
        let delay = 1 + (next_seed(&mut rng) % 3) as i64;
        let mut r = rig(&cfg());
        let mut warning_ns = None;
        let mut control_alerted = false;

        for tick in 0..=40_i64 {
            if matches!(perturbation, SurveillancePerturbation::Missing) && tick == perturb_tick {
                continue;
            }
            let source_tick =
                if matches!(perturbation, SurveillancePerturbation::Late) && tick == perturb_tick {
                    tick - delay
                } else {
                    tick
                };
            let mut hazard = tr(
                3101,
                40.0,
                -88.0,
                0.0,
                0.0,
                1700.0 - 10.0 * source_tick as f32,
                -600.0,
            );
            if matches!(perturbation, SurveillancePerturbation::Late) && tick == perturb_tick {
                hazard.alt_age_s = delay as f32;
            }
            let control = tr(3102, 40.2, -88.0, 0.0, 0.0, 2600.0, 0.0);
            let mut rows = vec![hazard, control];
            if matches!(perturbation, SurveillancePerturbation::Duplicate) && tick == perturb_tick {
                rows.push(control);
            }
            if matches!(perturbation, SurveillancePerturbation::Reordered) && tick == perturb_tick {
                rows.reverse();
            }
            cycle(&mut r, tick * S, &rows, &full);
            if let Some(alert) = msaw_open(&r.st).iter().find(|alert| alert.addr == 3101) {
                if let Some(at) = alert.warning_ns {
                    warning_ns.get_or_insert(at);
                }
            }
            control_alerted |= msaw_open(&r.st).iter().any(|alert| alert.addr == 3102);
        }

        desired_cases += 1;
        let warning_s = warning_ns.map(|at| at / S);
        misses += usize::from(warning_s.is_none_or(|time| time > WARNING_S + MAX_WARNING_DELAY_S));
        if let Some(time) = warning_s {
            assert!(
                (WARNING_S..=WARNING_S + MAX_WARNING_DELAY_S).contains(&time),
                "seed {seed}: warning at {time}s"
            );
            warning_times.push(time);
        }
        safe_cases += 1;
        false_alerts += usize::from(control_alerted);
        assert!(
            !control_alerted,
            "safe paired control alerted for seed {seed}"
        );
    }

    assert_eq!((misses, desired_cases), (0, SEEDS as usize));
    assert_eq!((false_alerts, safe_cases), (0, SEEDS as usize));
    assert_eq!(warning_times.len(), SEEDS as usize);
}

// Mutation: replace msaw_checkpoint with None or its vector-copy path with None/incorrect bounds.
#[test]
fn msaw_checkpoint_preserves_a_full_plan_and_supports_continuation() {
    let mut c = cfg();
    c.max_tracks = 1;
    c.track_budget = 1;
    let mut source = rig(&c);
    let mut row = tr(1, 40.0, -88.0, 0.0, 0.0, 10_000.0, 0.0);
    row.ground_ft = 0.0;
    cycle(&mut source, 0, &[row], &flat(FLOOR_NONE, FLOOR_NONE));

    let expected_plan = msaw_planned(&source.st).to_vec();
    assert_eq!(expected_plan.len(), c.max_tracks);
    let expected_points = msaw_points(&source.st).to_vec();
    let expected_totals = msaw_totals(&source.st);
    let checkpoint = msaw_checkpoint(&source.st).expect("planned state checkpoints");
    assert_eq!(msaw_planned(&checkpoint), expected_plan);
    assert_eq!(msaw_points(&checkpoint), expected_points);
    assert_eq!(msaw_totals(&checkpoint), expected_totals);

    let mut resumed = rig(&c);
    resumed.st = checkpoint;
    let mut changed = tr(2, 40.1, -88.1, 1.0, 0.0, 9_000.0, 0.0);
    changed.ground_ft = 0.0;
    cycle(&mut source, S, &[changed], &flat(FLOOR_NONE, FLOOR_NONE));
    assert_eq!(msaw_planned(&resumed.st), expected_plan);
    assert_eq!(msaw_points(&resumed.st), expected_points);

    cycle(&mut resumed, S, &[row], &flat(FLOOR_NONE, FLOOR_NONE));
    assert_eq!(msaw_planned(&resumed.st), expected_plan);
}

// Mutation: return None/default from CorridorIndex::checkpoint.
#[test]
fn corridor_index_checkpoint_preserves_entries_and_queries() {
    let mut c = cfg();
    put_corridor(&mut c, 0, north_corridor());
    let source = corridor_index_new(&c).unwrap();
    assert!(!source.is_empty());
    let corridor = &c.corridors[0];
    let expected = source.near(corridor.thr_lat_e7, corridor.thr_lon_e7, corridor.length_m);
    assert!(!expected.is_empty());

    let checkpoint = source
        .checkpoint()
        .expect("nonempty corridor index checkpoints");
    assert_eq!(checkpoint.len(), source.len());
    assert_eq!(
        checkpoint.near(corridor.thr_lat_e7, corridor.thr_lon_e7, corridor.length_m,),
        expected
    );
}

// REQ: OA-MSAW-018
#[test]
fn the_prediction_is_the_rate_less_two_standard_deviations_when_the_rate_is_known() {
    // 5 fps is 300 fpm; two of them are 600 fpm.
    assert_eq!(conservative_vrate_fpm(-500.0, 5.0, true, None), -1100.0);
    assert_eq!(conservative_vrate_fpm(-500.0, 1.0, true, None), -620.0);
    assert_eq!(conservative_vrate_fpm(-500.0, 0.0, true, None), -500.0);
    // A climb is lowered by the same margin and stays a climb when it is steep enough.
    assert_eq!(conservative_vrate_fpm(1500.0, 1.0, true, None), 1380.0);
    assert_eq!(conservative_vrate_fpm(100.0, 1.0, true, None), -20.0);
    // The margin is not applied to a known rate as the 1,000 fpm floor.
    assert_eq!(conservative_vrate_fpm(-200.0, 0.5, true, None), -260.0);
    // A rate said to be known that is not a number is not used: the floor of an unknown one.
    assert_eq!(conservative_vrate_fpm(f64::NAN, 0.5, true, None), -1000.0);
}

// REQ: OA-MSAW-018
#[test]
fn an_unknown_rate_is_predicted_at_least_a_1000_fpm_descent() {
    // Above the floor after the margin: the floor.
    assert_eq!(conservative_vrate_fpm(0.0, 6.0, false, None), -1000.0);
    assert_eq!(conservative_vrate_fpm(500.0, 6.0, false, None), -1000.0);
    assert_eq!(conservative_vrate_fpm(f64::NAN, 6.0, false, None), -1000.0);
    assert_eq!(
        conservative_vrate_fpm(f64::NAN, f64::NAN, false, None),
        -1000.0
    );
    // Below it after the margin: the margin (never less of a descent than the floor).
    assert_eq!(conservative_vrate_fpm(-1000.0, 6.0, false, None), -1720.0);
    assert_eq!(conservative_vrate_fpm(-300.0, 6.0, false, None), -1020.0);
    // One foot per minute either side of the floor.
    assert_eq!(conservative_vrate_fpm(-279.0, 6.0, false, None), -1000.0);
    assert_eq!(conservative_vrate_fpm(-281.0, 6.0, false, None), -1001.0);
    // An unusable standard deviation adds no margin.
    assert_eq!(
        conservative_vrate_fpm(-1500.0, f64::NAN, false, None),
        -1500.0
    );
}

// REQ: OA-MSAW-018
#[test]
fn the_aircrafts_own_descent_counts_one_and_two_tenths_rounded_up() {
    assert_eq!(conservative_vrate_fpm(0.0, 0.0, true, Some(-1000)), -1200.0);
    assert_eq!(conservative_vrate_fpm(0.0, 0.0, true, Some(-5000)), -6000.0);
    assert_eq!(conservative_vrate_fpm(0.0, 0.0, true, Some(-834)), -1001.0);
    assert_eq!(conservative_vrate_fpm(0.0, 0.0, true, Some(-833)), -1000.0);
    assert_eq!(conservative_vrate_fpm(0.0, 0.0, true, Some(-1)), -2.0);
}

// REQ: OA-MSAW-018
#[test]
fn the_worst_of_the_tracker_and_the_own_rate_is_taken_in_both_directions() {
    // Own the worse: -1200 against -620.
    assert_eq!(
        conservative_vrate_fpm(-500.0, 1.0, true, Some(-1000)),
        -1200.0
    );
    // Tracker the worse: -1700 less nothing against -1200.
    assert_eq!(
        conservative_vrate_fpm(-1700.0, 0.0, true, Some(-1000)),
        -1700.0
    );
    // Equal: the same.
    assert_eq!(
        conservative_vrate_fpm(-1200.0, 0.0, true, Some(-1000)),
        -1200.0
    );
    // Unknown rate: own worse than the floor, floor worse than own.
    assert_eq!(
        conservative_vrate_fpm(f64::NAN, 6.0, false, Some(-2000)),
        -2400.0
    );
    assert_eq!(
        conservative_vrate_fpm(f64::NAN, 6.0, false, Some(-500)),
        -1000.0
    );
}

// REQ: OA-MSAW-018
#[test]
fn a_reported_climb_or_level_rate_never_lowers_the_descent_prediction() {
    for own in [0, 1, 600, 1500, 60_000] {
        assert_eq!(
            conservative_vrate_fpm(-500.0, 1.0, true, Some(own)),
            -620.0,
            "{own}"
        );
        assert_eq!(
            conservative_vrate_fpm(-500.0, 1.0, false, Some(own)),
            -1000.0,
            "{own}"
        );
        assert_eq!(
            conservative_vrate_fpm(f64::NAN, 0.0, false, Some(own)),
            -1000.0,
            "{own}"
        );
    }
    assert_eq!(conservative_vrate_fpm(-500.0, 1.0, true, None), -620.0);
}

// REQ: OA-MSAW-018
#[test]
fn the_prediction_stays_within_the_bound_of_the_service() {
    assert_eq!(
        conservative_vrate_fpm(-59_000.0, 30.0, true, None),
        -60_000.0
    );
    assert_eq!(
        conservative_vrate_fpm(0.0, 0.0, true, Some(-59_000)),
        -60_000.0
    );
    assert_eq!(conservative_vrate_fpm(70_000.0, 0.0, true, None), 60_000.0);
}

const SEC: i64 = 1_000_000_000;

// REQ: OA-MSAW-018
#[test]
fn a_reported_rate_of_the_newest_report_is_the_own_rate_and_the_newest_report_must_be_fresh() {
    let mut o = OwnRate::new(100 * SEC, 5000, Some(-1800));
    // At the report and ten seconds after it, inclusive; not after that, and not before it.
    assert_eq!(o.rate_fpm_at(100 * SEC), Some(-1800));
    assert_eq!(o.rate_fpm_at(110 * SEC), Some(-1800));
    assert_eq!(o.rate_fpm_at(110 * SEC + 1), None);
    assert_eq!(o.rate_fpm_at(100 * SEC - 1), None);
    // A newer report without a rate replaces the reported rate.
    o.note(101 * SEC, 4970, None);
    assert_eq!(o.rate_fpm_at(101 * SEC), None);
    // A report no newer than the newest is left out.
    let before = o;
    o.note(101 * SEC, 1, Some(7));
    o.note(100 * SEC, 1, Some(7));
    assert_eq!(o, before);
}

// REQ: OA-MSAW-018
#[test]
fn without_a_reported_rate_the_own_rate_is_the_change_of_altitude_over_at_least_four_seconds() {
    let mut o = OwnRate::new(100 * SEC, 5000, None);
    for k in 1..=3 {
        o.note((100 + k) * SEC, 5000 - 30 * k as i32, None);
        assert_eq!(o.rate_fpm_at((100 + k) * SEC), None, "{k} s");
    }
    // Exactly four seconds: 120 ft over 4 s is 1,800 fpm.
    o.note(104 * SEC, 4880, None);
    assert_eq!(o.rate_fpm_at(104 * SEC), Some(-1800));
    // The first altitude is still the reference up to ten seconds after it.
    o.note(105 * SEC, 4850, None);
    assert_eq!(o.rate_fpm_at(105 * SEC), Some(-1800));
    // 3.999 s is too short.
    let mut p = OwnRate::new(100 * SEC, 5000, None);
    p.note(104 * SEC - 1, 4880, None);
    assert_eq!(p.rate_fpm_at(104 * SEC - 1), None);
    // A climb gives a positive rate; one foot over 4 s is 15 fpm.
    let mut c = OwnRate::new(0, 1000, None);
    c.note(4 * SEC, 1001, None);
    assert_eq!(c.rate_fpm_at(4 * SEC), Some(15));
    // Rounded away from zero at the half: 2 ft over 8 s is 15 fpm exactly; 1 ft over 8 s is 7.5.
    let mut h = OwnRate::new(0, 1000, None);
    h.note(8 * SEC, 999, None);
    assert_eq!(h.rate_fpm_at(8 * SEC), Some(-8));
}

// REQ: OA-MSAW-018
#[test]
fn the_reference_altitude_is_held_to_ten_seconds_then_the_report_before_the_newest_takes_over() {
    let mut o = OwnRate::new(0, 9000, None);
    o.note(10 * SEC, 8000, None);
    // Ten seconds exactly: 1,000 ft over 10 s is 6,000 fpm.
    assert_eq!(o.rate_fpm_at(10 * SEC), Some(-6000));
    // The first report is now 11 s before the newest; the one at 10 s is 1 s before it: no rate.
    o.note(11 * SEC, 7900, None);
    assert_eq!(o.rate_fpm_at(11 * SEC), None);
    // The report at 11 s is held: at 15 s it is 4 s before the newest, 400 ft over 4 s.
    o.note(15 * SEC, 7500, None);
    assert_eq!(o.rate_fpm_at(15 * SEC), Some(-6000));
    // Ten seconds and one millisecond is too old.
    let mut p = OwnRate::new(0, 9000, None);
    p.note(10 * SEC + 1_000_000, 8000, None);
    assert_eq!(p.rate_fpm_at(10 * SEC + 1_000_000), None);
}

// REQ: OA-MSAW-018
#[test]
fn a_report_after_a_gap_over_ten_seconds_starts_the_reference_again() {
    let mut o = OwnRate::new(0, 9000, None);
    o.note(30 * SEC, 8000, None);
    assert_eq!(o.rate_fpm_at(30 * SEC), None);
    o.note(34 * SEC, 7900, None);
    assert_eq!(o.rate_fpm_at(34 * SEC), Some(-1500));
    // A gap of over 16 s (the held time wraps) does not read as a short span.
    let mut w = OwnRate::new(0, 5000, None);
    w.note(17 * SEC, 4000, None);
    w.note(21 * SEC, 3900, None);
    assert_eq!(w.rate_fpm_at(21 * SEC), Some(-1500));
}

// REQ: OA-MSAW-018
#[test]
fn twenty_reports_a_second_keep_the_reference_in_the_ten_seconds() {
    let mut o = OwnRate::new(0, 10_000, None);
    for k in 1..=200 {
        o.note(k * SEC / 20, 10_000 - k as i32, None);
    }
    // 200 ft over 10 s from the first report is 1,200 fpm.
    assert_eq!(o.rate_fpm_at(10 * SEC), Some(-1200));
    // Past ten seconds the reference moves up with the reports and the rate stays near 1,200 fpm
    // once it is four seconds old.
    for k in 201..=400 {
        o.note(k * SEC / 20, 10_000 - k as i32, None);
    }
    let rate = o
        .rate_fpm_at(20 * SEC)
        .expect("a reference between 4 s and 10 s old");
    assert!((-1_260..=-1_200).contains(&rate), "{rate}");
}

// REQ: OA-MSAW-018
#[test]
fn the_evidence_is_sixteen_bytes_and_holds_the_altitude_and_rate_bounds() {
    assert_eq!(std::mem::size_of::<OwnRate>(), 16);
    let o = OwnRate::new(5 * SEC, 100_000, Some(-30_000));
    assert_eq!((o.newest_ns(), o.newest_alt_ft()), (5 * SEC, 100_000));
    assert_eq!(o.rate_fpm_at(5 * SEC), Some(-30_000));
    assert_eq!(OwnRate::new(0, -2_000, None).newest_alt_ft(), -2_000);
    // A jump of altitude too big for the held change starts the reference again.
    let mut j = OwnRate::new(0, -2_000, None);
    j.note(SEC, 100_000, None);
    j.note(5 * SEC, 99_900, None);
    assert_eq!(j.rate_fpm_at(5 * SEC), Some(-1500));
}

// REQ: OA-MSAW-018
#[test]
fn a_rate_the_shell_flags_unknown_is_published_unknown_and_counted_with_the_rate_it_gives() {
    let mut r = rig(&cfg());
    // 3000 ft over a 2500 ft floor: level it is clear; at 1,800 fpm it crosses within the look-ahead.
    let mut a = tr(1, 40.0, -88.0, 0.0, 0.0, 3000.0, -1800.0);
    a.flags |= F_RATE_UNKNOWN;
    let o = cycle(&mut r, S, &[a], &flat(2000, 100));
    assert_eq!(o.stats.rate_unknown, 1);
    assert_eq!(o.stats.violations, 1);
    let open = msaw_open(&r.st);
    assert_ne!(open[0].flags & AF_RATE_UNKNOWN, 0);
    assert!(open[0].vrate_fpm.is_nan());
    // The same rate not flagged is counted known and published.
    let mut r = rig(&cfg());
    let b = tr(1, 40.0, -88.0, 0.0, 0.0, 3000.0, -1800.0);
    let o = cycle(&mut r, S, &[b], &flat(2000, 100));
    assert_eq!(o.stats.rate_unknown, 0);
    assert_eq!(o.stats.violations, 1);
    assert_eq!(msaw_open(&r.st)[0].flags & AF_RATE_UNKNOWN, 0);
    assert_eq!(msaw_open(&r.st)[0].vrate_fpm, -1800.0);
    // A NaN rate with the flag set is counted once.
    let mut r = rig(&cfg());
    let mut c = tr(1, 40.0, -88.0, 0.0, 0.0, 3000.0, f32::NAN);
    c.flags |= F_RATE_UNKNOWN;
    let o = cycle(&mut r, S, &[c], &flat(2000, 100));
    assert_eq!(o.stats.rate_unknown, 1);
}

// REQ: OA-MSAW-018
#[test]
fn the_reported_rate_and_the_rate_of_the_altitudes_are_read_apart() {
    let mut o = OwnRate::new(100 * SEC, 5000, Some(-1800));
    // A report that carried a rate gives it alone, for ten seconds inclusive, and no altitude rate
    // before a reference four seconds old.
    assert_eq!(o.reported_fpm_within(100 * SEC, 10 * SEC), Some(-1800));
    assert_eq!(o.reported_fpm_within(110 * SEC, 10 * SEC), Some(-1800));
    assert_eq!(o.reported_fpm_within(110 * SEC + 1, 10 * SEC), None);
    assert_eq!(o.reported_fpm_within(100 * SEC - 1, 10 * SEC), None);
    assert_eq!(o.altitude_rate_fpm(), None);
    // Four seconds later with a rate again: 120 ft in 4 s is 1,800 fpm of the altitudes, whatever
    // the report says; 3.999 s is too short.
    let mut p = o;
    p.note(104 * SEC - 1, 4880, Some(-900));
    assert_eq!(p.altitude_rate_fpm(), None);
    o.note(104 * SEC, 4880, Some(-900));
    assert_eq!(o.reported_fpm_within(104 * SEC, 10 * SEC), Some(-900));
    assert_eq!(o.altitude_rate_fpm(), Some(-1800));
    // A climb is positive, and the altitude rate does not depend on the time asked.
    let mut c = OwnRate::new(0, 1000, Some(0));
    c.note(4 * SEC, 1001, None);
    assert_eq!(c.altitude_rate_fpm(), Some(15));
    assert_eq!(c.reported_fpm_within(4 * SEC, 10 * SEC), None);
    assert_eq!(c.rate_fpm_at(4 * SEC), Some(15));
    // The reported rate wins in `rate_fpm_at`.
    assert_eq!(o.rate_fpm_at(104 * SEC), Some(-900));
    assert_eq!(o.rate_fpm_at(104 * SEC + 11 * SEC), None);
}

// REQ: OA-MSAW-018
#[test]
fn the_age_the_own_rate_is_given_at_is_the_callers_and_the_terrain_warning_takes_ten_seconds() {
    let mut o = OwnRate::new(100 * SEC, 5000, None);
    o.note(106 * SEC, 4850, Some(-1500));
    // The reported rate, inclusive at the age asked, not before the report.
    assert_eq!(o.rate_fpm_within(106 * SEC, 25 * SEC), Some(-1500));
    assert_eq!(o.rate_fpm_within(131 * SEC, 25 * SEC), Some(-1500));
    assert_eq!(o.rate_fpm_within(131 * SEC + 1, 25 * SEC), None);
    assert_eq!(o.rate_fpm_within(106 * SEC - 1, 25 * SEC), None);
    assert_eq!(o.reported_fpm_within(116 * SEC, 10 * SEC), Some(-1500));
    assert_eq!(o.reported_fpm_within(116 * SEC + 1, 10 * SEC), None);
    // Without a rate the altitudes give it, at the caller's age too: 150 ft over 6 s is 1,500.
    o.note(107 * SEC, 4825, None);
    assert_eq!(o.rate_fpm_within(132 * SEC, 25 * SEC), Some(-1500));
    assert_eq!(o.rate_fpm_within(132 * SEC + 1, 25 * SEC), None);
    // The terrain warning's age is ten seconds.
    assert_eq!(o.rate_fpm_at(117 * SEC), Some(-1500));
    assert_eq!(o.rate_fpm_at(117 * SEC + 1), None);
}

// REQ: OA-MSAW-018
#[test]
fn a_reported_rate_is_held_inside_the_field_and_never_becomes_none() {
    // The most negative i16 is the field's none; a rate at or below it is held one above it.
    for (given, held) in [
        (-32_768, -32_767),
        (-32_767, -32_767),
        (-40_000, -32_767),
        (i32::MIN, -32_767),
        (-32_766, -32_766),
        (32_767, 32_767),
        (40_000, 32_767),
        (i32::MAX, 32_767),
        (0, 0),
    ] {
        let o = OwnRate::new(100 * SEC, 5000, Some(given));
        assert_eq!(
            o.reported_fpm_within(100 * SEC, 10 * SEC),
            Some(held),
            "{given}"
        );
    }
}

// REQ: OA-MSAW-018
#[test]
fn the_altitude_and_the_reference_time_are_packed_apart_and_read_back_exactly() {
    // A reference time with bits set in every part of its field, and altitudes at both bounds.
    let t0 = 100 * SEC + 4_321_000_000;
    for alt in [-2_000, -1, 0, 5_000, 99_900] {
        let mut o = OwnRate::new(t0, alt, None);
        assert_eq!(o.newest_alt_ft(), alt);
        o.note(t0 + 6 * SEC, alt + 100, None);
        assert_eq!(o.newest_alt_ft(), alt + 100, "{alt}");
        // 100 ft over exactly 6 s is 1,000 ft/min only if the reference time was read back whole.
        assert_eq!(o.altitude_rate_fpm(), Some(1_000), "{alt}");
    }
}

// REQ: OA-MSAW-018
#[test]
fn a_level_own_rate_does_not_lower_a_climbing_known_track() {
    // A known climb of 2,000 ft/min with no spread: an own rate of exactly zero leaves it.
    assert_eq!(conservative_vrate_fpm(2_000.0, 0.0, true, Some(0)), 2_000.0);
    assert_eq!(conservative_vrate_fpm(2_000.0, 0.0, true, Some(1)), 2_000.0);
    assert_eq!(conservative_vrate_fpm(2_000.0, 0.0, true, Some(-1)), -2.0);
}

// REQ: OA-MSAW-093
#[test]
fn a_longitude_difference_is_the_shorter_way_round_and_exactly_half_a_turn_is_as_it_is() {
    // Inside half a turn: the plain difference.
    assert_eq!(lon_diff_e7(10, 4), 6.0);
    assert_eq!(lon_diff_e7(4, 10), -6.0);
    // Across the line: -179.99 is 0.02 degree east of 179.99.
    assert_eq!(lon_diff_e7(-1_799_900_000, 1_799_900_000), 200_000.0);
    assert_eq!(lon_diff_e7(1_799_900_000, -1_799_900_000), -200_000.0);
    // Exactly half a turn either way is the plain difference, one 1e-7 degree more is the other way.
    assert_eq!(lon_diff_e7(900_000_000, -900_000_000), 1.8e9);
    assert_eq!(lon_diff_e7(-900_000_000, 900_000_000), -1.8e9);
    assert_eq!(lon_diff_e7(900_000_001, -900_000_000), -1_799_999_999.0);
    assert_eq!(lon_diff_e7(-900_000_001, 900_000_000), 1_799_999_999.0);
}

type CorridorEdit = fn(&mut Corridor);

fn with_corridor(edit: CorridorEdit) -> MsawConfig {
    let mut c = corridor_cfg();
    edit(&mut c.corridors[0]);
    c
}

// Derivation: each value is refused on its own at the first edge it can fail, with the name of the
// value as the whole text: a limit one past its edge, a value that is not a number, or a value on
// the wrong side of a bound it is tied to (the age of an altitude, the look-ahead).
// REQ: OA-MSAW-001
#[test]
fn each_value_past_its_bound_is_refused_with_its_own_text() {
    let cases: [(&str, Edit); 29] = [
        ("max_open", |c| c.max_open = 0),
        ("max_open", |c| c.max_open = MAX_OPEN_LIMIT + 1),
        ("warning_s", |c| c.warning_s = f64::NAN),
        ("max_speed_mps", |c| c.max_speed_mps = f64::NAN),
        ("max_speed_mps", |c| {
            c.max_speed_mps = MAX_SPEED_LIMIT_MPS + 1.0
        }),
        ("wide_degrade_share", |c| c.wide_degrade_share = f64::NAN),
        ("wide_degrade_share", |c| c.wide_degrade_share = -0.1),
        ("wide_degrade_share", |c| c.wide_degrade_share = 1.1),
        ("max_altitude_age_s", |c| c.max_altitude_age_s = f64::NAN),
        ("max_altitude_age_s", |c| c.max_altitude_age_s = 0.0),
        ("stale_hold_s", |c| c.stale_hold_s = f64::NAN),
        ("stale_hold_s", |c| c.stale_hold_s = 11.0),
        ("stale_hold_s", |c| c.stale_hold_s = MAX_LOOK_AHEAD_S + 1.0),
        ("altitude_loss_degrade_share", |c| {
            c.altitude_loss_degrade_share = f64::NAN
        }),
        ("altitude_loss_degrade_share", |c| {
            c.altitude_loss_degrade_share = -0.1
        }),
        ("altitude_loss_degrade_share", |c| {
            c.altitude_loss_degrade_share = 1.1
        }),
        ("terminal_lookahead_s", |c| {
            c.terminal_lookahead_s = f64::NAN
        }),
        ("terminal_lookahead_s", |c| c.terminal_lookahead_s = 0.0),
        ("terminal_lookahead_s", |c| c.terminal_lookahead_s = 60.5),
        ("capture_heading_deg", |c| c.capture_heading_deg = f64::NAN),
        ("capture_heading_deg", |c| c.capture_heading_deg = 0.0),
        ("capture_heading_deg", |c| c.capture_heading_deg = 90.5),
        ("velocity_uncertainty_mps", |c| {
            c.velocity_uncertainty_mps = f64::NAN
        }),
        ("velocity_uncertainty_mps", |c| {
            c.velocity_uncertainty_mps = MAX_SPEED_LIMIT_MPS + 1.0
        }),
        ("approach_allowance_ft", |c| {
            c.approach_allowance_ft = MAX_CLEARANCE_FT + 1
        }),
        ("departure_min_clearance_ft", |c| {
            c.departure_min_clearance_ft = -1
        }),
        ("warning_s", |c| c.warning_s = -1.0),
        ("warning_s", |c| c.warning_s = 60.5),
        ("max_tracks times samples", |c| {
            c.max_tracks = MAX_TRACKS_LIMIT;
            c.samples = MAX_SAMPLES;
        }),
    ];
    for (key, edit) in cases {
        let mut c = cfg();
        edit(&mut c);
        assert_eq!(msaw_check(&c), Err(key), "{key}");
    }
    // Edges that are accepted: a share of 0 and of 1, a warning at the look-ahead.
    let mut c = cfg();
    (
        c.wide_degrade_share,
        c.altitude_loss_degrade_share,
        c.warning_s,
    ) = (1.0, 0.0, 60.0);
    assert_eq!(msaw_check(&c), Ok(()));
}

// Derivation: a corridor is refused for its kind, its length or widths (not a number or past
// 100 km), its bearing (not a number, or 360 degrees or more), or its threshold longitude past 180
// degrees (geometry); for its path angle (not a number, 0 or under, over 10 degrees) or threshold
// crossing height (geometry of the path); for its pavement half-width or far elevation (runway);
// and for its threshold elevation (elevation).
// REQ: OA-MSAW-001
#[test]
fn a_corridor_out_of_range_is_refused_under_the_name_of_the_part_that_is() {
    let cases: [(&str, CorridorEdit); 22] = [
        ("corridor geometry", |k| k.kind = CK_DEPARTURE + 1),
        ("corridor geometry", |k| {
            k.length_m = MAX_CORRIDOR_LENGTH_M + 1.0
        }),
        ("corridor geometry", |k| k.near_half_width_m = f64::NAN),
        ("corridor geometry", |k| k.far_half_width_m = f64::NAN),
        ("corridor geometry", |k| k.far_half_width_m = 0.0),
        ("corridor geometry", |k| k.out_bearing_deg = f64::NAN),
        ("corridor geometry", |k| k.out_bearing_deg = 360.0),
        ("corridor geometry", |k| k.thr_lon_e7 = 1_800_000_001),
        ("corridor path", |k| k.path_angle_deg = f64::NAN),
        ("corridor path", |k| k.path_angle_deg = 0.0),
        ("corridor path", |k| k.path_angle_deg = 10.5),
        ("corridor path", |k| k.tch_ft = -1),
        ("corridor path", |k| k.tch_ft = MAX_CLEARANCE_FT + 1),
        ("corridor runway", |k| k.pave_half_m = f64::NAN),
        ("corridor runway", |k| k.pave_half_m = -1.0),
        ("corridor runway", |k| {
            k.pave_half_m = MAX_CORRIDOR_LENGTH_M + 1.0
        }),
        ("corridor runway", |k| k.far_elev_ft = MAX_CLEARANCE_FT + 1),
        ("corridor runway", |k| k.far_elev_ft = -MAX_CLEARANCE_FT - 1),
        ("corridor elevation", |k| {
            k.thr_elev_ft = MAX_CLEARANCE_FT + 1
        }),
        ("corridor elevation", |k| {
            k.thr_elev_ft = -MAX_CLEARANCE_FT - 1
        }),
        ("corridor elevation", |k| {
            k.faf_alt_ft = -MAX_CLEARANCE_FT - 1
        }),
        ("corridor geometry", |k| k.thr_lat_e7 = -850_000_001),
    ];
    for (name, edit) in cases {
        assert_eq!(msaw_check(&with_corridor(edit)), Err(name), "{name}");
    }
    // The edges are accepted.
    let edges: [CorridorEdit; 4] = [
        |k| k.length_m = MAX_CORRIDOR_LENGTH_M,
        |k| k.path_angle_deg = 10.0,
        |k| k.pave_half_m = 0.0,
        |k| k.thr_elev_ft = -MAX_CLEARANCE_FT,
    ];
    for edit in edges {
        assert_eq!(msaw_check(&with_corridor(edit)), Ok(()));
    }
}

// Derivation: a row is bad when any one of its longitude (not a number, or past 180 degrees), its
// east or north velocity (not a number) or its altitude or rate (infinite, where NaN is "unknown")
// is unusable; it is counted bad, not planned and no alert is raised on it.
// REQ: OA-MSAW-002
#[test]
fn a_row_with_one_unusable_value_is_counted_bad_and_not_evaluated() {
    let good = tr(1, 40.0, -88.0, 0.0, 0.0, 9000.0, 0.0);
    let bad: [MsawTrack; 6] = [
        MsawTrack {
            lon_deg: f64::NAN,
            ..good
        },
        MsawTrack {
            lon_deg: 180.5,
            ..good
        },
        MsawTrack {
            vel_east_mps: f32::NAN,
            ..good
        },
        MsawTrack {
            vel_north_mps: f32::NAN,
            ..good
        },
        MsawTrack {
            alt_ft: f32::INFINITY,
            ..good
        },
        MsawTrack {
            vrate_fpm: f32::INFINITY,
            ..good
        },
    ];
    for (n, row) in bad.iter().enumerate() {
        let mut r = rig(&cfg());
        let o = cycle(&mut r, S, &[*row], &flat(0, 0));
        assert_eq!(
            (o.stats.rows, o.stats.rows_bad, o.stats.evaluated),
            (1, 1, 0),
            "{n}"
        );
        assert!(msaw_planned(&r.st).is_empty(), "{n}");
    }
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[good], &flat(0, 0));
    assert_eq!((o.stats.rows_bad, o.stats.evaluated), (0, 1));
}

// Derivation: the net's report goes to a table that already holds an unavailable report at a later
// time; the earlier running report cannot replace it, the table refuses it and the cycle counts the
// refusal once.
// REQ: OA-MSAW-014
#[test]
fn a_report_the_net_table_refuses_is_counted() {
    let mut r = rig(&cfg());
    let later = NetReport::Unavailable {
        reason: Reason::InputMissing,
    };
    oa_safety::net::state_report(&mut r.net, NetId::Msaw, later, 100 * S, 100 * S).unwrap();
    let o = cycle(&mut r, S, &[], &flat(0, 0));
    assert_eq!(o.stats.net_refused, 1);
    assert_eq!(msaw_totals(&r.st).net_refused, 1);
}

// Derivation: an alert that ends in a cycle (clear for more than the 5 s hysteresis) goes to a log
// that holds none; it is counted closed and dropped in the cycle, and the log's overflow is 1.
// REQ: OA-MSAW-013
#[test]
fn an_alert_that_ends_into_a_full_log_is_counted_dropped_in_its_cycle() {
    let mut r = rig(&cfg());
    r.alerts = alert_log_new(0).unwrap();
    let low = tr(1, 40.0, -88.0, 0.0, 0.0, 1000.0, 0.0);
    let high = tr(1, 40.0, -88.0, 0.0, 0.0, 9000.0, 0.0);
    cycle(&mut r, S, &[low], &flat(2000, 100));
    assert_eq!(msaw_open_len(&r.st), 1);
    let o = cycle(&mut r, 7 * S, &[high], &flat(2000, 100));
    assert_eq!((o.stats.closed, o.stats.alerts_dropped), (1, 1));
    assert_eq!(r.alerts.overflow, 1);
    assert_eq!(msaw_open_len(&r.st), 0);
}

// A track that says neither airborne nor on the ground is judged as an airborne one, counted, and its
// alert says the ground state was not known.
// REQ: OA-MSAW-002
#[test]
fn a_track_of_unknown_ground_state_is_judged_counted_and_flagged_in_its_alert() {
    let mut row = tr(1, 40.0, -88.0, 0.0, 0.0, 1000.0, 0.0);
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[row], &flat(2000, 100));
    assert_eq!((o.stats.ground_unknown, o.stats.opened), (0, 1));
    assert_eq!(msaw_open(&r.st)[0].flags & AF_GROUND_UNKNOWN, 0);
    row.ground = GROUND_UNKNOWN;
    let mut r = rig(&cfg());
    let o = cycle(&mut r, S, &[row], &flat(2000, 100));
    assert_eq!(
        (
            o.stats.ground_unknown,
            o.stats.ground_excluded,
            o.stats.opened
        ),
        (1, 0, 1)
    );
    assert_ne!(msaw_open(&r.st)[0].flags & AF_GROUND_UNKNOWN, 0);
}

// With one place in the open table and none in the log, the second track's alert is kept nowhere: it
// is counted both as refused by the table and as dropped by the log.
// REQ: OA-MSAW-012, OA-MSAW-013
#[test]
fn an_alert_with_no_room_in_the_open_table_or_the_log_is_counted_dropped() {
    let mut c = cfg();
    c.max_open = 1;
    let mut r = rig(&c);
    r.alerts = alert_log_new(0).unwrap();
    let rows = [
        tr(1, 40.0, -88.0, 0.0, 0.0, 1000.0, 0.0),
        tr(2, 40.5, -88.0, 0.0, 0.0, 1000.0, 0.0),
    ];
    let o = cycle(&mut r, S, &rows, &flat(2000, 100));
    assert_eq!(
        (o.stats.opened, o.stats.open_full, o.stats.alerts_dropped),
        (1, 1, 1)
    );
    assert_eq!(r.alerts.overflow, 1);
}

// Clearing a log empties it and keeps its room and its count of what it dropped.
// REQ: OA-MSAW-013
#[test]
fn a_cleared_log_is_empty_and_keeps_its_room_and_its_count() {
    let mut r = rig(&cfg());
    r.alerts = alert_log_new(1).unwrap();
    r.skips = skip_log_new(1).unwrap();
    let low = [
        tr(1, 40.0, -88.0, 0.0, 0.0, 1000.0, 0.0),
        tr(2, 40.5, -88.0, 0.0, 0.0, 1000.0, 0.0),
        tr(3, 41.0, -88.0, 0.0, 0.0, f32::NAN, 0.0),
        tr(4, 41.5, -88.0, 0.0, 0.0, f32::NAN, 0.0),
    ];
    cycle(&mut r, S, &low, &flat(2000, 100));
    msaw_finish(&mut r.st, &mut r.alerts);
    assert_eq!((r.alerts.items.len(), r.alerts.overflow), (1, 1));
    assert_eq!(r.skips.items.len(), 1);
    let skipped = r.skips.overflow;
    assert!(skipped >= 1);
    let room = (r.alerts.items.capacity(), r.skips.items.capacity());
    alert_log_clear(&mut r.alerts);
    skip_log_clear(&mut r.skips);
    assert!(r.alerts.items.is_empty() && r.skips.items.is_empty());
    assert_eq!((r.alerts.overflow, r.skips.overflow), (1, skipped));
    assert_eq!((r.alerts.items.capacity(), r.skips.items.capacity()), room);
}

// The memory report reads the buffers the net keeps: the plan and points of the last cycle, the open
// alerts and the corridor index.
// REQ: OA-MSAW-001
#[test]
fn the_buffers_of_the_memory_report_are_those_of_the_net() {
    let c = corridor_cfg();
    let mut r = rig(&c);
    let rows = [
        tr(1, 10.0, 60.0, 0.0, 0.0, 1000.0, 0.0),
        tr(2, 10.5, 60.0, 0.0, 0.0, 9000.0, 0.0),
    ];
    cycle(&mut r, S, &rows, &flat(2000, 100));
    let b = msaw_buffers(&r.st);
    assert!(!b.corridors.is_empty());
    assert_eq!(b.points.as_slice(), msaw_points(&r.st));
    assert_eq!(b.points.capacity(), c.max_tracks * c.samples);
    assert_eq!(b.plan.capacity(), c.max_tracks);
    assert_eq!(b.scratch.capacity(), c.max_tracks);
    assert_eq!(b.open.as_slice(), msaw_open(&r.st));
    assert_eq!((b.open.len(), b.open.capacity()), (1, c.max_open));
}
