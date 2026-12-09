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
        r95_m: 0.0,
        poor: false,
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
        &with(&|x| x.position.y_m = MAX_COORD_M + 0.1),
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

// REQ: OA-DSP-134
#[test]
fn a_poor_track_widens_the_limits_as_conflict_alert_widens_them() {
    let p = params();
    let c = controlled(0.0, 0.0, 5_000);
    let mut t = target(5_400.0, 0.0, 5_000);
    assert_eq!(judge_pair(&c, &t, &p), Judgement::Clear);
    // Each radius adds to the horizontal limit: 5,000 + 200 + 250 is over 5,400.
    let mut wide = c;
    wide.r95_m = 200.0;
    t.r95_m = 250.0;
    assert!(state_of(judge_pair(&wide, &t, &p)).is_some());
    t.position.x_m = 5_450.0;
    assert_eq!(
        judge_pair(&wide, &t, &p),
        Judgement::Clear,
        "strict at 5,450"
    );
    // A radius that is unknown or huge is held to the most it may widen.
    for r in [f64::NAN, -1.0, 1.0e9] {
        t.r95_m = r;
        t.position.x_m = 5_000.0 + MAX_R95_M - 1.0;
        assert!(state_of(judge_pair(&c, &t, &p)).is_some(), "{r}");
        t.position.x_m = 5_000.0 + MAX_R95_M;
        assert_eq!(judge_pair(&c, &t, &p), Judgement::Clear, "{r}");
    }
    // A coasting or uncertain track adds conflict alert's vertical allowance, each.
    t.r95_m = 0.0;
    t.position.x_m = 0.0;
    t.altitude_ft = Some(6_050);
    assert_eq!(judge_pair(&c, &t, &p), Judgement::Clear);
    t.poor = true;
    assert!(state_of(judge_pair(&c, &t, &p)).is_some());
    let allowance = oa_ca::COAST_V_ALLOWANCE_FT;
    t.altitude_ft = Some(5_000 + 1_000 + allowance as i32);
    assert_eq!(
        judge_pair(&c, &t, &p),
        Judgement::Clear,
        "strict at the widened limit"
    );
    let mut both = c;
    both.poor = true;
    t.altitude_ft = Some(5_000 + 1_000 + 2 * allowance as i32 - 1);
    assert!(state_of(judge_pair(&both, &t, &p)).is_some());
}

