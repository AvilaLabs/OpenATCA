//! The Mode C intruder alert pair at every edge: who is controlled, the base altitude, the
//! limits, the look-ahead, the unknowns, every refusal counted, and a seeded sweep against the
//! conflict-alert solver and against a stepping reference.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_terminal_aids::mci::*;

fn target(x: f64, y: f64, alt: i32) -> Target {
    Target {
        key: 1,
        position: Point { x_m: x, y_m: y },
        altitude_ft: Some(alt),
        vx_mps: 0.0,
        vy_mps: 0.0,
        rate_fpm: Some(0.0),
        has_plan: false,
        code_vfr: false,
    }
}

fn controlled(x: f64, y: f64, alt: i32) -> Target {
    Target {
        has_plan: true,
        ..target(x, y, alt)
    }
}

/// Made-up limits for the tests, not FAA values.
fn params() -> Params {
    Params {
        look_ahead_s: 60.0,
        base_ft: 1_000,
        h_m: 5_000.0,
        v_ft: 1_000.0,
    }
}

fn state_of(j: Judgement) -> Option<State> {
    match j {
        Judgement::Alert(a) => Some(a.state),
        _ => None,
    }
}

// REQ: OA-DSP-134
#[test]
fn a_pair_inside_both_limits_is_inside_and_the_limits_are_the_solvers() {
    let p = params();
    let c = controlled(0.0, 0.0, 5_000);
    let inside = |x: f64, alt: i32| state_of(judge_pair(&c, &target(x, 0.0, alt), &p));
    assert_eq!(inside(1_000.0, 5_000), Some(State::Inside));
    // The solver's limits are strict: a pair exactly at either is not yet inside.
    assert_eq!(inside(4_999.9, 5_000), Some(State::Inside));
    assert_eq!(inside(5_000.0, 5_000), None);
    assert_eq!(inside(0.0, 5_999), Some(State::Inside));
    assert_eq!(inside(0.0, 6_000), None);
    assert_eq!(inside(0.0, 4_001), Some(State::Inside));
    assert_eq!(inside(0.0, 4_000), None);
}

// REQ: OA-DSP-134
#[test]
fn a_loss_within_the_look_ahead_is_entering_at_its_time_and_beyond_it_is_clear() {
    let p = params();
    let c = controlled(0.0, 0.0, 5_000);
    let mut t = target(10_500.0, 0.0, 5_000);
    t.vx_mps = -100.0;
    // 5,500 m to close at 100 m/s.
    match state_of(judge_pair(&c, &t, &p)) {
        Some(State::Entering { in_s }) => assert!((in_s - 55.0).abs() < 1e-6, "{in_s}"),
        other => panic!("{other:?}"),
    }
    t.position.x_m = 11_000.0;
    assert_eq!(judge_pair(&c, &t, &p), Judgement::Clear);
    let mut now_only = params();
    now_only.look_ahead_s = 0.0;
    t.position.x_m = 4_999.0;
    assert_eq!(state_of(judge_pair(&c, &t, &now_only)), Some(State::Inside));
    t.position.x_m = 5_001.0;
    assert_eq!(judge_pair(&c, &t, &now_only), Judgement::Clear);
}

// REQ: OA-DSP-134
#[test]
fn the_controlled_motion_counts_and_a_pair_flying_together_stays_clear() {
    let p = params();
    let mut c = controlled(0.0, 0.0, 5_000);
    c.vx_mps = 200.0;
    let mut t = target(20_000.0, 0.0, 5_000);
    t.vx_mps = 200.0;
    assert_eq!(judge_pair(&c, &t, &p), Judgement::Clear);
    t.vx_mps = 100.0;
    // The controlled aircraft closes at 100 m/s on a target 20 km ahead: 15 km to go, 150 s.
    assert_eq!(judge_pair(&c, &t, &p), Judgement::Clear);
    t.position.x_m = 10_000.0;
    assert!(matches!(
        state_of(judge_pair(&c, &t, &p)),
        Some(State::Entering { .. })
    ));
}

