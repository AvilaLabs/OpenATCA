//! The open alerts of the terrain warning of an aircraft that is given another key (OA-MSAW-207).
//! Every value here is made up for the test (no FAA or facility value).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_msaw::*;
use oa_safety::inhibit::{inhibits_new, InhibitTable};
use oa_safety::net::{state_table_new, StateTable};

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

fn open_of(r: &Rig) -> Vec<Alert> {
    msaw_open(&r.st).to_vec()
}

/// A track over flat 5,000 ft terrain with 500 ft of clearance, so the floor is 5,500 ft.
fn low(addr: u32, alt: f32, vrate: f32, flags: u16) -> MsawTrack {
    MsawTrack {
        flags,
        ..tr(addr, 41.5, -88.0, 0.0, 0.0, alt, vrate)
    }
}

fn run(r: &mut Rig, t: i64, rows: &[MsawTrack]) {
    cycle(r, t * S, rows, &flat(5000, FLOOR_NONE));
}

// REQ: OA-MSAW-207
#[test]
fn an_alert_goes_on_under_the_new_key_with_its_start_and_figures() {
    let mut r = rig(&cfg());
    let rows = [low(5, 5400.0, 0.0, 0), low(8, 5400.0, 0.0, 0)];
    run(&mut r, 1, &rows);
    run(&mut r, 2, &rows);
    let before = open_of(&r);
    assert_eq!(before.len(), 2);
    assert_eq!((before[0].addr, before[1].addr), (5, 8));
    let done = msaw_rename_key(&mut r.st, 5, 12);
    assert_eq!(
        done,
        MsawRenamed {
            alerts: 1,
            merged: 0
        }
    );
    let after = open_of(&r);
    // Address order again: 8 is below 12.
    assert_eq!((after[0].addr, after[1].addr), (8, 12));
    assert_eq!(format!("{:?}", after[0]), format!("{:?}", before[1]));
    let mut expect = before[0];
    expect.addr = 12;
    assert_eq!(format!("{:?}", after[1]), format!("{expect:?}"));
    assert_eq!(after[1].start_ns, before[0].start_ns);
    // The next cycle goes on with the renamed alert.
    run(
        &mut r,
        3,
        &[low(8, 5400.0, 0.0, 0), low(12, 5400.0, 0.0, 0)],
    );
    let next = open_of(&r);
    assert_eq!(next.len(), 2);
    assert_eq!(
        (next[1].addr, next[1].start_ns, next[1].end_ns),
        (12, before[0].start_ns, 3 * S)
    );
    assert_eq!(msaw_totals(&r.st).opened, 2);
}

// REQ: OA-MSAW-207
#[test]
fn a_key_with_no_alert_or_a_rename_to_itself_or_zero_changes_nothing() {
    let mut r = rig(&cfg());
    run(&mut r, 1, &[low(5, 5400.0, 0.0, 0)]);
    let before = format!("{:?}", open_of(&r));
    for (old, new) in [(99, 100), (5, 5), (0, 9), (5, 0)] {
        assert_eq!(
            msaw_rename_key(&mut r.st, old, new),
            MsawRenamed::default(),
            "{old}->{new}"
        );
        assert_eq!(format!("{:?}", open_of(&r)), before);
    }
}

/// Two alerts, the first of the key `first` from 1 s to 2 s at the altitude `alt_first` and the
/// second of `second` from 3 s to 5 s at `alt_second`, both over the same point.
fn two_alerts(first: u32, alt_first: (f32, f32), second: u32, alt_second: (f32, f32)) -> Rig {
    let mut r = rig(&cfg());
    let shared = F_COAST;
    for t in 1..=2 {
        run(
            &mut r,
            t,
            &[low(first, alt_first.0, alt_first.1, shared | F_UNCERTAIN)],
        );
    }
    for t in 3..=5 {
        run(
            &mut r,
            t,
            &[low(second, alt_second.0, alt_second.1, shared)],
        );
    }
    r
}