// REQ: OA-DSP-134
#[test]
fn each_range_limit_admits_the_limit_and_refuses_a_hair_past_it() {
    let p = params();
    let c = controlled(0.0, 0.0, 5_000);
    let t = target(1_000.0, 0.0, 5_000);
    let refused = |c: &Target, t: &Target, p: &Params, why: Reason| {
        assert_eq!(judge_pair(c, t, p), Judgement::NotJudged(why), "{why:?}");
    };
    let admitted = |c: &Target, t: &Target, p: &Params| {
        assert!(
            !matches!(judge_pair(c, t, p), Judgement::NotJudged(_)),
            "{c:?} {t:?} {p:?}"
        );
    };
    let up = f64::EPSILON;
    let past = |v: f64| v + v.abs() * 4.0 * up;
    // Position, either axis and either target.
    for sign in [1.0, -1.0] {
        let mut x = t;
        x.position.x_m = sign * MAX_COORD_M;
        admitted(&c, &x, &p);
        x.position.x_m = sign * past(MAX_COORD_M);
        refused(&c, &x, &p, Reason::PositionOutOfRange);
        let mut y = t;
        y.position.y_m = sign * MAX_COORD_M;
        admitted(&c, &y, &p);
        y.position.y_m = sign * past(MAX_COORD_M);
        refused(&c, &y, &p, Reason::PositionOutOfRange);
        let mut cc = c;
        cc.position.x_m = sign * MAX_COORD_M;
        admitted(&cc, &t, &p);
        cc.position.x_m = sign * past(MAX_COORD_M);
        refused(&cc, &t, &p, Reason::PositionOutOfRange);
        // Speed on each axis and for each target.
        let mut v = t;
        v.vx_mps = sign * MAX_SPEED_MPS;
        v.vy_mps = sign * MAX_SPEED_MPS;
        admitted(&c, &v, &p);
        v.vx_mps = sign * past(MAX_SPEED_MPS);
        refused(&c, &v, &p, Reason::SpeedOutOfRange);
        v.vx_mps = 0.0;
        v.vy_mps = sign * past(MAX_SPEED_MPS);
        refused(&c, &v, &p, Reason::SpeedOutOfRange);
        let mut cv = c;
        cv.vy_mps = sign * past(MAX_SPEED_MPS);
        refused(&cv, &t, &p, Reason::SpeedOutOfRange);
        // Climb rate for each target.
        let mut r = t;
        r.rate_fpm = Some(sign * MAX_RATE_FPM);
        admitted(&c, &r, &p);
        r.rate_fpm = Some(sign * past(MAX_RATE_FPM));
        refused(&c, &r, &p, Reason::RateOutOfRange);
        let mut cr = c;
        cr.rate_fpm = Some(sign * past(MAX_RATE_FPM));
        refused(&cr, &t, &p, Reason::RateOutOfRange);
    }
    // Altitude: the controlled aircraft is held to the range only; the untracked one is also
    // above the base, which cannot be set below the lowest altitude.
    let mut ca = c;
    ca.altitude_ft = Some(MIN_ALT_FT);
    admitted(&ca, &t, &p);
    ca.altitude_ft = Some(MIN_ALT_FT - 1);
    refused(&ca, &t, &p, Reason::AltitudeOutOfRange);
    ca.altitude_ft = Some(MAX_ALT_FT);
    admitted(&ca, &t, &p);
    ca.altitude_ft = Some(MAX_ALT_FT + 1);
    refused(&ca, &t, &p, Reason::AltitudeOutOfRange);
    let low = Params {
        base_ft: MIN_ALT_FT,
        ..p
    };
    let mut a = t;
    a.altitude_ft = Some(MIN_ALT_FT + 1);
    admitted(&c, &a, &low);
    a.altitude_ft = Some(MIN_ALT_FT);
    refused(&c, &a, &low, Reason::BelowBase);
    a.altitude_ft = Some(MIN_ALT_FT - 1);
    refused(&c, &a, &low, Reason::AltitudeOutOfRange);
    a.altitude_ft = Some(MAX_ALT_FT);
    admitted(&c, &a, &p);
    a.altitude_ft = Some(MAX_ALT_FT + 1);
    refused(&c, &a, &p, Reason::AltitudeOutOfRange);
    // Look-ahead, base and the two limits.
    let with = |f: &dyn Fn(&mut Params)| {
        let mut x = p;
        f(&mut x);
        x
    };
    admitted(&c, &t, &with(&|x| x.look_ahead_s = 0.0));
    admitted(&c, &t, &with(&|x| x.look_ahead_s = MAX_LOOK_AHEAD_S));
    refused(
        &c,
        &t,
        &with(&|x| x.look_ahead_s = -1e-9),
        Reason::LookAheadOutOfRange,
    );
    refused(
        &c,
        &t,
        &with(&|x| x.look_ahead_s = past(MAX_LOOK_AHEAD_S)),
        Reason::LookAheadOutOfRange,
    );
    admitted(&c, &t, &with(&|x| x.base_ft = MIN_ALT_FT));
    let mut top = t;
    top.altitude_ft = Some(MAX_ALT_FT);
    admitted(&c, &top, &with(&|x| x.base_ft = MAX_ALT_FT - 1));
    refused(
        &c,
        &t,
        &with(&|x| x.base_ft = MIN_ALT_FT - 1),
        Reason::BaseOutOfRange,
    );
    refused(
        &c,
        &t,
        &with(&|x| x.base_ft = MAX_ALT_FT + 1),
        Reason::BaseOutOfRange,
    );
    admitted(&c, &t, &with(&|x| x.h_m = MAX_H_M));
    admitted(&c, &t, &with(&|x| x.v_ft = MAX_V_FT));
    admitted(&c, &t, &with(&|x| x.h_m = f64::MIN_POSITIVE));
    refused(
        &c,
        &t,
        &with(&|x| x.h_m = past(MAX_H_M)),
        Reason::LimitOutOfRange,
    );
    refused(
        &c,
        &t,
        &with(&|x| x.v_ft = past(MAX_V_FT)),
        Reason::LimitOutOfRange,
    );
    refused(&c, &t, &with(&|x| x.h_m = 0.0), Reason::LimitOutOfRange);
    refused(&c, &t, &with(&|x| x.v_ft = 0.0), Reason::LimitOutOfRange);
}