// REQ: OA-DSP-134
#[test]
fn climb_rates_are_relative_and_an_unknown_one_judges_horizontally_only() {
    let p = params();
    let c = controlled(0.0, 0.0, 5_000);
    let mut t = target(1_000.0, 0.0, 9_000);
    assert_eq!(judge_pair(&c, &t, &p), Judgement::Clear);
    // Descending 4,000 ft in 60 s reaches the 1,000 ft limit after 45 s.
    t.rate_fpm = Some(-4_000.0);
    match state_of(judge_pair(&c, &t, &p)) {
        Some(State::Entering { in_s }) => assert!((in_s - 45.0).abs() < 1e-9, "{in_s}"),
        other => panic!("{other:?}"),
    }
    t.rate_fpm = None;
    let Judgement::Alert(a) = judge_pair(&c, &t, &p) else {
        panic!("no alert");
    };
    assert_eq!(a.state, State::Inside);
    assert!(a.v_miss_ft.is_nan());
    let mut unknown_controlled = c;
    unknown_controlled.altitude_ft = None;
    t.rate_fpm = Some(0.0);
    assert!(state_of(judge_pair(&unknown_controlled, &t, &p)).is_some());
}

// REQ: OA-DSP-134
#[test]
fn who_is_controlled_and_the_base_altitude_apply_as_stated() {
    let p = params();
    let c = controlled(0.0, 0.0, 500);
    let flying = controlled(0.0, 0.0, 5_000);
    // The controlled target is not held to the base altitude.
    assert!(state_of(judge_pair(&c, &target(0.0, 0.0, 1_001), &p)).is_some());
    assert_eq!(
        judge_pair(&c, &target(0.0, 0.0, 1_000), &p),
        Judgement::NotJudged(Reason::BelowBase)
    );
    assert_eq!(
        judge_pair(&target(0.0, 0.0, 5_000), &target(0.0, 0.0, 5_000), &p),
        Judgement::NotJudged(Reason::NotControlled)
    );
    assert_eq!(
        judge_pair(&c, &controlled(0.0, 0.0, 5_000), &p),
        Judgement::NotJudged(Reason::UnderControl)
    );
    // A VFR code on a planned track is untracked, and as a controlled one is not controlled.
    let mut vfr = controlled(0.0, 0.0, 5_000);
    vfr.code_vfr = true;
    assert!(!vfr.controlled());
    assert!(state_of(judge_pair(&flying, &vfr, &p)).is_some());
    let mut none = target(0.0, 0.0, 5_000);
    none.altitude_ft = None;
    assert_eq!(
        judge_pair(&c, &none, &p),
        Judgement::NotJudged(Reason::NoAltitude)
    );
}

// REQ: OA-DSP-134
#[test]
fn every_bad_value_is_refused_by_name_and_counted() {
    let p = params();
    let c = controlled(0.0, 0.0, 5_000);
    let t = target(1_000.0, 0.0, 5_000);
    let refused = |c: &Target, t: &Target, p: &Params, want: Reason| {
        assert_eq!(judge_pair(c, t, p), Judgement::NotJudged(want), "{want:?}");
    };
    let with = |f: &dyn Fn(&mut Target)| {
        let mut x = t;
        f(&mut x);
        x
    };
    refused(
        &c,
        &with(&|x| x.position.x_m = f64::NAN),
        &p,
        Reason::PositionNotFinite,
    );
    refused(
        &c,
        &with(&|x| x.position.y_m = 400_000.1),
        &p,
        Reason::PositionOutOfRange,
    );
    refused(
        &c,
        &with(&|x| x.altitude_ft = Some(60_001)),
        &p,
        Reason::AltitudeOutOfRange,
    );
    refused(
        &c,
        &with(&|x| x.vx_mps = f64::INFINITY),
        &p,
        Reason::SpeedNotFinite,
    );
    refused(
        &c,
        &with(&|x| x.vy_mps = -500.1),
        &p,
        Reason::SpeedOutOfRange,
    );
    refused(
        &c,
        &with(&|x| x.rate_fpm = Some(f64::NAN)),
        &p,
        Reason::RateNotFinite,
    );
    refused(
        &c,
        &with(&|x| x.rate_fpm = Some(20_000.1)),
        &p,
        Reason::RateOutOfRange,
    );
    let mut bad = c;
    bad.vx_mps = 501.0;
    refused(&bad, &t, &p, Reason::SpeedOutOfRange);
    let with_p = |f: &dyn Fn(&mut Params)| {
        let mut x = p;
        f(&mut x);
        x
    };
    refused(
        &c,
        &t,
        &with_p(&|x| x.look_ahead_s = f64::NAN),
        Reason::LookAheadNotFinite,
    );
    refused(
        &c,
        &t,
        &with_p(&|x| x.look_ahead_s = 600.1),
        Reason::LookAheadOutOfRange,
    );
    refused(
        &c,
        &t,
        &with_p(&|x| x.base_ft = 60_001),
        Reason::BaseOutOfRange,
    );
    refused(
        &c,
        &t,
        &with_p(&|x| x.h_m = f64::NAN),
        Reason::LimitNotFinite,
    );
    refused(
        &c,
        &t,
        &with_p(&|x| x.v_ft = f64::INFINITY),
        Reason::LimitNotFinite,
    );
    refused(&c, &t, &with_p(&|x| x.h_m = 0.0), Reason::LimitOutOfRange);
    refused(
        &c,
        &t,
        &with_p(&|x| x.v_ft = 20_000.1),
        Reason::LimitOutOfRange,
    );
    let mut counts = Counts::default();
    for r in REASONS {
        counts.add(&Judgement::NotJudged(r));
    }
    counts.add(&Judgement::Clear);
    assert_eq!(counts.total(), REASONS.len() as u64 + 1);
    assert!(REASONS.iter().all(|r| counts.count(*r) == 1));
    assert!(REASONS
        .iter()
        .enumerate()
        .all(|(i, r)| reason_index(*r) == i));
}