// REQ: OA-MSAW-207
#[test]
fn two_alerts_of_one_track_become_one_with_the_earlier_start_and_the_worse_figures() {
    // A track that is still above the floor and sinking gives a caution; one below it gives a
    // warning at once.
    let caution = (6200.0, -1000.0);
    let warning = (5400.0, 0.0);
    // (renamed key first or second, first alert's figures, second alert's figures)
    let cases = [
        (5, caution, 8, warning),
        (8, caution, 5, warning),
        (5, warning, 8, caution),
        (8, warning, 5, caution),
    ];
    for (first, a_first, second, a_second) in cases {
        let mut r = two_alerts(first, a_first, second, a_second);
        let open = open_of(&r);
        assert_eq!(open.len(), 2, "{first} then {second}");
        let of = |k: u32| *open.iter().find(|a| a.addr == k).unwrap();
        let (x, y) = (of(first), of(second));
        assert_eq!(
            (x.start_ns, x.end_ns, y.start_ns, y.end_ns),
            (S, 2 * S, 3 * S, 5 * S)
        );
        assert_ne!(x.peak, y.peak);
        assert_ne!(x.flags & y.flags, 0);
        assert_ne!(x.flags, y.flags);
        let done = msaw_rename_key(&mut r.st, 8, 5);
        let merged = u32::from(first == 5 || first == 8);
        assert_eq!(
            done,
            MsawRenamed { alerts: 1, merged },
            "{first} then {second}"
        );
        let one = open_of(&r);
        assert_eq!(one.len(), 1);
        let kept = one[0];
        assert_eq!(kept.addr, 5);
        assert_eq!((kept.start_ns, kept.end_ns), (S, 5 * S));
        assert_eq!(kept.peak, x.peak.max(y.peak));
        assert_eq!(kept.flags, x.flags | y.flags);
        assert_eq!(
            kept.warning_ns,
            [x.warning_ns, y.warning_ns].into_iter().flatten().min()
        );
        // The first-cycle figures are the earlier alert's; the worst point is that of the alert
        // with the smaller margin, and the margin and time to violation are the smallest.
        let (earlier, later) = if x.start_ns < y.start_ns {
            (x, y)
        } else {
            (y, x)
        };
        let worse = if later.worst_margin_ft < earlier.worst_margin_ft {
            later
        } else {
            earlier
        };
        let mut expect = earlier;
        expect.addr = 5;
        expect.end_ns = 5 * S;
        expect.peak = x.peak.max(y.peak);
        expect.flags = x.flags | y.flags;
        expect.warning_ns = kept.warning_ns;
        expect.caution_ns = [x.caution_ns, y.caution_ns].into_iter().flatten().min();
        expect.cycles = x.cycles.max(y.cycles);
        expect.ttv_min_s = x.ttv_min_s.min(y.ttv_min_s);
        expect.worst_margin_ft = x.worst_margin_ft.min(y.worst_margin_ft);
        expect.worst_floor_ft = worse.worst_floor_ft;
        expect.worst_lat_e7 = worse.worst_lat_e7;
        expect.worst_lon_e7 = worse.worst_lon_e7;
        expect.worst_radius_m = worse.worst_radius_m;
        expect.worst_k = worse.worst_k;
        expect.worst_ns = worse.worst_ns;
        expect.worst_flags = worse.worst_flags;
        expect.worst_kinds = worse.worst_kinds;
        expect.worst_kind = worse.worst_kind;
        expect.r95_m = worse.r95_m;
        assert_eq!(format!("{kept:?}"), format!("{expect:?}"));
        assert_eq!(
            kept.worst_margin_ft,
            x.worst_margin_ft.min(y.worst_margin_ft)
        );
    }
}

// REQ: OA-MSAW-207
#[test]
fn the_earlier_warning_time_stands_when_both_alerts_had_one() {
    let warning = (5400.0, 0.0);
    let mut r = two_alerts(5, warning, 8, warning);
    let open = open_of(&r);
    let (w5, w8) = (open[0].warning_ns, open[1].warning_ns);
    assert_eq!((w5, w8), (Some(S), Some(3 * S)));
    msaw_rename_key(&mut r.st, 8, 5);
    assert_eq!(open_of(&r)[0].warning_ns, Some(S));
    // The same with the renamed alert the earlier one.
    let mut r = two_alerts(8, warning, 5, warning);
    msaw_rename_key(&mut r.st, 8, 5);
    assert_eq!(open_of(&r)[0].warning_ns, Some(S));
    // Neither had one: none.
    let caution = (6200.0, -1000.0);
    let mut r = two_alerts(5, caution, 8, caution);
    assert_eq!(open_of(&r)[0].warning_ns, None);
    msaw_rename_key(&mut r.st, 8, 5);
    assert_eq!(open_of(&r)[0].warning_ns, None);
}