// REQ: OA-DSP-134
#[test]
fn the_controlled_velocity_and_climb_enter_the_prediction_on_both_axes() {
    let p = params();
    // The controlled aircraft flies north at 100 m/s and climbs 3,000 ft/min (50 ft/s); the other
    // sits 10 km north and is level. The 5 km limit is crossed after 50 s.
    let mut c = controlled(0.0, 0.0, 5_000);
    c.vy_mps = 100.0;
    c.rate_fpm = Some(3_000.0);
    // 4,500 ft above: the vertical gap reaches 1,000 ft after 70 s, past the look-ahead.
    let mut t = target(0.0, 10_000.0, 9_500);
    assert_eq!(judge_pair(&c, &t, &p), Judgement::Clear);
    // 3,000 ft above: the vertical limit is reached after 40 s, so the loss starts at 50 s.
    t.altitude_ft = Some(8_000);
    match state_of(judge_pair(&c, &t, &p)) {
        Some(State::Entering { in_s }) => assert!((in_s - 50.0).abs() < 1e-6, "{in_s}"),
        other => panic!("{other:?}"),
    }
    // Without the controlled climb the vertical gap never closes: clear.
    c.rate_fpm = Some(0.0);
    assert_eq!(judge_pair(&c, &t, &p), Judgement::Clear);
    // An unknown controlled climb rate judges horizontally only, so it alerts at 50 s.
    c.rate_fpm = None;
    let Judgement::Alert(a) = judge_pair(&c, &t, &p) else {
        panic!("no alert");
    };
    match a.state {
        State::Entering { in_s } => assert!((in_s - 50.0).abs() < 1e-6, "{in_s}"),
        State::Inside => panic!("not inside yet"),
    }
    assert!(a.v_miss_ft.is_nan());
    // An unknown climb rate on the untracked side only has the same effect.
    c.rate_fpm = Some(0.0);
    t.rate_fpm = None;
    assert!(judge_pair(&c, &t, &p) != Judgement::Clear);
}

// REQ: OA-DSP-134
#[test]
fn a_loss_just_after_the_look_ahead_is_not_found_and_one_just_before_it_is() {
    let p = params();
    let mut c = controlled(0.0, 0.0, 5_000);
    c.vy_mps = 20.0;
    let mut t = target(0.0, 0.0, 5_000);
    t.vy_mps = -20.0;
    // Relative speed 40 m/s, so each second closes 40 m past the 5 km limit.
    t.position.y_m = 5_000.0 + 60.5 * 40.0;
    assert_eq!(judge_pair(&c, &t, &p), Judgement::Clear);
    t.position.y_m = 5_000.0 + 59.5 * 40.0;
    match state_of(judge_pair(&c, &t, &p)) {
        Some(State::Entering { in_s }) => assert!((in_s - 59.5).abs() < 1e-6, "{in_s}"),
        other => panic!("{other:?}"),
    }
}

// REQ: OA-DSP-134
#[test]
fn a_coasting_controlled_track_adds_the_vertical_allowance_alone() {
    let p = params();
    let mut c = controlled(0.0, 0.0, 5_000);
    let t = target(1_000.0, 0.0, 6_050);
    assert_eq!(judge_pair(&c, &t, &p), Judgement::Clear);
    c.poor = true;
    assert!(state_of(judge_pair(&c, &t, &p)).is_some());
    let allowance = oa_ca::COAST_V_ALLOWANCE_FT as i32;
    let edge = target(1_000.0, 0.0, 5_000 + 1_000 + allowance);
    assert_eq!(
        judge_pair(&c, &edge, &p),
        Judgement::Clear,
        "strict at the widened limit"
    );
}