/// A small seeded generator so the sweep is the same on every machine.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, lo: f64, hi: f64) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        lo + (hi - lo) * ((self.0 >> 11) as f64 / (1u64 << 53) as f64)
    }
}

// REQ: OA-DSP-134
#[test]
fn a_seeded_sweep_agrees_with_the_conflict_alert_solver_and_a_stepping_reference() {
    let p = params();
    let mut rng = Lcg(7);
    let (mut alerts, mut clear) = (0, 0);
    for _ in 0..4_000 {
        let c = controlled(0.0, 0.0, 5_000);
        let mut t = target(
            rng.next(-20_000.0, 20_000.0),
            rng.next(-20_000.0, 20_000.0),
            0,
        );
        t.altitude_ft = Some(rng.next(3_500.0, 6_500.0) as i32);
        t.vx_mps = rng.next(-250.0, 250.0);
        t.vy_mps = rng.next(-250.0, 250.0);
        t.rate_fpm = Some(rng.next(-3_000.0, 3_000.0));
        let j = judge_pair(&c, &t, &p);
        // The solver itself.
        let vert = oa_ca::solve::Vertical {
            dz_ft: f64::from(t.altitude_ft.unwrap()) - 5_000.0,
            dvz_fps: t.rate_fpm.unwrap() / 60.0,
            v_eff_ft: p.v_ft,
        };
        let solver = oa_ca::solve::predict(
            t.position.x_m,
            t.position.y_m,
            t.vx_mps,
            t.vy_mps,
            p.h_m,
            Some(&vert),
            p.look_ahead_s,
        );
        assert_eq!(solver.is_some(), matches!(j, Judgement::Alert(_)), "{t:?}");
        // A stepping reference: a loss is found when a 0.05 s step is inside both limits. A
        // grazing pair can fall between steps, so only a step's hit must be an alert.
        let hit = (0..=1_200).any(|k| {
            let s = f64::from(k) * 0.05;
            let (x, y) = (t.position.x_m + t.vx_mps * s, t.position.y_m + t.vy_mps * s);
            let z = f64::from(t.altitude_ft.unwrap()) + t.rate_fpm.unwrap() / 60.0 * s - 5_000.0;
            x.hypot(y) <= p.h_m - 1e-6 && z.abs() <= p.v_ft - 1e-6
        });
        if hit {
            assert!(matches!(j, Judgement::Alert(_)), "{t:?}");
        }
        if matches!(j, Judgement::Alert(_)) {
            alerts += 1;
        } else {
            clear += 1;
        }
    }
    assert!(alerts > 200 && clear > 200, "{alerts} {clear}");
}