// REQ: OA-DSP-134
#[test]
fn the_pair_is_judged_on_the_difference_of_the_positions_on_each_axis() {
    let p = params();
    // Both far from the origin and 1,000 m apart: inside. A sum of the positions would put them
    // 40,000 m apart.
    let c = controlled(20_000.0, 0.0, 5_000);
    let Judgement::Alert(a) = judge_pair(&c, &target(21_000.0, 0.0, 5_000), &p) else {
        panic!("no alert on x");
    };
    assert_eq!(a.state, State::Inside);
    assert!((a.h_miss_m - 1_000.0).abs() < 1e-6, "{}", a.h_miss_m);
    let c = controlled(0.0, -20_000.0, 5_000);
    let Judgement::Alert(a) = judge_pair(&c, &target(0.0, -21_000.0, 5_000), &p) else {
        panic!("no alert on y");
    };
    assert_eq!(a.state, State::Inside);
    assert!(
        (a.h_miss_m - 1_000.0).abs() < 1_000.0 * 1e-6,
        "{}",
        a.h_miss_m
    );
    // The same pair on the other side of the origin is far apart in the sum only.
    let c = controlled(-20_000.0, 0.0, 5_000);
    assert!(judge_pair(&c, &target(-21_000.0, 0.0, 5_000), &p) != Judgement::Clear);
    // 6,000 m apart: clear by the difference (limit 5,000 m), and not by the sum, which is 0.
    let c = controlled(3_000.0, 0.0, 5_000);
    assert_eq!(
        judge_pair(&c, &target(-3_000.0, 0.0, 5_000), &p),
        Judgement::Clear
    );
    assert!(judge_pair(&c, &target(3_000.0, 0.0, 5_000), &p) != Judgement::Clear);
    let c = controlled(0.0, 3_000.0, 5_000);
    assert_eq!(
        judge_pair(&c, &target(0.0, -3_000.0, 5_000), &p),
        Judgement::Clear
    );
    assert!(judge_pair(&c, &target(0.0, 3_000.0, 5_000), &p) != Judgement::Clear);
}

// REQ: OA-DSP-134
#[test]
fn the_counts_give_each_reason_its_own_count_and_sum_the_judged_and_the_total() {
    let mut n = Counts {
        clear: 2,
        inside: 3,
        entering: 5,
        ..Default::default()
    };
    for (i, slot) in n.not_judged.iter_mut().enumerate() {
        *slot = 10 + u32::try_from(i).unwrap() * 7;
    }
    assert_eq!(n.judged(), 10);
    let mut not_judged = 0u64;
    for r in REASONS {
        let want = n.not_judged[reason_index(r)];
        assert_eq!(n.count(r), want, "{r:?}");
        assert!(want > 1);
        not_judged += u64::from(want);
    }
    assert_eq!(n.total(), 10 + not_judged);
    // Adding judgements moves the matching count by one and nothing else.
    let mut m = Counts::default();
    m.add(&Judgement::Clear);
    m.add(&Judgement::Clear);
    m.add(&Judgement::NotJudged(Reason::BelowBase));
    assert_eq!((m.clear, m.inside, m.entering), (2, 0, 0));
    assert_eq!(m.count(Reason::BelowBase), 1);
    assert_eq!(m.count(Reason::NoAltitude), 0);
    assert_eq!((m.judged(), m.total()), (2, 3));
}

// The radius a pair is widened by is held to the cap, and a radius that is not finite or is
// negative is the cap.
// REQ: OA-DSP-134
#[test]
fn the_held_radius_is_the_radius_up_to_the_cap_and_the_cap_otherwise() {
    use oa_terminal_aids::mci::{held_r95, MAX_R95_M};
    assert_eq!(held_r95(0.0), 0.0);
    assert_eq!(held_r95(123.5), 123.5);
    assert_eq!(held_r95(MAX_R95_M), MAX_R95_M);
    assert_eq!(held_r95(MAX_R95_M + 0.001), MAX_R95_M);
    assert_eq!(held_r95(f64::INFINITY), MAX_R95_M);
    assert_eq!(held_r95(f64::NAN), MAX_R95_M);
    assert_eq!(held_r95(-0.001), MAX_R95_M);
}

// REQ: OA-DSP-134
#[test]
fn the_solver_is_right_at_the_edge_of_the_coordinate_range_and_one_over_it_is_refused() {
    assert_eq!(MAX_COORD_M, 1_000_000.0);
    let p = Params {
        look_ahead_s: 600.0,
        base_ft: 1_000,
        h_m: 100_000.0,
        v_ft: 1_000.0,
    };
    let c = Target {
        vx_mps: 500.0,
        vy_mps: 500.0,
        ..controlled(0.0, 0.0, 5_000)
    };
    // The fastest closing the library admits, on the diagonal, from the far reach: 500 m/s on each
    // axis of both aircraft is 1,414.2 m/s between them. From (640,000, 640,000) the pair is
    // 905,097 m apart and comes inside the 100,000 m limit after (905,097 - 100,000) / 1,414.2 s.
    let far = |x: f64, y: f64| Target {
        vx_mps: -500.0,
        vy_mps: -500.0,
        ..target(x, y, 5_000)
    };
    let expected = ((640_000.0_f64 * 2.0_f64.sqrt()) - 100_000.0) / (1_000.0 * 2.0_f64.sqrt());
    match judge_pair(&c, &far(640_000.0, 640_000.0), &p) {
        Judgement::Alert(a) => match a.state {
            State::Entering { in_s } => assert!((in_s - expected).abs() < 1e-6, "{in_s}"),
            State::Inside => panic!("not inside now"),
        },
        other => panic!("{other:?}"),
    }
    // A pair that does not close inside the look-ahead is clear at the same range.
    let mut slow = far(640_000.0, 640_000.0);
    slow.vx_mps = 0.0;
    slow.vy_mps = 0.0;
    assert_eq!(judge_pair(&c, &slow, &p), Judgement::Clear);
    // The edge itself is inside the range and judged; one step over is refused, both axes.
    for (x, y) in [
        (MAX_COORD_M, 0.0),
        (0.0, MAX_COORD_M),
        (-MAX_COORD_M, -MAX_COORD_M),
    ] {
        assert!(
            !matches!(judge_pair(&c, &far(x, y), &p), Judgement::NotJudged(_)),
            "{x} {y}"
        );
    }
    for (x, y) in [(MAX_COORD_M + 0.001, 0.0), (0.0, -MAX_COORD_M - 0.001)] {
        assert_eq!(
            judge_pair(&c, &far(x, y), &p),
            Judgement::NotJudged(Reason::PositionOutOfRange),
            "{x} {y}"
        );
    }
}

// REQ: OA-DSP-134
#[test]
fn a_controlled_track_with_a_radius_over_the_cap_is_judged_on_all_of_it_and_never_on_less_than_the_cap(
) {
    let p = params();
    // The effective horizontal limit of a pair is the limit and both radii.
    let near = target(1_000.0, 0.0, 5_000);
    let mut at_cap = controlled(0.0, 0.0, 5_000);
    at_cap.r95_m = MAX_R95_M;
    let mut over = at_cap;
    over.r95_m = 20_000.0;
    assert_eq!(screen_controlled(&over, &p), Ok(()));
    assert!(r95_over_cap(over.r95_m) && !r95_over_cap(MAX_R95_M));
    // A pair the cap alerts on is alerted on the larger radius too, and sooner or as soon.
    assert!(state_of(judge_pair(&at_cap, &near, &p)).is_some());
    assert!(state_of(judge_pair(&over, &near, &p)).is_some());
    // A target 15,000 m away, between the limit with the cap (10,000 m) and the limit with the
    // larger radius (25,000 m): alerted only by the full radius.
    let h = p.h_m;
    let between = target(h + MAX_R95_M + 5_000.0, 0.0, 5_000);
    assert_eq!(judge_pair(&at_cap, &between, &p), Judgement::Clear);
    assert!(state_of(judge_pair(&over, &between, &p)).is_some());
    // Not a number or negative: judged on the cap, as it was before the cap was a refusal.
    for r in [f64::INFINITY, f64::NAN, -0.001, -1.0e9] {
        let mut c = controlled(0.0, 0.0, 5_000);
        c.r95_m = r;
        assert_eq!(controlled_r95(r), MAX_R95_M, "{r}");
        assert!(r95_over_cap(r), "{r}");
        assert_eq!(
            judge_pair(&c, &near, &p),
            judge_pair(&at_cap, &near, &p),
            "{r}"
        );
        assert_eq!(judge_pair(&c, &between, &p), Judgement::Clear, "{r}");
    }
    for r in [0.0, 123.4, MAX_R95_M] {
        assert_eq!(controlled_r95(r), r);
        assert!(!r95_over_cap(r), "{r}");
    }
    // The untracked side is still held to the cap, not refused.
    let mut far = target(1_000.0, 0.0, 5_000);
    far.r95_m = 1.0e9;
    assert!(state_of(judge_pair(&controlled(0.0, 0.0, 5_000), &far, &p)).is_some());
    assert_eq!(REASONS.len(), 21);
}
