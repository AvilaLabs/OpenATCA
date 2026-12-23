//! Live traffic: the exact display-list commands of each symbol, the data block text, capacity
//! refusal, determinism and a golden frame hash, over a synthetic scene near Chicago.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::list::*;
use oa_display::palette as pal;
use oa_display::probe::list_capacities;
use oa_display::project::{project, projection_new, Projection};
use oa_display::raster::{frame_digest, frame_len, rasterize, FrameSpec};
use oa_display::text::{text_new, text_str};
use oa_display::traffic::*;
use oa_sha256::to_hex;

/// The default style without the unknown-ownership mark, for tests of other things; the mark has
/// its own tests and the golden hash below is drawn with the default style.
const PLAIN: TrafficStyle = TrafficStyle {
    unknown_mark: false,
    ..DEFAULT_STYLE
};

const ORD: (i32, i32) = (419_786_000, -879_048_000);

fn proj() -> Projection {
    projection_new(ORD.0, ORD.1, 20.0, 800, 600, 0).unwrap()
}

fn plain(lat: i32, lon: i32) -> Target {
    Target {
        lat_e7: lat,
        lon_e7: lon,
        track_ddeg: NO_U16,
        gs_dkt: NO_U16,
        alt_ft: NO_ALT,
        addr: 0xA1B2C3,
        ident: NO_IDENT,
        ident_age_s: u32::MAX,
        ident_state: IDENT_UNKNOWN,
        callsign: [0; 8],
        flags: 0,
        vrate_fpm: 0,
        reacq_age_s: NO_REACQ,
        meas_age_s: 0,
        r95_m: f32::NAN,
        trail: [(0, 0); MAX_TRAIL],
        trail_len: 0,
    }
}

#[test]
fn mode_a_data_block_distinguishes_observed_zero_unknown_conflict_and_age() {
    let mut target = plain(ORD.0, ORD.1);
    target.ident = 0;
    target.ident_age_s = 18;
    target.ident_state = IDENT_OBSERVED;
    let texts = texts_of(&draw(&[target], &PLAIN).0);
    assert!(texts
        .iter()
        .any(|(text, _, _)| text == "MODE A 0000 AGE 18s"));

    target.ident = NO_IDENT;
    target.ident_age_s = u32::MAX;
    target.ident_state = IDENT_CONFLICT;
    let texts = texts_of(&draw(&[target], &PLAIN).0);
    assert!(texts.iter().any(|(text, _, _)| text == "MODE A CONFLICT"));

    target.ident_state = IDENT_UNKNOWN;
    let texts = texts_of(&draw(&[target], &PLAIN).0);
    assert!(texts.iter().all(|(text, _, _)| !text.starts_with("MODE A")));
}

fn callsign(s: &str) -> [u8; 8] {
    let mut c = [0u8; 8];
    for (d, b) in c.iter_mut().zip(s.bytes()) {
        *d = b;
    }
    c
}

/// Draws `ts` over an empty list with the given style.
fn draw(ts: &[Target], style: &TrafficStyle) -> (DisplayList, TrafficStats) {
    let p = proj();
    let mut set = targets_new(ts.len().max(1)).unwrap();
    for t in ts {
        targets_push(&mut set, t).unwrap();
    }
    let mut l = list_new(traffic_caps(targets_capacity(&set), style).unwrap()).unwrap();
    let st = build_traffic(&mut l, &p, &oa_geo::wgs84(), &set, style).unwrap();
    (l, st)
}

#[test]
fn regional_block_policy_limits_unmatched_detail_without_dropping_symbols() {
    let p = proj();
    let mut full = plain(ORD.0, ORD.1);
    full.addr = 1;
    full.callsign = callsign("AAL1234");
    full.alt_ft = 35_000;
    full.ident = 0o1200;
    full.ident_age_s = 0;
    full.ident_state = IDENT_OBSERVED;
    let mut altitude = plain(ORD.0 + 100_000, ORD.1);
    altitude.addr = 2;
    altitude.alt_ft = 27_000;
    altitude.ident = 0o2345;
    altitude.ident_age_s = 0;
    altitude.ident_state = IDENT_OBSERVED;
    let mut symbol = plain(ORD.0 - 100_000, ORD.1);
    symbol.addr = 3;
    let mut set = targets_new(3).unwrap();
    for target in [full, altitude, symbol] {
        targets_push(&mut set, &target).unwrap();
    }
    let policy = [
        TrafficBlockPolicy {
            address: 1,
            detail: TrafficBlockDetail::Full,
            flight_callsign: Some(callsign("UAL4321")),
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            identity_claims: 0,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        },
        TrafficBlockPolicy {
            address: 2,
            detail: TrafficBlockDetail::AltitudeOnly,
            flight_callsign: None,
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            identity_claims: 0,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        },
        TrafficBlockPolicy {
            address: 3,
            detail: TrafficBlockDetail::SymbolOnly,
            flight_callsign: None,
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            identity_claims: 0,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        },
    ];
    let mut list = list_new(traffic_caps(3, &PLAIN).unwrap()).unwrap();
    let stats =
        build_traffic_with_policy(&mut list, &p, &oa_geo::wgs84(), &set, &PLAIN, Some(&policy))
            .unwrap();
    let texts = texts_of(&list);
    assert!(texts.iter().any(|(text, _, _)| text.contains("UAL4321")));
    assert!(texts.iter().any(|(text, _, _)| text == "270"));
    assert!(texts.iter().all(|(text, _, _)| text != "270 --"));
    assert!(texts.iter().all(|(text, _, _)| !text.contains("2345")));
    assert_eq!(
        texts
            .iter()
            .filter(|(text, _, _)| text.contains("MODE A"))
            .count(),
        1
    );
    assert_eq!(stats.drawn, 3, "all position symbols remain represented");
    assert_eq!(
        (
            stats.full_blocks,
            stats.altitude_only_blocks,
            stats.symbol_only_targets
        ),
        (1, 1, 1)
    );
}

#[test]
fn regional_block_policy_refuses_missing_target_entries() {
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &plain(ORD.0, ORD.1)).unwrap();
    let mut list = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let err = build_traffic_with_policy(
        &mut list,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        Some(&[]),
    )
    .unwrap_err();
    assert!(matches!(err, DisplayError::BadView(_)));
}

fn assert_bad_policy_is_atomic(target: &Target, policy: &[TrafficBlockPolicy]) {
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, target).unwrap();
    let mut list = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let result = build_traffic_with_policy(
        &mut list,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        Some(policy),
    );
    assert!(matches!(result, Err(DisplayError::BadView(_))));
    assert!(!list.faulted);
    assert!(list.lines.x0.is_empty());
    assert!(list.rects.x0.is_empty());
    assert!(list.circles.x.is_empty());
    assert!(texts_of(&list).is_empty());
}

// REQ: OA-DSP-041
#[test]
fn regional_policy_rejects_over_capacity_sorted_complete_input_atomically() {
    let mut target = plain(ORD.0, ORD.1);
    target.addr = 1;
    let policy: Vec<_> = (0..=MAX_TARGETS)
        .map(|address| TrafficBlockPolicy {
            address: address as u32,
            detail: TrafficBlockDetail::SymbolOnly,
            flight_callsign: None,
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            identity_claims: 0,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        })
        .collect();
    assert_bad_policy_is_atomic(&target, &policy);
}

// REQ: OA-DSP-041
#[test]
fn regional_policy_accepts_its_exact_capacity_boundary() {
    let mut target = plain(ORD.0, ORD.1);
    target.addr = 1;
    let policy: Vec<_> = (0..MAX_TARGETS)
        .map(|address| TrafficBlockPolicy {
            address: address as u32,
            detail: TrafficBlockDetail::SymbolOnly,
            flight_callsign: None,
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            identity_claims: 0,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        })
        .collect();
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &target).unwrap();
    let mut list = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let stats = build_traffic_with_policy(
        &mut list,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        Some(&policy),
    )
    .unwrap();
    assert_eq!(stats.symbol_only_targets, 1);
    assert_eq!(stats.drawn, 1);
}

// REQ: OA-DSP-041
#[test]
fn regional_policy_rejects_each_detail_that_disagrees_with_target_state() {
    let mut target = plain(ORD.0, ORD.1);
    target.addr = 1;
    let invalid_full = [TrafficBlockPolicy {
        address: target.addr,
        detail: TrafficBlockDetail::Full,
        flight_callsign: None,
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }];
    assert_bad_policy_is_atomic(&target, &invalid_full);

    let invalid_altitude_only = [TrafficBlockPolicy {
        address: target.addr,
        detail: TrafficBlockDetail::AltitudeOnly,
        flight_callsign: None,
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }];
    assert_bad_policy_is_atomic(&target, &invalid_altitude_only);

    target.alt_ft = 27_000;
    let invalid_symbol_only = [TrafficBlockPolicy {
        address: target.addr,
        detail: TrafficBlockDetail::SymbolOnly,
        flight_callsign: None,
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }];
    assert_bad_policy_is_atomic(&target, &invalid_symbol_only);
}

type Line = ((i32, i32), (i32, i32), u8, u8);

fn lines_of(l: &DisplayList) -> Vec<Line> {
    (0..l.lines.x0.len())
        .map(|i| {
            (
                (l.lines.x0[i], l.lines.y0[i]),
                (l.lines.x1[i], l.lines.y1[i]),
                l.lines.colour[i],
                l.lines.layer[i],
            )
        })
        .collect()
}

fn texts_of(l: &DisplayList) -> Vec<(String, (i32, i32), u8)> {
    (0..l.texts.x.len())
        .map(|i| {
            let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
            (
                l.text[s..s + n].to_string(),
                (l.texts.x[i], l.texts.y[i]),
                l.texts.colour[i],
            )
        })
        .collect()
}

fn alt(a: i32) -> String {
    let mut b = text_new();
    alt_text(&mut b, a);
    text_str(&b).to_string()
}

fn cid(addr: u32) -> String {
    String::from_utf8(cid_of(addr).to_vec()).unwrap()
}

fn speed(g: u16) -> String {
    let mut b = text_new();
    gs_text(&mut b, g);
    text_str(&b).to_string()
}

fn ident(c: &[u8; 8], addr: u32) -> String {
    let mut b = text_new();
    ident_text(&mut b, c, addr, false);
    text_str(&b).to_string()
}

fn tags(flags: u16, reacq: bool, r95: bool) -> String {
    let mut b = text_new();
    tags_text(&mut b, flags, 0, reacq, r95);
    text_str(&b).to_string()
}

fn tags_aged(flags: u16, age_s: u16) -> String {
    let mut b = text_new();
    tags_text(&mut b, flags, age_s, false, false);
    text_str(&b).to_string()
}

fn centre() -> (i32, i32) {
    project(&proj(), ORD.0, ORD.1).unwrap()
}

fn off(p: (i32, i32), dx: i32, dy: i32) -> (i32, i32) {
    (p.0 + dx * 16, p.1 + dy * 16)
}

// REQ: OA-DSP-039
#[test]
fn a_tracking_target_is_a_square_with_a_centre_dot_and_no_leader() {
    let mut t = plain(ORD.0, ORD.1);
    t.callsign = callsign("UAL123");
    t.alt_ft = 35_000;
    t.gs_dkt = 4_200;
    let style = TrafficStyle {
        vector_min: 0.0,
        ..PLAIN
    };
    let (l, st) = draw(&[t], &style);
    let c = centre();
    let (a, b, d, e) = (off(c, -4, -4), off(c, 4, -4), off(c, 4, 4), off(c, -4, 4));
    let mut want: Vec<_> = [(a, b), (b, d), (d, e), (e, a)]
        .into_iter()
        .map(|(p, q)| (p, q, pal::TARGET, LAYER_SYMBOL))
        .collect();
    // The leader joins the symbol to its block: from 8 px out to the block, 14 px east.
    want.push((off(c, 8, 0), off(c, 14, 0), pal::TARGET, LAYER_LEADER));
    assert_eq!(lines_of(&l), want);
    assert_eq!(l.rects.x0, vec![c.0 - 8]);
    assert_eq!(
        (l.rects.y0[0], l.rects.x1[0], l.rects.y1[0]),
        (c.1 - 8, c.0 + 8, c.1 + 8)
    );
    assert_eq!(l.rects.colour, vec![pal::TARGET]);
    assert!(l.circles.x.is_empty());
    assert_eq!(
        texts_of(&l),
        vec![
            ("UAL123".to_string(), off(c, 14, -30), pal::TARGET),
            ("350".to_string(), off(c, 14, -16), pal::TARGET),
            (
                format!("{} 420", cid(0xA1B2C3)),
                off(c, 14, -2),
                pal::TARGET
            ),
        ]
    );
    assert_eq!(
        (st.drawn, st.with_vector, st.coasting, st.uncertain),
        (1, 0, 0, 0)
    );
}

// REQ: OA-DSP-039
#[test]
fn a_coasting_target_has_an_x_through_the_square_instead_of_the_dot() {
    let mut t = plain(ORD.0, ORD.1);
    t.flags = T_COAST;
    let (l, st) = draw(&[t], &PLAIN);
    let c = centre();
    let ls = lines_of(&l);
    assert_eq!(ls.len(), 7, "the square, the X and the leader");
    assert_eq!(
        ls[4],
        (off(c, -4, -4), off(c, 4, 4), pal::TARGET, LAYER_SYMBOL)
    );
    assert_eq!(
        ls[5],
        (off(c, -4, 4), off(c, 4, -4), pal::TARGET, LAYER_SYMBOL)
    );
    assert!(l.rects.x0.is_empty(), "no centre dot");
    let tx = texts_of(&l);
    assert_eq!(tx[2].0, "CST");
    assert_eq!(st.coasting, 1);
}

// REQ: OA-DSP-039
#[test]
fn an_uncertain_target_is_a_diamond_with_its_r95_circle_at_true_scale() {
    let mut t = plain(ORD.0, ORD.1);
    t.flags = T_UNCERTAIN;
    t.r95_m = 1_852.0;
    let (l, st) = draw(&[t], &PLAIN);
    let c = centre();
    let (n, e, s, w) = (off(c, 0, -6), off(c, 6, 0), off(c, 0, 6), off(c, -6, 0));
    let mut want: Vec<_> = [(n, e), (e, s), (s, w), (w, n)]
        .into_iter()
        .map(|(p, q)| (p, q, pal::TARGET, LAYER_SYMBOL))
        .collect();
    want.push((off(c, 8, 0), off(c, 14, 0), pal::TARGET, LAYER_LEADER));
    assert_eq!(lines_of(&l), want);
    assert_eq!(l.rects.x0.len(), 1, "the centre dot");
    assert_eq!(l.circles.x, vec![c.0]);
    assert_eq!(l.circles.y, vec![c.1]);
    // One nautical mile at the centre of the view, within a part in a thousand.
    let want_r = 1_852.0 * proj().scale;
    let got = f64::from(l.circles.r[0]);
    assert!((got - want_r).abs() < want_r * 1e-3, "{got} vs {want_r}");
    assert_eq!(l.circles.colour, vec![pal::TARGET]);
    assert_eq!(texts_of(&l)[2].0, "UNC");
    assert_eq!(st.uncertain, 1);
}

// REQ: OA-DSP-039
#[test]
fn an_uncertain_coasting_target_has_the_diamond_the_x_and_both_tags() {
    let mut t = plain(ORD.0, ORD.1);
    t.flags = T_UNCERTAIN | T_COAST;
    t.r95_m = f32::NAN;
    let (l, st) = draw(&[t], &PLAIN);
    let c = centre();
    let ls = lines_of(&l);
    assert_eq!(ls.len(), 7, "the diamond, the X and the leader");
    assert_eq!(
        ls[4],
        (off(c, -6, -6), off(c, 6, 6), pal::TARGET, LAYER_SYMBOL)
    );
    // No usable r95: no circle, and still the diamond and the tag, never a guess; the data block
    // says the radius is missing and the frame counts it.
    assert!(l.circles.x.is_empty());
    assert_eq!(texts_of(&l)[2].0, "CST UNC R95?");
    assert_eq!(st.r95_unknown, 1);
}

// REQ: OA-DSP-039
#[test]
fn the_reacquired_mark_lasts_the_configured_seconds() {
    let mut t = plain(ORD.0, ORD.1);
    t.reacq_age_s = 9;
    let (l, st) = draw(&[t], &PLAIN);
    assert_eq!(l.circles.r, vec![9 * 16]);
    assert_eq!(l.circles.colour, vec![pal::ALERT]);
    assert_eq!(texts_of(&l)[2].0, "REACQ");
    assert_eq!(st.reacquired, 1);
    t.reacq_age_s = 10;
    let (l, st) = draw(&[t], &PLAIN);
    assert!(l.circles.r.is_empty());
    assert_eq!(st.reacquired, 0);
    t.reacq_age_s = 100;
    let longer = TrafficStyle {
        reacquired_s: 120,
        ..PLAIN
    };
    assert_eq!(draw(&[t], &longer).0.circles.r.len(), 1);
}

// REQ: OA-DSP-040
#[test]
fn the_leader_points_along_the_track_and_is_as_long_as_the_minutes_say() {
    let mut t = plain(ORD.0, ORD.1);
    // 600 knots due east: ten nautical miles in a minute.
    t.track_ddeg = 900;
    t.gs_dkt = 6_000;
    // The velocity vector is its own control and off by default.
    assert_eq!(draw(&[t], &PLAIN).1.with_vector, 0);
    let one = TrafficStyle {
        vector_min: 1.0,
        ..PLAIN
    };
    let (l, st) = draw(&[t], &one);
    let c = centre();
    // The vector starts at the centre; the block's leader line starts 8 px out.
    let lead: Vec<_> = lines_of(&l)
        .into_iter()
        .filter(|x| x.3 == LAYER_LEADER && x.0 == c)
        .collect();
    assert_eq!(lead.len(), 1);
    assert_eq!((lead[0].0, lead[0].2), (c, pal::TARGET));
    let want = 10.0 * 1_852.0 * proj().scale;
    let (dx, dy) = (f64::from(lead[0].1 .0 - c.0), f64::from(lead[0].1 .1 - c.1));
    assert!((dx - want).abs() < want * 5e-3, "{dx} vs {want}");
    assert!(dy.abs() < 16.0 * 3.0, "due east is level, dy {dy}");
    assert_eq!(st.with_vector, 1);
    // Two minutes is twice as long.
    let two = TrafficStyle {
        vector_min: 2.0,
        ..PLAIN
    };
    let l2 = draw(&[t], &two).0;
    let end2 = lines_of(&l2)
        .into_iter()
        .find(|x| x.3 == LAYER_LEADER && x.0 == c)
        .unwrap()
        .1;
    assert!((f64::from(end2.0 - c.0) / dx - 2.0).abs() < 0.01);
    // Due north goes up the screen.
    t.track_ddeg = 0;
    let n = draw(&[t], &one).0;
    let end = lines_of(&n)
        .into_iter()
        .find(|x| x.3 == LAYER_LEADER && x.0 == c)
        .unwrap()
        .1;
    assert!(end.1 < c.1 - 1000 && (end.0 - c.0).abs() < 48);
}

// REQ: OA-DSP-040
#[test]
fn no_velocity_or_no_leader_minutes_draws_no_leader() {
    let mut t = plain(ORD.0, ORD.1);
    t.gs_dkt = 4_000;
    assert_eq!(draw(&[t], &PLAIN).1.with_vector, 0, "no track");
    t.track_ddeg = 1_800;
    t.gs_dkt = NO_U16;
    assert_eq!(draw(&[t], &PLAIN).1.with_vector, 0, "no speed");
    t.gs_dkt = 4_000;
    let none = TrafficStyle {
        vector_min: 0.0,
        ..PLAIN
    };
    assert_eq!(draw(&[t], &none).1.with_vector, 0, "zero minutes");
}

// REQ: OA-DSP-040
#[test]
fn the_trail_is_the_last_n_positions_as_dim_dots_newest_first() {
    let mut t = plain(ORD.0, ORD.1);
    let pts = [
        (ORD.0 - 1000, ORD.1),
        (ORD.0 - 2000, ORD.1),
        (ORD.0 - 3000, ORD.1),
    ];
    for (k, p) in pts.iter().enumerate() {
        t.trail[k] = *p;
    }
    t.trail_len = 3;
    let style = TrafficStyle {
        trail_n: 2,
        ..PLAIN
    };
    let (l, _) = draw(&[t], &style);
    let dots: Vec<usize> = (0..l.rects.x0.len())
        .filter(|&i| l.rects.layer[i] == LAYER_TRAIL)
        .collect();
    assert_eq!(dots.len(), 2);
    for (&i, p) in dots.iter().zip(&pts) {
        let q = project(&proj(), p.0, p.1).unwrap();
        assert_eq!(
            (l.rects.x0[i], l.rects.y0[i], l.rects.x1[i], l.rects.y1[i]),
            (q.0 - 16, q.1 - 16, q.0 + 16, q.1 + 16)
        );
        assert_eq!(l.rects.colour[i], pal::DIM_TEXT);
    }
    let all = TrafficStyle {
        trail_n: 5,
        ..PLAIN
    };
    let n = (0..draw(&[t], &all).0.rects.x0.len()).count();
    assert_eq!(
        n, 4,
        "three dots and the centre dot; never more than the target has"
    );
}

// REQ: OA-DSP-040
#[test]
fn data_block_text_rounds_and_shows_what_is_missing() {
    // The block shows hundreds of feet rounded down (toward lower altitude), so each expected
    // value is floor(feet / 100): 34 950 / 100 = 349.5 shows 349, 50 / 100 = 0.5 shows 000,
    // -49 / 100 = -0.49 shows -01 (the lower hundred), -200 / 100 = -2 shows -02.
    assert_eq!(alt(35_000), "350");
    assert_eq!(alt(34_949), "349");
    assert_eq!(alt(34_950), "349");
    assert_eq!(alt(800), "008");
    assert_eq!(alt(0), "000");
    assert_eq!(alt(49), "000");
    assert_eq!(alt(50), "000");
    assert_eq!(alt(99), "000");
    assert_eq!(alt(100), "001");
    assert_eq!(alt(-200), "-02");
    assert_eq!(alt(-49), "-01");
    assert_eq!(alt(NO_ALT), "---");
    assert_eq!(alt(99_949), "999");
    assert_eq!(alt(99_999), "999");
    assert_eq!(
        alt(100_000),
        "999+",
        "beyond three digits is marked, not shown as a flight level"
    );
    assert_eq!(alt(i32::MAX), "999+");
    assert_eq!(alt(-9_900), "-99");
    assert_eq!(alt(-9_901), "-99-");
    // Whole knots to the nearest, three digits: 0.1 kt units.
    assert_eq!(speed(4_200), "420");
    assert_eq!(speed(4_864), "486");
    assert_eq!(speed(4_865), "487");
    assert_eq!(speed(0), "000");
    assert_eq!(speed(4), "000");
    assert_eq!(speed(5), "001");
    assert_eq!(speed(9_994), "999");
    assert_eq!(
        speed(9_995),
        "999+",
        "a thousand knots is marked, not shown as 999"
    );
    assert_eq!(speed(NO_U16 - 1), "999+");
    assert_eq!(speed(NO_U16), "---");
    assert_eq!(ident(&callsign("DAL9"), 1), "DAL9");
    assert_eq!(ident(&callsign("DAL9   "), 1), "DAL9");
    assert_eq!(ident(&callsign("AAL1234T"), 1), "AAL1234T");
    assert_eq!(ident(&[0; 8], 0xA1B2C3), "A1B2C3");
    assert_eq!(ident(&[0; 8], 0xABC), "000ABC");
    assert_eq!(
        ident(&[0; 8], 0x0100_0ABC),
        "1000ABC",
        "non-ICAO shows its bit 24"
    );
    assert_eq!(ident(&[b' '; 8], 0x1), "000001");
    assert_eq!(ident(&[b'A', 0x07, b'B', 0, 0, 0, 0, 0], 1), "A#B");
    assert_eq!(tags(0, false, false), "");
    assert_eq!(tags(T_COAST | T_UNCERTAIN, true, false), "CST UNC REACQ");
    assert_eq!(
        tags(T_COAST | T_UNCERTAIN | T_CS_CONFLICT, true, true),
        "CST UNC CS? R95? REACQ"
    );
}

// REQ: OA-DSP-040
#[test]
fn a_target_without_a_callsign_or_altitude_shows_its_hex_address_and_dashes() {
    let t = plain(ORD.0, ORD.1);
    let (l, _) = draw(&[t], &PLAIN);
    let c = centre();
    assert_eq!(
        texts_of(&l),
        vec![
            ("A1B2C3".to_string(), off(c, 14, -30), pal::TARGET),
            ("---".to_string(), off(c, 14, -16), pal::TARGET),
            (
                format!("{} ---", cid(0xA1B2C3)),
                off(c, 14, -2),
                pal::TARGET
            ),
        ]
    );
}

// REQ: OA-DSP-041
#[test]
fn a_full_set_refuses_counts_and_the_frame_says_so() {
    let p = proj();
    let mut set = targets_new(2).unwrap();
    let t = plain(ORD.0, ORD.1);
    assert!(targets_push(&mut set, &t).is_ok());
    assert!(targets_push(&mut set, &t).is_ok());
    assert_eq!(
        targets_push(&mut set, &t),
        Err(TrafficError::Full { capacity: 2 })
    );
    assert!(targets_push(&mut set, &t)
        .unwrap_err()
        .to_string()
        .contains("refused"));
    assert_eq!((targets_len(&set), targets_refused(&set)), (2, 2));
    let mut l = list_new(traffic_caps(2, &PLAIN).unwrap()).unwrap();
    let st = build_traffic(&mut l, &p, &oa_geo::wgs84(), &set, &PLAIN).unwrap();
    assert_eq!((st.drawn, st.refused), (2, 2));
    let notice = texts_of(&l)
        .into_iter()
        .find(|t| t.0.starts_with("TARGETS NOT DRAWN"))
        .unwrap();
    assert_eq!(
        notice.0,
        "TARGETS NOT DRAWN - REPORT TO TECHNICIAN: 2 (DISPLAY FULL AT 2)"
    );
    assert_eq!(notice.2, pal::ALERT);
    assert_eq!(notice.1, (8 * 16, 600 * 16 - 22 * 16));
    // The next frame starts clean, and with no refusal there is no notice.
    targets_clear(&mut set);
    assert_eq!((targets_len(&set), targets_refused(&set)), (0, 0));
    assert!(targets_push(&mut set, &t).is_ok());
    let mut l = list_new(traffic_caps(2, &PLAIN).unwrap()).unwrap();
    build_traffic(&mut l, &p, &oa_geo::wgs84(), &set, &PLAIN).unwrap();
    assert!(texts_of(&l).iter().all(|t| !t.0.contains("NOT DRAWN")));
}

// REQ: OA-DSP-041
#[test]
fn the_capacities_hold_the_busiest_target_at_the_limit_of_the_set() {
    let mut t = plain(ORD.0, ORD.1);
    t.flags = T_COAST | T_UNCERTAIN;
    t.r95_m = 2000.0;
    t.reacq_age_s = 0;
    t.callsign = callsign("AAL1234T");
    t.alt_ft = -1200;
    t.gs_dkt = 9_990;
    t.track_ddeg = 450;
    t.trail_len = MAX_TRAIL as u8;
    for k in 0..MAX_TRAIL {
        t.trail[k] = (ORD.0 + 100 * k as i32, ORD.1);
    }
    let style = TrafficStyle {
        trail_n: MAX_TRAIL as u8,
        ..PLAIN
    };
    let ts = vec![t; 40];
    let p = proj();
    let mut set = targets_new(40).unwrap();
    for x in &ts {
        targets_push(&mut set, x).unwrap();
    }
    let mut l = list_new(traffic_caps(40, &style).unwrap()).unwrap();
    let before = list_capacities(&l);
    build_traffic(&mut l, &p, &oa_geo::wgs84(), &set, &style).unwrap();
    assert!(!l.faulted);
    assert_eq!(list_capacities(&l), before, "a frame allocates nothing");
    // A list built for fewer targets faults instead of dropping: full is an error, not a trim.
    let mut small = list_new(traffic_caps(2, &style).unwrap()).unwrap();
    let e = build_traffic(&mut small, &p, &oa_geo::wgs84(), &set, &style).unwrap_err();
    assert!(matches!(e, DisplayError::Full { .. }));
    assert!(small.faulted);
}

// REQ: OA-DSP-041
#[test]
fn targets_off_the_map_or_under_the_legend_strip_are_counted_not_drawn() {
    let p = projection_new(ORD.0, ORD.1, 20.0, 800, 600, 104).unwrap();
    let far = plain(ORD.0 + 100_000_000, ORD.1);
    let mut set = targets_new(3).unwrap();
    targets_push(&mut set, &far).unwrap();
    targets_push(&mut set, &plain(ORD.0, ORD.1)).unwrap();
    // North of the centre far enough to sit in the strip but inside the screen.
    targets_push(&mut set, &plain(ORD.0 + 3_600_000, ORD.1)).unwrap();
    let mut l = list_new(traffic_caps(3, &PLAIN).unwrap()).unwrap();
    let st = build_traffic(&mut l, &p, &oa_geo::wgs84(), &set, &PLAIN).unwrap();
    assert_eq!((st.drawn, st.off_screen), (1, 2));
}

// REQ: OA-DSP-038
#[test]
fn a_bad_style_is_refused_and_a_huge_set_is_not_allocated() {
    for bad in [
        TrafficStyle {
            vector_min: f64::NAN,
            ..PLAIN
        },
        TrafficStyle {
            vector_min: -1.0,
            ..PLAIN
        },
        TrafficStyle {
            vector_min: 31.0,
            ..PLAIN
        },
        TrafficStyle {
            trail_n: MAX_TRAIL as u8 + 1,
            ..PLAIN
        },
    ] {
        assert!(matches!(
            traffic_caps(1, &bad),
            Err(DisplayError::BadView(_))
        ));
    }
    assert!(matches!(
        targets_new(MAX_TARGETS + 1),
        Err(DisplayError::TooLarge { .. })
    ));
    assert!(matches!(
        traffic_caps(usize::MAX, &PLAIN),
        Err(DisplayError::TooLarge { .. })
    ));
}

/// The synthetic scene: five targets around O'Hare, one of each kind.
fn scene() -> Vec<Target> {
    let mut a = plain(ORD.0, ORD.1);
    a.callsign = callsign("UAL123");
    a.alt_ft = 35_000;
    a.gs_dkt = 4_200;
    a.track_ddeg = 900;
    a.trail_len = 3;
    a.trail[0] = (ORD.0, ORD.1 - 40_000);
    a.trail[1] = (ORD.0, ORD.1 - 80_000);
    a.trail[2] = (ORD.0, ORD.1 - 120_000);
    let mut b = plain(ORD.0 + 2_000_000, ORD.1 + 3_000_000);
    b.flags = T_COAST;
    b.alt_ft = 12_400;
    b.gs_dkt = 2_500;
    b.track_ddeg = 2_700;
    let mut c = plain(ORD.0 - 2_500_000, ORD.1 + 1_000_000);
    c.flags = T_UNCERTAIN;
    c.r95_m = 3_000.0;
    c.callsign = callsign("N12345");
    c.gs_dkt = 900;
    c.track_ddeg = 1_800;
    let mut d = plain(ORD.0 + 1_000_000, ORD.1 - 4_000_000);
    d.reacq_age_s = 3;
    d.alt_ft = 8_000;
    d.gs_dkt = 3_100;
    d.track_ddeg = 3_000;
    let mut e = plain(ORD.0 - 500_000, ORD.1 - 2_000_000);
    e.flags = T_COAST | T_UNCERTAIN;
    e.r95_m = 1_500.0;
    e.alt_ft = 3_100;
    vec![a, b, c, d, e]
}

fn frame_hash(ts: &[Target]) -> String {
    let p = proj();
    let (l, _) = draw(ts, &DEFAULT_STYLE);
    // Draw into a 800x600 frame; the list does not depend on anything else.
    let spec = FrameSpec {
        width: p.width,
        height: p.height,
        stride: p.width * 4,
    };
    let mut buf = vec![0u8; frame_len(&spec)];
    rasterize(&l, &spec, &mut buf).unwrap();
    if let Some(dir) = std::env::var_os("OA_DISPLAY_DUMP") {
        let path = std::path::Path::new(&dir).join("traffic.ppm");
        let mut f = std::fs::File::create(path).unwrap();
        oa_display::ppm::write_ppm(&mut f, &spec, &buf).unwrap();
    }
    to_hex(&frame_digest(&spec, &buf).unwrap())
}

// REQ: OA-DSP-042
#[test]
fn the_synthetic_scene_is_deterministic_and_matches_its_golden_hash() {
    let a = frame_hash(&scene());
    assert_eq!(a, frame_hash(&scene()));
    // One target moved by 1e-7 degree changes the frame, so the hash is looking at the traffic.
    let mut moved = scene();
    moved[0].lat_e7 += 5_000;
    assert_ne!(a, frame_hash(&moved));
    if let Some(dir) = std::env::var_os("OA_DISPLAY_DUMP") {
        eprintln!("traffic golden {a} (dump dir {dir:?})");
    }
    // On the machines checked (x86_64, aarch64 expected the same: integer raster, f64 geodesics).
    assert_eq!(a, GOLDEN, "the synthetic traffic frame changed");
}

// Re-recorded when line 3 became the computer ID and the ground speed in whole knots, and the
// speed left line 2.
// Re-recorded when the velocity vector became its own control, off by default, and each block got
// its leader line (east, length 1: the block where it was, a line to it).
const GOLDEN: &str = "688d0ceedf68844751d774eb309fcdfb2e35e2085e428281788b37f437c81890";

// REQ: OA-DSP-045
#[test]
fn traffic_draws_above_the_map_and_under_the_legend_strip() {
    use oa_display::scene::{
        LAYER_LEGEND, LAYER_LEGEND_BG, LAYER_SYMBOL as MAP_SYMBOL, LAYER_TEXT,
    };
    let traffic = [LAYER_TRAIL, LAYER_LEADER, LAYER_SYMBOL, LAYER_BLOCK];
    assert!(traffic.windows(2).all(|w| w[0] < w[1]));
    assert!(traffic.iter().all(|&l| l > MAP_SYMBOL.max(LAYER_TEXT)));
    assert!(traffic.iter().all(|&l| l < LAYER_LEGEND_BG));
    assert!(usize::from(LAYER_LEGEND) < MAX_LAYERS);
    // The traffic of a scene marks exactly its own layers.
    let (l, _) = draw(&scene(), &PLAIN);
    assert_eq!(l.layers_used & !0b0111_1000_0000, 0);
}

// REQ: OA-DSP-046
#[test]
fn an_invalid_target_is_refused_counted_and_said_on_the_frame_never_defaulted() {
    let p = proj();
    let mut set = targets_new(8).unwrap();
    let mut off_globe = plain(ORD.0, ORD.1);
    off_globe.lat_e7 = 900_000_001;
    let mut long_trail = plain(ORD.0, ORD.1);
    long_trail.trail_len = MAX_TRAIL as u8 + 1;
    let mut bad_history = plain(ORD.0, ORD.1);
    bad_history.trail_len = 1;
    bad_history.trail[0] = (0, 1_800_000_001);
    let mut bad_flags = plain(ORD.0, ORD.1);
    // Bit 9 is no flag this module knows (the nine known bits are 1 to 256).
    bad_flags.flags = 512;
    for t in [off_globe, long_trail, bad_history, bad_flags] {
        assert!(matches!(
            targets_push(&mut set, &t),
            Err(TrafficError::Malformed { .. })
        ));
    }
    assert!(targets_push(&mut set, &plain(ORD.0, ORD.1)).is_ok());
    assert_eq!(
        (
            targets_len(&set),
            targets_malformed(&set),
            targets_refused(&set)
        ),
        (1, 4, 0)
    );
    // Every column has one entry for the one target.
    let c = targets_columns(&set);
    assert_eq!(
        (
            c.lat_e7.len(),
            c.addr.len(),
            c.callsign.len(),
            c.trail_lat_e7.len()
        ),
        (1, 1, 1, MAX_TRAIL)
    );
    let mut l = list_new(traffic_caps(8, &PLAIN).unwrap()).unwrap();
    let st = build_traffic(&mut l, &p, &oa_geo::wgs84(), &set, &PLAIN).unwrap();
    assert_eq!((st.drawn, st.malformed, st.refused), (1, 4, 0));
    assert_eq!(traffic_loss(&st), 4);
    let notice = texts_of(&l)
        .into_iter()
        .find(|t| t.0.starts_with("TARGETS MALFORMED"))
        .unwrap();
    assert_eq!(
        notice.0,
        "TARGETS MALFORMED - REPORT TO TECHNICIAN: 4 (REFUSED)"
    );
    assert_eq!(notice.2, pal::ALERT);
    // One line above the targets-not-drawn notice.
    assert_eq!(notice.1, (8 * 16, 600 * 16 - 36 * 16));
    targets_clear(&mut set);
    assert_eq!(targets_malformed(&set), 0);
}

// REQ: OA-DSP-046
#[test]
fn a_callsign_conflict_shows_the_address_and_the_tag_not_either_callsign() {
    let mut t = plain(ORD.0, ORD.1);
    t.callsign = callsign("UAL123");
    t.flags = T_CS_CONFLICT;
    let (l, st) = draw(&[t], &PLAIN);
    let tx = texts_of(&l);
    assert_eq!(tx[0].0, "A1B2C3");
    assert_eq!(tx[2].0, "CS?");
    assert_eq!(st.cs_conflict, 1);
    assert_eq!(traffic_loss(&st), 0, "it is shown, not lost");
}

// REQ: OA-DSP-046
#[test]
fn a_zero_r95_is_unknown_and_does_not_emit_a_radius_circle() {
    let mut target = plain(ORD.0, ORD.1);
    target.flags = T_UNCERTAIN;
    target.r95_m = 0.0;
    let (list, stats) = draw(&[target], &PLAIN);
    assert_eq!(stats.r95_unknown, 1);
    assert_eq!(stats.circle_failed, 0);
    assert!(list.circles.x.is_empty());
    assert!(texts_of(&list)
        .iter()
        .any(|(text, _, _)| text.contains("R95?")));
}

// REQ: OA-DSP-046
#[test]
fn unrelated_target_flags_do_not_create_a_callsign_conflict() {
    let (list, stats) = draw(&[plain(ORD.0, ORD.1)], &PLAIN);
    assert_eq!(stats.cs_conflict, 0);
    assert!(texts_of(&list).iter().all(|(text, _, _)| text != "CS?"));
}

// REQ: OA-DSP-046
#[test]
fn radar_disagreement_is_a_visible_tag_without_changing_the_track_symbol() {
    let mut t = plain(ORD.0, ORD.1);
    t.flags = T_RADAR_DISAGREES;
    let (l, st) = draw(&[t], &PLAIN);
    let tx = texts_of(&l);
    assert_eq!(tx[2].0, "RADAR?");
    assert_eq!((st.drawn, st.uncertain, st.coasting), (1, 0, 0));
    assert_eq!(
        traffic_loss(&st),
        0,
        "the contradictory evidence remains displayed"
    );
}

// The two-aircraft tag is its own word after `ID?` and before `FP?`, beside the other tags and in
// the block's ink, never the alert colour; the alert tag row and the callsign are untouched.
// REQ: OA-DSP-131
#[test]
fn two_aircraft_is_a_tag_after_id_and_never_red() {
    assert_eq!(T_TWO_AIRCRAFT, 16384);
    assert_eq!(tags(T_TWO_AIRCRAFT, false, false), "2AC?");
    assert_eq!(
        tags(
            T_COAST | T_RADAR_DISAGREES | T_IDENTITY_UNCONFIRMED | T_TWO_AIRCRAFT | T_LOW_QUALITY,
            false,
            false
        ),
        "CST RADAR? ID? 2AC? LQ"
    );
    assert_eq!(
        tags(
            T_IDENTITY_UNCONFIRMED | T_TWO_AIRCRAFT | T_FLIGHT_PLAN_DOUBT | T_CA_INHIBITED,
            false,
            false
        ),
        "ID? 2AC? FP? CI"
    );
    // Without the bit the line is as it was.
    assert_eq!(
        tags(T_IDENTITY_UNCONFIRMED | T_LOW_QUALITY, false, false),
        "ID? LQ"
    );
    // Drawn: its own tag row, between the altitude and the computer ID line, in the colour of the
    // callsign row.
    let mut t = measured(1);
    t.flags = T_TWO_AIRCRAFT;
    let (l, st) = draw(&[t], &PLAIN);
    let rows = texts_of(&l);
    assert_eq!(rows[2].0, "2AC?");
    assert_eq!(rows[2].2, rows[0].2);
    assert_ne!(rows[2].2, pal::ALERT);
    assert_eq!(st.text_clipped, 0);
    // It is a doubt tag: a symbol-only block shows it, and it is no callsign conflict.
    assert!(doubt_tags_present(T_TWO_AIRCRAFT));
    assert_eq!(T_TWO_AIRCRAFT & T_CS_CONFLICT, 0);
}

// REQ: OA-DSP-046
#[test]
fn a_track_outside_the_circle_is_counted_not_silently_left_without_a_leader() {
    let mut t = plain(ORD.0, ORD.1);
    t.gs_dkt = 4_000;
    t.track_ddeg = 3_600;
    let one = TrafficStyle {
        vector_min: 1.0,
        ..PLAIN
    };
    let (l, st) = draw(&[t], &one);
    assert_eq!((st.with_vector, st.vector_lost), (0, 1));
    assert_eq!(traffic_loss(&st), 1);
    assert!(lines_of(&l)
        .iter()
        .all(|x| x.3 != LAYER_LEADER || x.0 != centre()));
    // No velocity at all is not a loss.
    let (_, st) = draw(&[plain(ORD.0, ORD.1)], &PLAIN);
    assert_eq!(traffic_loss(&st), 0);
}

// REQ: OA-DSP-046
#[test]
fn the_longest_data_block_fits_the_per_target_text_budget_and_is_never_clipped() {
    let mut t = plain(ORD.0, ORD.1);
    t.flags = T_COAST | T_UNCERTAIN | T_CS_CONFLICT | T_RADAR_DISAGREES;
    t.r95_m = f32::NAN;
    t.reacq_age_s = 0;
    t.addr = 0x1FF_FFFF;
    t.alt_ft = -1_200_000;
    t.gs_dkt = NO_U16 - 1;
    let (l, st) = draw(&[t], &PLAIN);
    let tx = texts_of(&l);
    assert_eq!(tx[0].0, "1FFFFFF");
    assert_eq!(tx[1].0, "-99-");
    assert_eq!(tx[2].0, "CST UNC CS? RADAR? R95? REACQ");
    assert_eq!(tx[3].0, format!("{} 999+", cid(0x1FF_FFFF)));
    assert!(l.text.len() <= 64, "{} bytes", l.text.len());
    assert_eq!(st.text_clipped, 0);
}

// REQ: OA-DSP-046
#[test]
fn an_altitude_beyond_the_data_block_is_marked_and_counted() {
    let mut t = plain(ORD.0, ORD.1);
    t.alt_ft = 250_000;
    let (l, st) = draw(&[t], &PLAIN);
    assert_eq!(texts_of(&l)[1].0, "999+");
    assert_eq!(st.alt_display_clamped, 1);
    assert_eq!(traffic_loss(&st), 0, "it is shown, not lost");
    t.alt_ft = 35_000;
    assert_eq!(draw(&[t], &PLAIN).1.alt_display_clamped, 0);
}

// REQ: OA-DSP-046
#[test]
fn a_position_is_checked_before_it_can_count_as_the_edge_of_the_scope() {
    let p = proj();
    assert_eq!(map_position(&p, 900_000_001, 0), MapPos::Invalid);
    assert_eq!(map_position(&p, 0, -1_800_000_001), MapPos::Invalid);
    assert_eq!(map_position(&p, ORD.0 + 100_000_000, ORD.1), MapPos::Off);
    assert!(matches!(map_position(&p, ORD.0, ORD.1), MapPos::On(_)));
    assert!(on_map(&p, ORD.0, ORD.1) && !on_map(&p, 900_000_001, 0));
}

/// A valid position that `proj()` cannot place: opposite the centre.
const UNPLACED: (i32, i32) = (-422_586_000, 918_952_000);

/// Draws `ts` with the projection `p`.
fn draw_with(p: &Projection, ts: &[Target]) -> TrafficStats {
    let mut set = targets_new(ts.len().max(1)).unwrap();
    for t in ts {
        targets_push(&mut set, t).unwrap();
    }
    let st = PLAIN;
    let mut l = list_new(traffic_caps(targets_capacity(&set), &st).unwrap()).unwrap();
    build_traffic(&mut l, p, &oa_geo::wgs84(), &set, &st).unwrap()
}

// REQ: OA-DSP-046
#[test]
fn the_antipode_is_a_valid_position_that_does_not_project() {
    // Unprojectable is reachable: the point opposite the centre is on the globe and has no place
    // on the plane (the projection's denominator is below its floor there).
    let p = proj();
    // (The antipode of the conformal sphere, not of the ellipsoid: found by scanning.)
    assert_eq!(
        map_position(&p, UNPLACED.0, UNPLACED.1),
        MapPos::Unprojectable
    );
    // A degree away the position projects, and is far off the screen.
    assert_eq!(
        map_position(&p, UNPLACED.0 + 10_000_000, UNPLACED.1),
        MapPos::Off
    );
}

// REQ: OA-DSP-046
#[test]
fn a_target_that_cannot_be_placed_is_counted_as_unprojectable_not_as_off_screen() {
    let t = plain(UNPLACED.0, UNPLACED.1);
    let st = draw_with(&proj(), &[t]);
    assert_eq!((st.unprojectable, st.off_screen, st.drawn), (1, 0, 0));
    assert_eq!(traffic_loss(&st), 1);
}

// REQ: OA-DSP-046
#[test]
fn a_95_percent_radius_that_does_not_fit_the_list_is_clamped_and_counted() {
    // A 0.05 NM scope is about 10 pixels a metre; a radius of 20 000 km is beyond 2^28 sixteenths.
    let p = projection_new(ORD.0, ORD.1, 0.05, 800, 600, 0).unwrap();
    let mut t = plain(ORD.0, ORD.1);
    t.flags = T_UNCERTAIN;
    t.r95_m = 1.0e5;
    let near = draw_with(&p, &[t]);
    assert_eq!(near.circle_radius_clamped, 0);
    t.r95_m = 1.0e7;
    let far = draw_with(&p, &[t]);
    assert_eq!(
        (far.circle_radius_clamped, far.circle_failed),
        (1, 0),
        "{far:?}"
    );
    assert_eq!(traffic_loss(&far), 1);
}

// Mutation: replace targets_checkpoint with None; compare a real target and continue both copies.
#[test]
fn target_checkpoint_preserves_columns_and_continues_independently() {
    let mut source = targets_new(2).unwrap();
    let mut first = plain(ORD.0, ORD.1);
    first.r95_m = 50.0;
    targets_push(&mut source, &first).unwrap();
    let expected = source.clone();
    let mut checkpoint = targets_checkpoint(&source).expect("nonempty target set checkpoints");

    assert_eq!(checkpoint, expected);
    assert_eq!(targets_capacity(&checkpoint), targets_capacity(&source));

    let mut next = plain(ORD.0 + 1000, ORD.1 + 1000);
    next.addr = first.addr + 1;
    next.r95_m = 50.0;
    targets_push(&mut source, &next).unwrap();
    assert_eq!(checkpoint, expected);
    targets_push(&mut checkpoint, &next).unwrap();
    assert_eq!(checkpoint, source);
}

/// An observed Mode 3/A code, age 0, on a plain target.
fn with_code(code: u16) -> Target {
    let mut t = plain(ORD.0, ORD.1);
    t.ident = code;
    t.ident_age_s = 0;
    t.ident_state = IDENT_OBSERVED;
    t
}

/// Draws one target at the given block detail through the regional policy.
fn draw_detail(t: &Target, detail: TrafficBlockDetail) -> (DisplayList, TrafficStats) {
    let p = proj();
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, t).unwrap();
    let policy = [TrafficBlockPolicy {
        address: t.addr,
        detail,
        flight_callsign: matches!(detail, TrafficBlockDetail::Full).then(|| callsign("UAL1")),
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }];
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let st = build_traffic_with_policy(&mut l, &p, &oa_geo::wgs84(), &set, &PLAIN, Some(&policy))
        .unwrap();
    (l, st)
}

fn emergency_rows(l: &DisplayList) -> Vec<(String, (i32, i32), u8)> {
    (0..l.texts.x.len())
        .filter(|&i| l.texts.layer[i] == LAYER_EMERGENCY)
        .map(|i| {
            let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
            (
                l.text[s..s + n].to_string(),
                (l.texts.x[i], l.texts.y[i]),
                l.texts.colour[i],
            )
        })
        .collect()
}

// REQ: OA-DSP-084
#[test]
fn emergency_codes_show_their_word_in_the_alert_colour_at_every_detail_level() {
    // The three codes are octal 7500, 7600 and 7700 and show HIJK, RDOF and EMRG. A target at the
    // projection centre has its symbol at the centre; the word is 14 px left of it and 5 px up
    // (right-aligned, 1/16 px units), the block's first row 14 px right and 30 px up.
    let alt_target = |code| {
        let mut t = with_code(code);
        t.alt_ft = 12_000;
        t
    };
    for (code, word) in [
        (0o7500, "HIJK"),
        (0o7600, "RDOF"),
        (0o7700, "EMRG"),
        (0o7400, "LLNK"),
    ] {
        for (detail, t) in [
            (TrafficBlockDetail::Full, with_code(code)),
            (TrafficBlockDetail::AltitudeOnly, alt_target(code)),
            (TrafficBlockDetail::SymbolOnly, with_code(code)),
        ] {
            let (l, st) = draw_detail(&t, detail);
            let rows = emergency_rows(&l);
            assert_eq!(rows.len(), 1, "{word} {detail:?}");
            let (text, at, colour) = &rows[0];
            assert_eq!(text, word);
            assert_eq!(*colour, pal::ALERT);
            assert_eq!(
                l.texts.align[l
                    .texts
                    .layer
                    .iter()
                    .position(|&y| y == LAYER_EMERGENCY)
                    .unwrap()],
                ALIGN_RIGHT
            );
            let centre = (at.0 + 14 * 16, at.1 + 5 * 16);
            // The block text, when there is one, is anchored to the same centre.
            if let Some((_, block_at, _)) =
                texts_of(&l).into_iter().find(|(_, _, c)| *c == pal::TARGET)
            {
                assert_eq!(block_at, (centre.0 + 14 * 16, centre.1 - 30 * 16));
            }
            assert_eq!(st.emergency_tracks, 1);
        }
    }
}

// REQ: OA-DSP-084
#[test]
fn symbol_only_emergency_adds_exactly_one_line_holding_only_the_word() {
    // A symbol-only target without a code has no text; with 7700 it has one row, the word.
    let (plain_list, plain_stats) =
        draw_detail(&plain(ORD.0, ORD.1), TrafficBlockDetail::SymbolOnly);
    assert!(texts_of(&plain_list).is_empty());
    assert_eq!(plain_stats.emergency_tracks, 0);
    let (l, st) = draw_detail(&with_code(0o7700), TrafficBlockDetail::SymbolOnly);
    let texts = texts_of(&l);
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0, "EMRG");
    assert_eq!(st.symbol_only_targets, 1);
    assert_eq!(st.emergency_tracks, 1);
}

// REQ: OA-DSP-084
#[test]
fn codes_one_step_either_side_of_each_emergency_code_show_no_word() {
    // Octal neighbours of 7500, 7600 and 7700 (one below, one above) are ordinary codes.
    for code in [
        0o7377, 0o7401, 0o7477, 0o7501, 0o7577, 0o7601, 0o7677, 0o7701, 0o7777, 0o0000, 0o1200,
    ] {
        let (l, st) = draw(&[with_code(code)], &PLAIN);
        assert!(emergency_rows(&l).is_empty(), "{code:o}");
        assert_eq!(st.emergency_tracks, 0, "{code:o}");
    }
    // The decimal digits 7500 read as a number (7500 = 0o16514) exceed 0o7777: refused, not drawn.
    let mut set = targets_new(1).unwrap();
    assert!(targets_push(&mut set, &with_code(7500)).is_err());
    assert!(targets_push(&mut set, &with_code(0o7777)).is_ok());
}

// REQ: OA-DSP-084
#[test]
fn a_code_that_is_not_observed_never_shows_an_emergency_word() {
    // Unknown and conflicting identity carry NO_IDENT, so there is no code to read.
    let mut conflict = plain(ORD.0, ORD.1);
    conflict.ident_state = IDENT_CONFLICT;
    let (l, st) = draw(&[plain(ORD.0, ORD.1), conflict], &PLAIN);
    assert!(emergency_rows(&l).is_empty());
    assert_eq!(st.emergency_tracks, 0);
    // An unobserved state holding an emergency code is refused as malformed, not drawn.
    let mut bad = with_code(0o7700);
    bad.ident_state = IDENT_UNKNOWN;
    let mut set = targets_new(1).unwrap();
    assert!(targets_push(&mut set, &bad).is_err());
}

// REQ: OA-DSP-084
#[test]
fn emergency_tracks_counts_every_emergency_target_including_off_screen_ones() {
    // Three emergency targets (one of each code), one off the map area, and two ordinary ones:
    // the count is 3, the drawn count 4, the off-screen count 1, and only 2 words are drawn.
    let mut t1 = with_code(0o7500);
    t1.addr = 1;
    let mut t2 = with_code(0o7600);
    t2.addr = 2;
    let mut t3 = with_code(0o7700);
    t3.addr = 3;
    t3.lon_e7 = ORD.1 + 900_000_000; // 90 degrees east: far off the 20 NM view
    let mut t4 = with_code(0o1200);
    t4.addr = 4;
    let mut t5 = plain(ORD.0, ORD.1);
    t5.addr = 5;
    let (l, st) = draw(&[t1, t2, t3, t4, t5], &PLAIN);
    assert_eq!(st.emergency_tracks, 3);
    assert_eq!(st.off_screen, 1);
    assert_eq!(st.drawn, 4);
    assert_eq!(emergency_rows(&l).len(), 2);
}

// REQ: OA-DSP-084
#[test]
fn a_non_emergency_code_changes_no_block_text() {
    // 1200 shows only on the Full block's existing Mode A line; no word is added anywhere.
    let (l, _) = draw_detail(&with_code(0o1200), TrafficBlockDetail::Full);
    let texts = texts_of(&l);
    assert!(texts.iter().any(|(t, _, _)| t == "MODE A 1200 AGE 0s"));
    assert!(emergency_rows(&l).is_empty());
    let (l, _) = draw_detail(&with_code(0o1200), TrafficBlockDetail::SymbolOnly);
    assert!(texts_of(&l).is_empty());
}

// REQ: OA-DSP-084
#[test]
fn traffic_capacity_holds_the_emergency_word_row_for_every_target() {
    // n targets need n * (1 alert tag row + 5 block rows + 1 emergency row) + 2 notices text rows:
    // 3 * 7 + 2 = 23 (17 before the alert tag row and the ID row).
    let caps = traffic_caps(3, &PLAIN).unwrap();
    assert_eq!(caps.texts, 23);
    // Three emergency targets in a full-capacity set all draw their word and none is clipped.
    let ts: Vec<Target> = [0o7500, 0o7600, 0o7700]
        .iter()
        .zip(1u32..)
        .map(|(&c, a)| {
            let mut t = with_code(c);
            t.addr = a;
            t.callsign = callsign("N1");
            t.alt_ft = 5_000;
            t.gs_dkt = 1_000;
            t.flags = T_COAST | T_UNCERTAIN | T_RADAR_DISAGREES;
            t.r95_m = f32::NAN;
            t.reacq_age_s = 1;
            t
        })
        .collect();
    let (l, st) = draw(&ts, &PLAIN);
    assert_eq!(emergency_rows(&l).len(), 3);
    assert_eq!(st.text_clipped, 0);
    assert_eq!(st.emergency_tracks, 3);
}

// REQ: OA-DSP-084
#[test]
fn a_conflict_that_includes_an_emergency_code_still_shows_its_word_with_a_question_mark() {
    // Derivation: a same-time conflict has no single code, so the state is IDENT_CONFLICT; the
    // target carries the emergency code among the conflicting ones in `ident`. The word is the
    // emergency word plus `?`, in the alert colour, and counts in emergency_tracks. A conflict of
    // ordinary codes (ident NO_IDENT) shows no word and does not count.
    for (code, word) in [
        (0o7500, "HIJK?"),
        (0o7600, "RDOF?"),
        (0o7700, "EMRG?"),
        (0o7400, "LLNK?"),
    ] {
        let mut t = plain(ORD.0, ORD.1);
        t.ident = code;
        t.ident_state = IDENT_CONFLICT;
        for detail in [
            TrafficBlockDetail::Full,
            TrafficBlockDetail::AltitudeOnly,
            TrafficBlockDetail::SymbolOnly,
        ] {
            if detail == TrafficBlockDetail::AltitudeOnly {
                t.alt_ft = 12_000;
            } else {
                t.alt_ft = NO_ALT;
            }
            let (l, st) = draw_detail(&t, detail);
            let rows = emergency_rows(&l);
            assert_eq!(rows.len(), 1, "{word} {detail:?}");
            assert_eq!((rows[0].0.as_str(), rows[0].2), (word, pal::ALERT));
            assert_eq!(st.emergency_tracks, 1);
        }
        let (l, _) = draw(&[t], &PLAIN);
        assert!(texts_of(&l).iter().any(|(s, _, _)| s == "MODE A CONFLICT"));
    }
    let mut ordinary = plain(ORD.0, ORD.1);
    ordinary.ident_state = IDENT_CONFLICT;
    let (l, st) = draw(&[ordinary], &PLAIN);
    assert!(emergency_rows(&l).is_empty());
    assert_eq!(st.emergency_tracks, 0);
    // An ordinary code (7501 is one above 7500) in a conflict is not a valid target.
    let mut set = targets_new(2).unwrap();
    for code in [0o7501, 0o7477, 0o1200] {
        let mut bad = plain(ORD.0, ORD.1);
        bad.ident = code;
        bad.ident_state = IDENT_CONFLICT;
        assert!(targets_push(&mut set, &bad).is_err(), "{code:o}");
    }
}

/// Draws `target` alone with a block policy of `detail` and `ground`.
fn draw_with_policy(
    target: Target,
    detail: TrafficBlockDetail,
    ground: TrafficGround,
) -> (DisplayList, TrafficStats) {
    draw_with_doubt(target, detail, ground, false)
}

/// As [`draw_with_policy`], with the policy's flight plan doubt.
fn draw_with_doubt(
    target: Target,
    detail: TrafficBlockDetail,
    ground: TrafficGround,
    flight_plan_in_doubt: bool,
) -> (DisplayList, TrafficStats) {
    draw_with_claims(target, detail, ground, flight_plan_in_doubt, 0)
}

/// As [`draw_with_doubt`], with the policy's identity claims.
fn draw_with_claims(
    target: Target,
    detail: TrafficBlockDetail,
    ground: TrafficGround,
    flight_plan_in_doubt: bool,
    identity_claims: u8,
) -> (DisplayList, TrafficStats) {
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &target).unwrap();
    let policy = [TrafficBlockPolicy {
        address: target.addr,
        detail,
        flight_callsign: (detail == TrafficBlockDetail::Full).then(|| callsign("UAL1")),
        ground,
        flight_plan_in_doubt,
        identity_claims,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }];
    let mut list = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let stats = build_traffic_with_policy(
        &mut list,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        Some(&policy),
    )
    .unwrap();
    (list, stats)
}

/// The block texts of a drawn target, top to bottom.
fn block_lines(l: &DisplayList) -> Vec<String> {
    texts_of(l).into_iter().map(|(text, _, _)| text).collect()
}

fn trend(vrate: i16) -> String {
    let mut b = text_new();
    trend_text(&mut b, vrate);
    text_str(&b).to_string()
}

/// A target with an altitude and a known level rate, for the block level tests: a known 95%
/// radius so that `R95?` never joins the tags.
fn measured(addr: u32) -> Target {
    let mut t = plain(ORD.0, ORD.1);
    t.addr = addr;
    t.alt_ft = 27_000;
    t.r95_m = 500.0;
    t
}

// An altitude is shown in hundreds of feet (`alt_text`), rounded toward lower altitude, so the
// shown value is never above the measured one.
// 4 949 ft = 49.49 hundred -> 049; 4 950 ft = 49.5 hundred -> 049 (half-up would give 050);
// 5 000 ft = 50 hundred exactly -> 050.
// REQ: OA-DSP-087
#[test]
fn altitude_is_never_rounded_up() {
    assert_eq!(alt(4_949), "049");
    assert_eq!(alt(4_950), "049");
    assert_eq!(alt(5_000), "050");
    // The shown hundreds, read back as feet, never exceed the measured feet: from -9 900 ft
    // (shown -99) to 99 999 ft (shown 999), every foot.
    for ft in -9_900..=99_999 {
        let shown = alt(ft);
        let hundreds: i32 = shown.parse().unwrap();
        assert!(hundreds * 100 <= ft, "{ft} ft is shown as {shown}");
        assert!(ft - hundreds * 100 < 100, "{ft} ft is shown as {shown}");
    }
}

// The trend is an up arrow from +500 ft/min, a down arrow from -500, nothing between them, and
// `?` for an unknown rate; `NO_VRATE` is never read as level.
// -501 and -500 are at or below -500: down. -499, 499: between: nothing. 500 and 501 are at or
// above +500: up. The arrows are the font's U+2191 and U+2193.
// REQ: OA-DSP-086
#[test]
fn the_vertical_trend_changes_exactly_at_five_hundred_feet_a_minute() {
    let (up, down) = ("\u{2191}", "\u{2193}");
    assert_eq!(trend(-501), down);
    assert_eq!(trend(-500), down);
    assert_eq!(trend(-499), "");
    assert_eq!(trend(0), "");
    assert_eq!(trend(499), "");
    assert_eq!(trend(500), up);
    assert_eq!(trend(501), up);
    assert_eq!(trend(i16::MAX), up);
    assert_eq!(trend(-i16::MAX), down);
    assert_eq!(trend(NO_VRATE), "?");
}

// The trend follows the altitude on the altitude row of a full block and of an altitude-only
// block: 35 000 ft is 350 hundred, 4 200 (0.1 kt) is 42 kt over ten.
// REQ: OA-DSP-086
#[test]
fn the_trend_follows_the_altitude_on_the_block() {
    let mut t = measured(1);
    t.alt_ft = 35_000;
    t.gs_dkt = 4_200;
    for (vrate, shown) in [
        (1_500, "350\u{2191}"),
        (-1_500, "350\u{2193}"),
        (0, "350"),
        (NO_VRATE, "350?"),
    ] {
        t.vrate_fpm = vrate;
        let (l, _) = draw_with_policy(t, TrafficBlockDetail::Full, TrafficGround::Airborne);
        assert_eq!(
            block_lines(&l),
            ["UAL1", shown, &format!("{} 420", cid(1))],
            "{vrate}"
        );
    }
    t.vrate_fpm = -700;
    let (l, _) = draw_with_policy(t, TrafficBlockDetail::AltitudeOnly, TrafficGround::Airborne);
    assert_eq!(block_lines(&l), ["350\u{2193}"]);
    // No altitude and no rate: the symbol-only block has no altitude row to carry a trend.
    t.alt_ft = NO_ALT;
    t.vrate_fpm = NO_VRATE;
    let (l, _) = draw_with_policy(t, TrafficBlockDetail::SymbolOnly, TrafficGround::Airborne);
    assert!(block_lines(&l).is_empty());
}

// The nine tags a controller reads as doubt about the track, each with the flag that raises it.
// The expected tag lines are the tags themselves: with a known radius and no reacquisition,
// `tags_text` writes exactly one word for one flag.
const DOUBT_TAGS: [(u16, &str); 9] = [
    (T_COAST, "CST"),
    (T_UNCERTAIN, "UNC"),
    (T_RADAR_DISAGREES, "RADAR?"),
    (T_MOVE_UNCONFIRMED, "MOV?"),
    (T_IDENTITY_UNCONFIRMED, "ID?"),
    (T_TWO_AIRCRAFT, "2AC?"),
    (T_LOW_QUALITY, "LQ"),
    (T_ON_GROUND, "GND"),
    (T_GROUND_UNKNOWN, "GND?"),
];

// Every doubt flag is on the block at every level: its own word on the tag line of a full block,
// an altitude-only block, and the one-line block of a symbol-only target (which has no altitude
// row at all). The callsign conflict is about a callsign only the full block shows.
// REQ: OA-DSP-085
#[test]
fn every_doubt_flag_is_shown_at_every_block_level() {
    for (flag, tag) in DOUBT_TAGS {
        let mut t = measured(1);
        t.flags = flag;
        let (l, _) = draw_with_policy(t, TrafficBlockDetail::Full, TrafficGround::NotReported);
        // The speed is unknown (`---`) on this target.
        assert_eq!(
            block_lines(&l),
            ["UAL1", "270", tag, &format!("{} ---", cid(1))],
            "full {tag}"
        );
        let (l, _) = draw_with_policy(
            t,
            TrafficBlockDetail::AltitudeOnly,
            TrafficGround::NotReported,
        );
        assert_eq!(block_lines(&l), ["270", tag], "altitude-only {tag}");
        t.alt_ft = NO_ALT;
        t.vrate_fpm = NO_VRATE;
        let (l, _) = draw_with_policy(
            t,
            TrafficBlockDetail::SymbolOnly,
            TrafficGround::NotReported,
        );
        assert_eq!(block_lines(&l), [tag], "symbol-only {tag}");
    }
    // All nine at once, in the order of `tags_text`.
    let all = DOUBT_TAGS.iter().fold(0, |flags, (flag, _)| flags | flag);
    let line = "CST UNC RADAR? MOV? ID? 2AC? LQ GND GND?";
    let mut t = measured(1);
    t.flags = all;
    let (l, _) = draw_with_policy(
        t,
        TrafficBlockDetail::AltitudeOnly,
        TrafficGround::NotReported,
    );
    assert_eq!(block_lines(&l), ["270", line]);
    t.alt_ft = NO_ALT;
    let (l, _) = draw_with_policy(
        t,
        TrafficBlockDetail::SymbolOnly,
        TrafficGround::NotReported,
    );
    assert_eq!(block_lines(&l), [line]);
    // The callsign conflict is a full-block tag only: it names a callsign the short blocks do
    // not show, so it is not on their line and does not make a symbol-only block.
    let mut t = measured(1);
    t.flags = T_CS_CONFLICT;
    let (l, _) = draw_with_policy(t, TrafficBlockDetail::Full, TrafficGround::NotReported);
    assert_eq!(
        block_lines(&l), // No callsign is shown, so the address (1) is: six hex digits.
        ["000001", "270", "CS?", &format!("{} ---", cid(1))]
    );
    let (l, _) = draw_with_policy(
        t,
        TrafficBlockDetail::AltitudeOnly,
        TrafficGround::NotReported,
    );
    assert_eq!(block_lines(&l), ["270"]);
}

// A symbol-only target with no doubt has no block (as before); a reacquired one has none either,
// because the reacquired mark is a ring drawn at the symbol.
// REQ: OA-DSP-085
#[test]
fn a_symbol_only_target_without_a_doubt_has_no_block() {
    let mut t = measured(1);
    t.alt_ft = NO_ALT;
    t.vrate_fpm = NO_VRATE;
    t.reacq_age_s = 0;
    let (l, st) = draw_with_policy(t, TrafficBlockDetail::SymbolOnly, TrafficGround::Airborne);
    assert!(block_lines(&l).is_empty());
    assert_eq!((st.drawn, st.symbol_only_targets, st.reacquired), (1, 1, 1));
}

// An uncertain target whose radius is unknown also says `R95?` on the short line (it draws no
// circle), after `UNC`.
// REQ: OA-DSP-085
#[test]
fn the_short_line_carries_r95_unknown_for_an_uncertain_target() {
    let mut t = measured(1);
    t.flags = T_UNCERTAIN;
    t.r95_m = f32::NAN;
    let (l, st) = draw_with_policy(
        t,
        TrafficBlockDetail::AltitudeOnly,
        TrafficGround::NotReported,
    );
    assert_eq!(block_lines(&l), ["270", "UNC R95?"]);
    assert_eq!(st.r95_unknown, 1);
}

// The ground tags come from the policy's ground state when it has one: on the ground `GND`,
// unknown `GND?`, airborne none, and a policy that carries no ground state leaves the target's own
// bits alone. A policy state replaces the target's own ground bits, never adds to them.
// REQ: OA-DSP-088
#[test]
fn the_ground_state_is_shown_as_gnd_or_gnd_unknown() {
    let t = measured(1);
    for (ground, own, shown) in [
        (TrafficGround::OnGround, 0, "GND"),
        (TrafficGround::Unknown, 0, "GND?"),
        (TrafficGround::OnGround, T_GROUND_UNKNOWN, "GND"),
        (TrafficGround::Unknown, T_ON_GROUND, "GND?"),
        (TrafficGround::NotReported, T_ON_GROUND, "GND"),
        (TrafficGround::NotReported, T_GROUND_UNKNOWN, "GND?"),
    ] {
        let mut t = t;
        t.flags = own;
        for detail in [TrafficBlockDetail::Full, TrafficBlockDetail::AltitudeOnly] {
            let (l, _) = draw_with_policy(t, detail, ground);
            // The tag row follows the altitude: the third row of a full block, the second of the
            // altitude-only one.
            let at = if detail == TrafficBlockDetail::Full {
                2
            } else {
                1
            };
            assert_eq!(block_lines(&l).get(at).map(String::as_str), Some(shown));
        }
    }
    for (ground, own) in [
        (TrafficGround::Airborne, 0),
        (TrafficGround::Airborne, T_ON_GROUND | T_GROUND_UNKNOWN),
        (TrafficGround::NotReported, 0),
    ] {
        let mut t = t;
        t.flags = own;
        let (l, _) = draw_with_policy(t, TrafficBlockDetail::AltitudeOnly, ground);
        assert_eq!(block_lines(&l), ["270"], "{ground:?} {own}");
    }
    // Without a policy the target's own bits are all there is.
    let mut t = t;
    t.flags = T_ON_GROUND;
    let texts = texts_of(&draw(&[t], &PLAIN).0);
    assert!(texts.iter().any(|(text, _, _)| text == "GND"));
}

// `effective_flags` is the one place the policy's ground replaces the target's: every other
// bit passes through untouched.
// REQ: OA-DSP-088
#[test]
fn effective_flags_replace_only_the_ground_bits() {
    let others = T_COAST | T_UNCERTAIN | T_CS_CONFLICT | T_RADAR_DISAGREES | T_LOW_QUALITY;
    let own = others | T_ON_GROUND | T_GROUND_UNKNOWN;
    assert_eq!(effective_flags(own, TrafficGround::NotReported), own);
    assert_eq!(effective_flags(own, TrafficGround::Airborne), others);
    assert_eq!(
        effective_flags(own, TrafficGround::OnGround),
        others | T_ON_GROUND
    );
    assert_eq!(
        effective_flags(own, TrafficGround::Unknown),
        others | T_GROUND_UNKNOWN
    );
    // From no ground bit at all, and from only the other ground bit.
    assert_eq!(
        effective_flags(others, TrafficGround::OnGround),
        others | T_ON_GROUND
    );
    assert_eq!(
        effective_flags(others, TrafficGround::Unknown),
        others | T_GROUND_UNKNOWN
    );
    assert_eq!(
        effective_flags(others | T_GROUND_UNKNOWN, TrafficGround::OnGround),
        others | T_ON_GROUND
    );
    assert_eq!(
        effective_flags(others | T_ON_GROUND, TrafficGround::Unknown),
        others | T_GROUND_UNKNOWN
    );
    assert_eq!(effective_flags(others, TrafficGround::Airborne), others);
    // Airborne clears exactly the two ground bits: the bits 128 and 256.
    assert_eq!(T_ON_GROUND | T_GROUND_UNKNOWN, 0b1_1000_0000);
    assert_eq!(effective_flags(0b1_1000_0000, TrafficGround::Airborne), 0);
    assert_eq!(
        effective_flags(0xFFFF, TrafficGround::Airborne),
        0b1111_1110_0111_1111
    );
}

// A full block keeps its tag line right after the altitude, before line 3 and the Mode A line, so a
// placer that shortens the block can keep the callsign, the altitude and the tags and drop the
// rest without moving a tag: callsign, altitude, tags, CID and speed, Mode A.
// REQ: OA-DSP-085
#[test]
fn a_full_block_puts_the_tags_before_the_mode_a_line() {
    let mut t = measured(1);
    t.flags = T_LOW_QUALITY;
    t.ident = 0o1200;
    t.ident_age_s = 3;
    t.ident_state = IDENT_OBSERVED;
    let (l, _) = draw_with_policy(t, TrafficBlockDetail::Full, TrafficGround::Airborne);
    assert_eq!(
        block_lines(&l),
        [
            "UAL1",
            "270",
            "LQ",
            &format!("{} ---", cid(1)),
            "MODE A 1200 AGE 3s"
        ]
    );
}

// The tag words are the words of `tags_text` and nothing else makes a tag line: the placer finds
// the tag row of a drawn block by this test.
// REQ: OA-DSP-085
#[test]
fn a_tag_line_is_only_tags() {
    assert!(is_tag_line("CST"));
    assert!(is_tag_line(
        "CST UNC CS? RADAR? MOV? ID? FP? LQ GND R95? REACQ"
    ));
    assert!(is_tag_line("FP?"));
    assert!(is_tag_line("GND?"));
    assert!(!is_tag_line(""));
    assert!(!is_tag_line("CST  UNC"));
    assert!(!is_tag_line("CST UNCX"));
    assert!(!is_tag_line("270"));
    assert!(!is_tag_line("MODE A 1200 AGE 3s"));
    assert!(!is_tag_line("UAL1"));
    // Every tag `tags_text` can write is one the test accepts.
    let all = T_COAST
        | T_UNCERTAIN
        | T_CS_CONFLICT
        | T_RADAR_DISAGREES
        | T_MOVE_UNCONFIRMED
        | T_IDENTITY_UNCONFIRMED
        | T_TWO_AIRCRAFT
        | T_LOW_QUALITY
        | T_ON_GROUND
        | T_GROUND_UNKNOWN;
    assert!(is_tag_line(&tags(all | T_FLIGHT_PLAN_DOUBT, true, true)));
    assert_eq!(
        tags(all | T_FLIGHT_PLAN_DOUBT, true, true),
        "CST UNC CS? RADAR? MOV? ID? 2AC? FP? LQ GND GND? R95? REACQ"
    );
    // Without the flight plan bit the line is as it was, with the new tag.
    assert_eq!(
        tags(all, true, true),
        "CST UNC CS? RADAR? MOV? ID? 2AC? LQ GND GND? R95? REACQ"
    );
    assert!(is_tag_line("2AC?") && !is_tag_line("2AC") && !is_tag_line("2AC? 2AC?x"));
}

// The longest tag line is line 3 of a full block with every tag: `FP?` joins the order right after
// `ID?` (and `2AC?` joins right after `ID?`). `GND` and `GND?` never show together (a policy
// replaces both ground bits with one), so the maximum is 55 bytes: the 51 of the other tags and
// ` FP?`. The text allowance per target (129 bytes) holds it: 8 + 11 + 55 + 27 = 101.
// REQ: OA-DSP-085
// REQ: OA-DSP-098
#[test]
fn the_longest_tag_line_is_fifty_five_bytes() {
    let every = T_COAST
        | T_UNCERTAIN
        | T_CS_CONFLICT
        | T_RADAR_DISAGREES
        | T_MOVE_UNCONFIRMED
        | T_IDENTITY_UNCONFIRMED
        | T_TWO_AIRCRAFT
        | T_FLIGHT_PLAN_DOUBT
        | T_LOW_QUALITY
        | T_GROUND_UNKNOWN;
    let line = tags(every, true, true);
    assert_eq!(line.len(), 55, "{line}");
    assert_eq!(tags(every & !T_FLIGHT_PLAN_DOUBT, true, true).len(), 51);
    // A full block carrying it is drawn whole: no text is clipped.
    let mut t = measured(1);
    t.flags = every & !T_FLIGHT_PLAN_DOUBT;
    t.r95_m = f32::NAN;
    t.reacq_age_s = 0;
    let (l, st) = draw_with_doubt(
        t,
        TrafficBlockDetail::Full,
        TrafficGround::NotReported,
        true,
    );
    assert_eq!(st.text_clipped, 0);
    assert!(block_lines(&l).iter().any(|row| row.len() == 55));
}

// `policy_flags` is `effective_flags` and the doubt bit, set whether or not it already is.
// REQ: OA-DSP-085
// REQ: OA-DSP-098
#[test]
fn policy_flags_add_only_the_doubt_bit() {
    let policy = |ground, flight_plan_in_doubt| TrafficBlockPolicy {
        address: 1,
        detail: TrafficBlockDetail::Full,
        flight_callsign: None,
        ground,
        flight_plan_in_doubt,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    };
    let own = T_COAST | T_ON_GROUND;
    for ground in [
        TrafficGround::NotReported,
        TrafficGround::Airborne,
        TrafficGround::OnGround,
        TrafficGround::Unknown,
    ] {
        let shown = effective_flags(own, ground);
        assert_eq!(policy_flags(own, &policy(ground, false)), shown);
        assert_eq!(
            policy_flags(own, &policy(ground, true)),
            shown | T_FLIGHT_PLAN_DOUBT
        );
        assert_eq!(
            policy_flags(own | T_FLIGHT_PLAN_DOUBT, &policy(ground, true)),
            shown | T_FLIGHT_PLAN_DOUBT
        );
    }
}

// `FP?` comes from the block policy: after `ID?` and before `LQ` at every block level, and a
// target that carries its bit itself is refused, so a data source cannot raise it.
// REQ: OA-DSP-085
// REQ: OA-DSP-098
#[test]
fn the_policy_raises_fp_at_every_block_level() {
    let mut t = measured(1);
    t.flags = T_IDENTITY_UNCONFIRMED | T_LOW_QUALITY;
    let (l, _) = draw_with_doubt(
        t,
        TrafficBlockDetail::Full,
        TrafficGround::NotReported,
        true,
    );
    assert_eq!(
        block_lines(&l),
        ["UAL1", "270", "ID? FP? LQ", &format!("{} ---", cid(1))]
    );
    let (l, _) = draw_with_doubt(
        t,
        TrafficBlockDetail::AltitudeOnly,
        TrafficGround::NotReported,
        true,
    );
    assert_eq!(block_lines(&l), ["270", "ID? FP? LQ"]);
    t.flags = 0;
    t.alt_ft = NO_ALT;
    t.vrate_fpm = NO_VRATE;
    let (l, _) = draw_with_doubt(
        t,
        TrafficBlockDetail::SymbolOnly,
        TrafficGround::NotReported,
        true,
    );
    assert_eq!(block_lines(&l), ["FP?"]);
    // Without the doubt there is no tag, and a symbol-only block has no block.
    let (l, _) = draw_with_doubt(
        t,
        TrafficBlockDetail::SymbolOnly,
        TrafficGround::NotReported,
        false,
    );
    assert!(block_lines(&l).is_empty());
    // The target's own flags are a wire format of nine bits: the tag bit is not one of them.
    let mut set = targets_new(1).unwrap();
    let mut bad = measured(1);
    bad.flags = T_FLIGHT_PLAN_DOUBT;
    assert!(targets_push(&mut set, &bad).is_err());
}

// `ADR?` and `CS2?` come from the block policy's identity claims (OA-TRK-448): after the tags of the
// flags (and `FP?`) and before the point-out tag, at every block level, one word each, in that order,
// and nothing when the claims are zero. The target's flags keep their sixteen bits.
// Derivation: a full block with `ID? LQ` shows `ID? LQ ADR?` with the address claim, `ID? LQ CS2?`
// with the callsign claim and `ID? LQ ADR? CS2?` with both; an altitude-only block shows the same
// row; a symbol-only block with no flag shows just the claims, and nothing without them.
// REQ: OA-DSP-173
#[test]
fn the_policy_raises_adr_and_cs2_at_every_block_level_after_the_flag_tags() {
    let mut t = measured(1);
    t.flags = T_IDENTITY_UNCONFIRMED | T_LOW_QUALITY;
    let ground = TrafficGround::NotReported;
    for (claims, row) in [
        (0, "ID? LQ"),
        (CLAIM_ADDRESS, "ID? LQ ADR?"),
        (CLAIM_CALLSIGN, "ID? LQ CS2?"),
        (CLAIM_ADDRESS | CLAIM_CALLSIGN, "ID? LQ ADR? CS2?"),
    ] {
        let (l, _) = draw_with_claims(t, TrafficBlockDetail::Full, ground, false, claims);
        assert_eq!(block_lines(&l)[2], row, "full {claims}");
        let (l, _) = draw_with_claims(t, TrafficBlockDetail::AltitudeOnly, ground, false, claims);
        assert_eq!(block_lines(&l)[1], row, "altitude only {claims}");
        assert!(is_tag_line(row));
    }
    t.flags = 0;
    t.alt_ft = NO_ALT;
    t.vrate_fpm = NO_VRATE;
    for (claims, row) in [
        (CLAIM_ADDRESS, "ADR?"),
        (CLAIM_CALLSIGN, "CS2?"),
        (CLAIM_ADDRESS | CLAIM_CALLSIGN, "ADR? CS2?"),
    ] {
        let (l, _) = draw_with_claims(t, TrafficBlockDetail::SymbolOnly, ground, false, claims);
        assert_eq!(block_lines(&l), [row], "symbol only {claims}");
    }
    let (l, _) = draw_with_claims(t, TrafficBlockDetail::SymbolOnly, ground, false, 0);
    assert!(block_lines(&l).is_empty());
    // A bit that is no claim draws nothing.
    let (l, _) = draw_with_claims(t, TrafficBlockDetail::SymbolOnly, ground, false, 16);
    assert!(block_lines(&l).is_empty());
    assert!(doubt_or_claim_present(0, CLAIM_ADDRESS));
    assert!(doubt_or_claim_present(0, CLAIM_CALLSIGN));
    assert!(!doubt_or_claim_present(0, 0));
    assert!(doubt_or_claim_present(T_LOW_QUALITY, 0));
}

// `POS?` comes from the same byte (OA-REG-106): after the flag tags and the claims, at every block
// level, alone on a symbol-only block, and it is a doubt tag, so a symbol-only block that has it is
// not left blockless.
// Derivation: a full block with `ID? LQ` and the doubt shows `ID? LQ POS?`; with both claims too,
// `ID? LQ ADR? CS2? POS?`; the altitude-only block the same row; the symbol-only block just `POS?`.
// REQ: OA-REG-106
#[test]
fn the_policy_raises_pos_at_every_block_level_after_the_claims() {
    let mut t = measured(1);
    t.flags = T_IDENTITY_UNCONFIRMED | T_LOW_QUALITY;
    let ground = TrafficGround::NotReported;
    for (claims, row) in [
        (MARK_POSITION_DOUBT, "ID? LQ POS?"),
        (
            CLAIM_ADDRESS | CLAIM_CALLSIGN | MARK_POSITION_DOUBT,
            "ID? LQ ADR? CS2? POS?",
        ),
    ] {
        let (l, _) = draw_with_claims(t, TrafficBlockDetail::Full, ground, false, claims);
        assert_eq!(block_lines(&l)[2], row, "full {claims}");
        let (l, _) = draw_with_claims(t, TrafficBlockDetail::AltitudeOnly, ground, false, claims);
        assert_eq!(block_lines(&l)[1], row, "altitude only {claims}");
        assert!(is_tag_line(row));
    }
    t.flags = 0;
    t.alt_ft = NO_ALT;
    t.vrate_fpm = NO_VRATE;
    let (l, _) = draw_with_claims(
        t,
        TrafficBlockDetail::SymbolOnly,
        ground,
        false,
        MARK_POSITION_DOUBT,
    );
    assert_eq!(block_lines(&l), ["POS?"]);
    assert!(doubt_or_claim_present(0, MARK_POSITION_DOUBT));
    // The mark is no flag: the policy's flags are the target's own.
    let policy = TrafficBlockPolicy {
        address: 1,
        detail: TrafficBlockDetail::Full,
        flight_callsign: None,
        ground,
        flight_plan_in_doubt: false,
        identity_claims: MARK_POSITION_DOUBT,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    };
    assert_eq!(policy_flags(T_COAST, &policy), T_COAST);
    assert_eq!(
        MARK_POSITION_DOUBT & (CLAIM_ADDRESS | CLAIM_CALLSIGN | CLAIM_CS_CHANGED),
        0
    );
}

// A callsign that changed back (`CLAIM_CS_CHANGED`) raises the callsign-conflict bit through
// `policy_flags`, so the full block shows the address and the tag `CS?`, as for two callsigns at
// one instant; nothing else changes, and the claim draws no word of its own.
// REQ: OA-DSP-173
#[test]
fn a_callsign_that_changed_back_raises_the_conflict_bit_through_the_policy() {
    let policy = |claims| TrafficBlockPolicy {
        address: 1,
        detail: TrafficBlockDetail::Full,
        flight_callsign: None,
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: claims,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    };
    assert_eq!(
        policy_flags(T_COAST, &policy(CLAIM_CS_CHANGED)),
        T_COAST | T_CS_CONFLICT
    );
    assert_eq!(policy_flags(T_COAST, &policy(0)), T_COAST);
    assert_eq!(
        policy_flags(T_COAST, &policy(CLAIM_ADDRESS | CLAIM_CALLSIGN)),
        T_COAST
    );
    let mut t = measured(1);
    t.flags = 0;
    let (l, _) = draw_with_claims(
        t,
        TrafficBlockDetail::Full,
        TrafficGround::NotReported,
        false,
        CLAIM_CS_CHANGED,
    );
    let lines = block_lines(&l);
    assert_eq!(lines[0], "000001", "{lines:?}");
    assert_eq!(lines[2], "CS?");
}

// `doubt_tags_present` is true for exactly the flags of the short line: every bit but the
// callsign conflict.
// REQ: OA-DSP-085
#[test]
fn the_short_line_is_empty_exactly_when_no_doubt_is_active() {
    assert!(!doubt_tags_present(0));
    assert!(!doubt_tags_present(T_CS_CONFLICT));
    assert!(doubt_tags_present(T_FLIGHT_PLAN_DOUBT));
    for (flag, _) in DOUBT_TAGS {
        assert!(doubt_tags_present(flag));
        assert!(doubt_tags_present(flag | T_CS_CONFLICT));
        let mut b = text_new();
        doubt_tags_text(&mut b, flag, 0, false);
        assert!(!text_str(&b).is_empty());
    }
    let mut b = text_new();
    doubt_tags_text(&mut b, T_CS_CONFLICT, 0, false);
    assert_eq!(text_str(&b), "");
}

// The flags a target may carry are the nine of this module (bits 1 to 256), the two
// measurement-age flags and the two-aircraft flag; the other bits above them are refused.
// REQ: OA-DSP-085
#[test]
fn every_doubt_flag_is_accepted_and_an_unknown_bit_is_refused() {
    let mut set = targets_new(16).unwrap();
    for (flag, _) in DOUBT_TAGS {
        let mut t = plain(ORD.0, ORD.1);
        t.flags = flag;
        assert!(targets_push(&mut set, &t).is_ok(), "{flag}");
    }
    let mut t = plain(ORD.0, ORD.1);
    t.flags = T_CS_CONFLICT;
    assert!(targets_push(&mut set, &t).is_ok());
    // Bit 9 (`FP?`) and 13 (`DUP`) are not a target's own; bits 10 and 11 are the measurement-age
    // flags, bit 12 the conflict-alert inhibit and bit 14 the two-aircraft flag.
    for bit in [9, 13, 15] {
        t.flags = 1 << bit;
        assert!(targets_push(&mut set, &t).is_err(), "bit {bit}");
    }
    for flag in [T_MEASUREMENT_OLD, T_MEASUREMENT_AGE_UNKNOWN] {
        t.flags = flag;
        t.meas_age_s = MEAS_OLD_S;
        assert!(targets_push(&mut set, &t).is_ok(), "{flag}");
    }
}

// The dashed outline of a target whose block could not be placed: the dashed ring of the alert
// markers, radius 9 px (the symbol's own footprint, UNPLACED_MARK_HALF), in the target colour.
// Expected, for the centre (cx, cy) in 1/16 px and r = 144: chord k runs from the point at angle
// 30 k degrees to the point at 30 k + 15 degrees (every other 15 degree arc, 12 chords), each point
// (cx + r cos / 1024, cy + r sin / 1024) with cos and sin scaled to 1024 and rounded, the division
// truncating toward zero.
// REQ: OA-DSP-085
#[test]
fn an_unplaced_mark_is_a_dashed_ring_the_size_of_the_symbol_footprint() {
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let centre = (100 * 16, 200 * 16);
    push_unplaced_mark(&mut l, centre).unwrap();
    assert_eq!(UNPLACED_MARK_HALF, 9);
    assert_eq!(UNPLACED_MARK_LINES, 12);
    assert_eq!(l.lines.x0.len(), 12);
    let at = |arcs: usize| {
        let a = (arcs as f64 * 15.0).to_radians();
        let scaled = |v: f64| (1024.0 * v).round() as i32;
        (
            centre.0 + 144 * scaled(a.cos()) / 1024,
            centre.1 + 144 * scaled(a.sin()) / 1024,
        )
    };
    for k in 0..12 {
        let (p, q) = (at(2 * k), at(2 * k + 1));
        assert_eq!(
            (l.lines.x0[k], l.lines.y0[k], l.lines.x1[k], l.lines.y1[k]),
            (p.0, p.1, q.0, q.1),
            "dash {k}"
        );
    }
    // Every dash is drawn in the target colour, inside the symbol footprint (9 up/left, 10 down/right).
    assert!(l.lines.colour.iter().all(|&c| c == pal::TARGET));
    for i in 0..12 {
        for (x, y) in [
            (l.lines.x0[i], l.lines.y0[i]),
            (l.lines.x1[i], l.lines.y1[i]),
        ] {
            assert!((centre.0 - 144..=centre.0 + 160).contains(&x));
            assert!((centre.1 - 144..=centre.1 + 160).contains(&y));
        }
    }
    // Line room per target: the leader (1), the diamond (4), the X (2) and the source tick (1) are
    // 9 with the spare the original sizing kept, and the 12 dashes of the mark: 21 a target.
    assert_eq!(traffic_caps(1, &PLAIN).unwrap().lines, 21);
    assert_eq!(traffic_caps(3, &PLAIN).unwrap().lines, 63);
}

// The measurement-age tags: `OLD nn` right after `CST`, `99+` from 100 s, `OLD?` for an unknown
// age, at every block level; both are doubt flags.
// REQ: OA-DSP-099
#[test]
fn the_measurement_age_tags_follow_cst_and_show_at_every_block_level() {
    assert_eq!(tags_aged(T_MEASUREMENT_OLD, 30), "OLD 30");
    assert_eq!(tags_aged(T_MEASUREMENT_OLD, 99), "OLD 99");
    assert_eq!(tags_aged(T_MEASUREMENT_OLD, MEAS_AGE_99_PLUS), "OLD 99+");
    assert_eq!(tags_aged(T_MEASUREMENT_AGE_UNKNOWN, 0), "OLD?");
    assert_eq!(
        tags_aged(T_COAST | T_MEASUREMENT_OLD | T_UNCERTAIN, 41),
        "CST OLD 41 UNC"
    );
    assert!(is_tag_line("CST OLD 41 UNC"));
    assert!(is_tag_line("OLD 99+"));
    assert!(is_tag_line("OLD?"));
    assert!(!is_tag_line("OLD"));
    assert!(!is_tag_line("41"));
    assert!(!is_tag_line("UNC 41"));
    assert!(doubt_tags_present(T_MEASUREMENT_OLD));
    assert!(doubt_tags_present(T_MEASUREMENT_AGE_UNKNOWN));
    for (flags, age, tag) in [
        (T_COAST | T_MEASUREMENT_OLD, 30, "CST OLD 30"),
        (T_MEASUREMENT_OLD, MEAS_AGE_99_PLUS, "OLD 99+"),
        (T_MEASUREMENT_AGE_UNKNOWN, 0, "OLD?"),
    ] {
        let mut t = measured(1);
        t.flags = flags;
        t.meas_age_s = age;
        let (l, _) = draw_with_policy(t, TrafficBlockDetail::Full, TrafficGround::NotReported);
        assert_eq!(
            block_lines(&l),
            ["UAL1", "270", tag, &format!("{} ---", cid(1))],
            "full {tag}"
        );
        let (l, _) = draw_with_policy(
            t,
            TrafficBlockDetail::AltitudeOnly,
            TrafficGround::NotReported,
        );
        assert_eq!(block_lines(&l), ["270", tag], "altitude-only {tag}");
        t.alt_ft = NO_ALT;
        t.vrate_fpm = NO_VRATE;
        let (l, _) = draw_with_policy(
            t,
            TrafficBlockDetail::SymbolOnly,
            TrafficGround::NotReported,
        );
        assert_eq!(block_lines(&l), [tag], "symbol-only {tag}");
    }
}

// A target cannot be both old and of unknown age, nor carry an age beyond the `99+` value.
// REQ: OA-DSP-099
#[test]
fn a_contradictory_measurement_age_is_refused() {
    let mut set = targets_new(4).unwrap();
    let mut both = measured(1);
    both.flags = T_MEASUREMENT_OLD | T_MEASUREMENT_AGE_UNKNOWN;
    assert!(targets_push(&mut set, &both).is_err());
    let mut over = measured(1);
    over.flags = T_MEASUREMENT_OLD;
    over.meas_age_s = MEAS_AGE_99_PLUS + 1;
    assert!(targets_push(&mut set, &over).is_err());
    let mut ok = measured(1);
    ok.flags = T_MEASUREMENT_OLD;
    ok.meas_age_s = MEAS_AGE_99_PLUS;
    assert!(targets_push(&mut set, &ok).is_ok());
    assert_eq!(targets_columns(&set).meas_age_s, vec![MEAS_AGE_99_PLUS]);
}

fn accepted(t: &Target) -> bool {
    targets_push(&mut targets_new(4).unwrap(), t).is_ok()
}

// Each flag set is pinned bit by bit: a flag in it is recognised, one outside it is not.
// REQ: OA-DSP-099
#[test]
fn the_known_and_doubt_flag_sets_hold_exactly_their_bits() {
    let mut t = measured(1);
    // The known set: bits 0 to 8, 10, 11 and 14 (a target alone never carries 9, 12 or 13).
    let known = [
        T_COAST,
        T_UNCERTAIN,
        T_CS_CONFLICT,
        T_RADAR_DISAGREES,
        T_MOVE_UNCONFIRMED,
        T_IDENTITY_UNCONFIRMED,
        T_LOW_QUALITY,
        T_ON_GROUND,
        T_GROUND_UNKNOWN,
        T_MEASUREMENT_OLD,
        T_MEASUREMENT_AGE_UNKNOWN,
        T_CA_INHIBITED,
        T_TWO_AIRCRAFT,
    ];
    t.meas_age_s = MEAS_OLD_S;
    for bit in 0..16 {
        t.flags = 1 << bit;
        assert_eq!(accepted(&t), known.contains(&(1 << bit)), "bit {bit}");
    }
    // Every known flag at once except the contradictory pair.
    t.flags = known.iter().fold(0, |a, f| a | f) & !T_MEASUREMENT_AGE_UNKNOWN;
    assert!(accepted(&t));
    // The doubt set: every flag but the callsign conflict, the policy's `FP?` included.
    assert_eq!(DOUBT_FLAGS, 0xFFFB);
    for bit in 0..16 {
        assert_eq!(
            doubt_tags_present(1 << bit),
            (1u16 << bit) & 0xFFFB != 0,
            "bit {bit}"
        );
        assert_eq!(DOUBT_FLAGS & (1 << bit) != 0, (1u16 << bit) & 0xFFFB != 0);
    }
    let mut b = text_new();
    doubt_tags_text(&mut b, !0, MEAS_OLD_S, false);
    assert_eq!(
        text_str(&b),
        "CST OLD 30 OLD? UNC RADAR? MOV? ID? 2AC? FP? LQ GND GND? CI RCAP DUP"
    );
}

// The age word after `OLD` is whole seconds 30 to 99 or `99+`, and nothing else.
// REQ: OA-DSP-099
#[test]
fn only_a_real_old_age_follows_old_in_a_tag_line() {
    for ok in ["30", "31", "39", "40", "59", "60", "98", "99", "99+"] {
        assert!(is_tag_line(&format!("OLD {ok}")), "{ok}");
    }
    for bad in [
        "", "0", "3", "9", "00", "05", "29", "20", "100", "300", "3a", "a3", "-3", "+3", "9+",
        "99++", "98+", "30+", "99 ", "3 ",
    ] {
        assert!(!is_tag_line(&format!("OLD {bad}")), "{bad:?}");
    }
}

// A target flagged old is at least as old as the boundary and no older than `99+`; the age of
// 29 is refused, 30 accepted, 100 accepted, 101 refused. An age beyond the field is drawn `99+`.
// REQ: OA-DSP-099
#[test]
fn the_old_flag_needs_an_age_from_the_boundary_to_the_largest() {
    assert_eq!((MEAS_OLD_S, MEAS_AGE_99_PLUS), (30, 100));
    let mut t = measured(1);
    t.flags = T_MEASUREMENT_OLD;
    for (age, ok) in [
        (0, false),
        (29, false),
        (30, true),
        (31, true),
        (99, true),
        (100, true),
        (101, false),
        (u16::MAX, false),
    ] {
        t.meas_age_s = age;
        assert_eq!(accepted(&t), ok, "{age}");
    }
    assert_eq!(tags_aged(T_MEASUREMENT_OLD, u16::MAX), "OLD 99+");
    // Without the old flag the age is not looked at.
    t.flags = T_COAST;
    t.meas_age_s = 0;
    assert!(accepted(&t));
    t.flags = T_MEASUREMENT_AGE_UNKNOWN;
    assert!(accepted(&t));
}

// The rows of each target's data block, by position in the set: the first text row and the count,
// none for a target off the map, and rows in drawing order.
// REQ: OA-DSP-100
#[test]
fn block_spans_record_each_targets_own_text_rows() {
    let mut first = plain(ORD.0, ORD.1);
    first.addr = 1;
    first.callsign = callsign("AAL1");
    first.alt_ft = 35_000;
    let mut off = plain(ORD.0 + 200_000_000, ORD.1);
    off.addr = 2;
    let mut last = plain(ORD.0 + 100_000, ORD.1);
    last.addr = 3;
    last.alt_ft = 12_000;
    let rows_of = |t: Target| draw(&[t], &PLAIN).0.texts.x.len();
    let (first_rows, last_rows) = (rows_of(first), rows_of(last));
    assert!(first_rows >= 2 && last_rows >= 1);

    let mut set = targets_new(3).unwrap();
    for t in [first, off, last] {
        targets_push(&mut set, &t).unwrap();
    }
    let mut spans = block_spans_new(3);
    let mut l = list_new(traffic_caps(3, &PLAIN).unwrap()).unwrap();
    build_traffic_spans(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        None,
        &mut spans,
    )
    .unwrap();
    assert_eq!(block_span(&spans, 0), Some((0, first_rows)));
    assert_eq!(block_span(&spans, 1), None, "off the map: no block");
    assert_eq!(block_span(&spans, 2), Some((first_rows, last_rows)));
    assert_eq!(block_span(&spans, 3), None, "past the set");
    // Built again over a smaller set, nothing of the earlier frame is left.
    let mut one = targets_new(1).unwrap();
    targets_push(&mut one, &last).unwrap();
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    build_traffic_spans(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &one,
        &PLAIN,
        None,
        &mut spans,
    )
    .unwrap();
    assert_eq!(block_span(&spans, 0), Some((0, last_rows)));
    assert_eq!(block_span(&spans, 1), None);
    // Spans made from known rows read back the same, and a zero count is no block.
    let made = block_spans_from_rows(&[(5, 2), (0, 0)]);
    assert_eq!(block_span(&made, 0), Some((5, 2)));
    assert_eq!(block_span(&made, 1), None);
}

/// Draws two aircraft, 1 and 2, with the marks and the flash phase given.
fn draw_marked(alerts: &[BlockAlertMark], flash: Flash) -> (DisplayList, TrafficStats, BlockSpans) {
    let mut a = plain(ORD.0, ORD.1);
    a.addr = 1;
    a.callsign = callsign("AAL1");
    a.alt_ft = 35_000;
    let mut b = plain(ORD.0 + 100_000, ORD.1 + 100_000);
    b.addr = 2;
    b.callsign = callsign("UAL2");
    b.alt_ft = 35_000;
    let mut set = targets_new(2).unwrap();
    for t in [a, b] {
        targets_push(&mut set, &t).unwrap();
    }
    let mut spans = block_spans_new(2);
    let mut l = list_new(traffic_caps(2, &PLAIN).unwrap()).unwrap();
    let st = build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            alerts,
            flash,
            assigned: &[],
            ..BlockMarks::default()
        },
    )
    .unwrap();
    (l, st, spans)
}

fn mark(address: u32, conflict: AlertState, terrain: AlertState) -> BlockAlertMark {
    BlockAlertMark {
        address,
        conflict,
        terrain,
        altitude: AlertState::None,
        route: AlertState::None,
        sua: AlertState::None,
        conflict_grade: 0,
    }
}

// REQ: OA-DSP-040, OA-DSP-101
#[test]
fn a_conflict_pair_carries_a_red_ca_at_the_top_left_of_both_blocks() {
    let none = AlertState::None;
    let unack = AlertState::Unacknowledged;
    let (plain_list, plain_stats) = draw(
        &{
            let mut a = plain(ORD.0, ORD.1);
            a.addr = 1;
            a.callsign = callsign("AAL1");
            a.alt_ft = 35_000;
            let mut b = plain(ORD.0 + 100_000, ORD.1 + 100_000);
            b.addr = 2;
            b.callsign = callsign("UAL2");
            b.alt_ft = 35_000;
            [a, b]
        },
        &PLAIN,
    );
    let (l, st, spans) = draw_marked(&[mark(1, unack, none), mark(2, unack, none)], Flash::Static);
    assert_eq!(st.alert_tags, 2);
    assert_eq!(plain_stats.alert_tags, 0);
    let (base, now) = (texts_of(&plain_list), texts_of(&l));
    // Each block gained exactly one row, its first, and every other row is where and what it was.
    assert_eq!(now.len(), base.len() + 2);
    let ca: Vec<_> = now.iter().filter(|t| t.0 == "CA").collect();
    assert_eq!(ca.len(), 2);
    for (k, row) in [(0usize, ca[0]), (1, ca[1])] {
        let (first, rows) = block_span(&spans, k).unwrap();
        assert_eq!(now[first].0, "CA", "the tag is the first row of the span");
        assert_eq!(&now[first], row);
        assert_eq!(now[first].2, pal::ALERT, "red");
        assert!(rows >= 3);
        // The callsign row follows it, directly below, at the same left edge.
        assert_eq!(now[first + 1].0, ["AAL1", "UAL2"][k]);
        assert_eq!(now[first].1 .0, now[first + 1].1 .0);
        assert!(now[first].1 .1 < now[first + 1].1 .1);
        // The block's own colour is untouched.
        assert_eq!(now[first + 1].2, pal::TARGET);
    }
    let rest: Vec<_> = now.iter().filter(|t| t.0 != "CA").cloned().collect();
    assert_eq!(rest, base);
}

// REQ: OA-DSP-040, OA-DSP-101
#[test]
fn an_unacknowledged_tag_flashes_an_acknowledged_one_is_solid_and_a_static_frame_is_solid() {
    let (none, unack, ack) = (
        AlertState::None,
        AlertState::Unacknowledged,
        AlertState::Acknowledged,
    );
    let tags = |m: &[BlockAlertMark], f: Flash| {
        let (l, st, _) = draw_marked(m, f);
        let n = texts_of(&l)
            .iter()
            .filter(|t| t.0 == "CA" || t.0 == "LA" || t.0 == "CA LA")
            .count();
        assert_eq!(st.alert_tags as usize, n);
        n
    };
    let pair = [mark(1, unack, none), mark(2, ack, none)];
    assert_eq!(tags(&pair, Flash::On), 2);
    assert_eq!(
        tags(&pair, Flash::Off),
        1,
        "only the acknowledged one stays"
    );
    assert_eq!(tags(&pair, Flash::Static), 2);
    // With no acknowledge input the tag is never solid in a live run: it alternates with the time.
    assert_eq!(flash_at(0), Flash::On);
    assert_eq!(flash_at(FLASH_HALF_PERIOD_NS - 1), Flash::On);
    assert_eq!(flash_at(FLASH_HALF_PERIOD_NS), Flash::Off);
    assert_eq!(flash_at(2 * FLASH_HALF_PERIOD_NS), Flash::On);
    assert_eq!(flash_at(-1), Flash::Off, "before the epoch too");
}

// REQ: OA-DSP-040, OA-DSP-101
#[test]
fn a_terrain_warning_is_la_and_both_alerts_share_one_row() {
    let (none, unack, ack) = (
        AlertState::None,
        AlertState::Unacknowledged,
        AlertState::Acknowledged,
    );
    let rows = |m: BlockAlertMark, f: Flash| -> Vec<String> {
        texts_of(&draw_marked(&[m], f).0)
            .into_iter()
            .map(|t| t.0.trim().to_owned())
            .filter(|t| t.contains("CA") || t.contains("LA"))
            .collect()
    };
    assert_eq!(rows(mark(1, none, unack), Flash::Static), ["LA"]);
    assert_eq!(rows(mark(1, unack, unack), Flash::Static), ["CA LA"]);
    // In the off phase the acknowledged tag stays and the other goes.
    assert_eq!(rows(mark(1, ack, unack), Flash::Off), ["CA"]);
    assert_eq!(rows(mark(1, unack, ack), Flash::Off), ["LA"]);
    // What the flash has out is blanks in its place, so no tag moves and the row is as long.
    let raw = |m: BlockAlertMark, f: Flash| -> Vec<String> {
        texts_of(&draw_marked(&[m], f).0)
            .into_iter()
            .filter(|t| t.2 == pal::ALERT)
            .map(|t| t.0)
            .collect()
    };
    assert_eq!(raw(mark(1, unack, ack), Flash::Off), ["   LA"]);
    assert_eq!(raw(mark(1, ack, unack), Flash::Off), ["CA   "]);
    assert_eq!(raw(mark(1, unack, unack), Flash::Off), ["     "]);
    assert!(rows(mark(1, none, none), Flash::Static).is_empty());
    // A mark for an aircraft that is not drawn is ignored.
    assert!(rows(mark(9, unack, unack), Flash::Static).is_empty());
}

// REQ: OA-DSP-118, OA-DSP-101
#[test]
fn an_altitude_deviation_tag_stands_beside_ca_and_la_and_is_counted() {
    let (none, unack, ack) = (
        AlertState::None,
        AlertState::Unacknowledged,
        AlertState::Acknowledged,
    );
    let with_alt = |conflict, terrain, altitude| BlockAlertMark {
        address: 1,
        conflict,
        terrain,
        altitude,
        route: AlertState::None,
        sua: AlertState::None,
        conflict_grade: 0,
    };
    let rows = |m: BlockAlertMark, f: Flash| -> (Vec<String>, u32, u32) {
        let (l, st, _) = draw_marked(&[m], f);
        let tags = texts_of(&l)
            .into_iter()
            .filter(|t| t.2 == pal::ALERT)
            .map(|t| t.0.trim().to_owned())
            .filter(|t| t.contains("CA") || t.contains("LA") || t.contains("ALT"))
            .collect();
        (tags, st.alert_tags, st.altitude_deviation_tracks)
    };
    // All three show together in one red row, one row in the count and one deviation track.
    assert_eq!(
        rows(with_alt(unack, unack, unack), Flash::Static),
        (vec!["CA LA ALT".to_owned()], 1, 1)
    );
    // Alone, and beside either of the others: the others are never replaced.
    assert_eq!(rows(with_alt(none, none, unack), Flash::Static).0, ["ALT"]);
    assert_eq!(
        rows(with_alt(unack, none, ack), Flash::Static).0,
        ["CA ALT"]
    );
    assert_eq!(rows(with_alt(none, ack, ack), Flash::Static).0, ["LA ALT"]);
    // In the off phase only the acknowledged tags stay, and the count follows the drawn tag.
    assert_eq!(
        rows(with_alt(unack, unack, ack), Flash::Off),
        (vec!["ALT".to_owned()], 1, 1)
    );
    assert_eq!(
        rows(with_alt(none, none, unack), Flash::Off),
        (vec![], 0, 0)
    );
    // No altitude mark: no tag and no count.
    assert_eq!(
        rows(with_alt(unack, unack, none), Flash::Static),
        (vec!["CA LA".to_owned()], 1, 0)
    );
}

// REQ: OA-DSP-040, OA-DSP-101
#[test]
fn alert_marks_must_be_sorted_and_the_tag_shows_at_every_block_detail() {
    let unack = AlertState::Unacknowledged;
    let none = AlertState::None;
    let p = proj();
    let mut t = plain(ORD.0, ORD.1);
    t.addr = 7;
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &t).unwrap();
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let mut spans = block_spans_new(1);
    let bad = [mark(5, unack, none), mark(5, unack, none)];
    assert!(build_traffic_marked(
        &mut l,
        &p,
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            alerts: &bad,
            flash: Flash::Static,
            assigned: &[],
            ..BlockMarks::default()
        },
    )
    .is_err());
    // A symbol-only block has no text of its own and still carries the tag.
    let good = [mark(7, unack, none)];
    let policy = [TrafficBlockPolicy {
        address: 7,
        detail: TrafficBlockDetail::SymbolOnly,
        flight_callsign: None,
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }];
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    build_traffic_marked(
        &mut l,
        &p,
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            policy: Some(&policy),
            alerts: &good,
            flash: Flash::Static,
            assigned: &[],
            ..BlockMarks::default()
        },
    )
    .unwrap();
    let rows = texts_of(&l);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, "CA");
    assert_eq!(block_span(&spans, 0), Some((0, 1)));
}

// REQ: OA-DSP-040, OA-DSP-102
#[test]
fn the_computer_id_is_three_characters_fixed_by_the_address() {
    let alphabet = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    for addr in [0, 1, 2, 0xA1B2C3, 0xFF_FFFF, 0x1FF_FFFF, u32::MAX] {
        let id = cid(addr);
        assert_eq!(id.len(), 3);
        assert!(id.chars().all(|c| alphabet.contains(c)), "{id}");
        assert_eq!(id, cid(addr), "a function of the address alone");
    }
    // Pinned: a change of the mapping changes every track's ID, so it is a decision, not a drift.
    assert_eq!(cid(1), "MSV");
    assert_eq!(cid(0xA1B2C3), "MWR");
    // Spread: a block of consecutive addresses (one operator's) keeps nearly all IDs apart.
    let mut seen = std::collections::BTreeSet::new();
    for addr in 0xF0_0100u32..0xF0_0100 + 4096 {
        seen.insert(cid(addr));
    }
    assert!(seen.len() >= 4000, "{} distinct IDs of 4096", seen.len());
}

// REQ: OA-DSP-040, OA-DSP-102
#[test]
fn line_three_is_the_id_and_the_groundspeed_and_the_id_does_not_change_with_the_track() {
    let mut t = measured(0xF0_0123);
    t.callsign = callsign("UAL1");
    t.gs_dkt = 4_864;
    let at = |t: &Target| {
        let (l, _) = draw_with_policy(*t, TrafficBlockDetail::Full, TrafficGround::Airborne);
        block_lines(&l)
    };
    let first = at(&t);
    assert_eq!(first[0], "UAL1");
    assert_eq!(first[1], "270");
    let id = cid(0xF0_0123);
    assert_eq!(first[2], format!("{id} 486"));
    // Moving, changing speed, altitude, callsign and flags do not change the ID.
    t.lat_e7 += 30_000;
    t.gs_dkt = 2_501;
    t.alt_ft = 31_000;
    t.callsign = callsign("DAL9");
    t.flags = T_COAST;
    // With a tag (the track coasts) the tag row is the third and line 3 follows it.
    assert_eq!(at(&t)[2], "CST");
    assert_eq!(at(&t)[3], format!("{id} 250"));
    // A different aircraft reads a different ID.
    t.addr = 0xF0_0124;
    assert_ne!(at(&t)[3][..3], id);
    // The shorter blocks carry neither the ID nor the speed.
    for detail in [
        TrafficBlockDetail::AltitudeOnly,
        TrafficBlockDetail::SymbolOnly,
    ] {
        let mut t = measured(0xF0_0123);
        t.gs_dkt = 4_864;
        if detail == TrafficBlockDetail::SymbolOnly {
            t.alt_ft = NO_ALT;
        }
        let (l, _) = draw_with_policy(t, detail, TrafficGround::Airborne);
        assert!(block_lines(&l).iter().all(|row| !row.contains("486")));
        assert!(block_lines(&l).iter().all(|row| !row.starts_with(&id)));
    }
}

// REQ: OA-DSP-046, OA-DSP-102
#[test]
fn a_groundspeed_beyond_three_digits_is_marked_and_counted() {
    let mut t = plain(ORD.0, ORD.1);
    t.gs_dkt = 10_000;
    let (l, st) = draw(&[t], &PLAIN);
    assert!(texts_of(&l)[2].0.ends_with(" 999+"));
    assert_eq!(st.gs_display_clamped, 1);
    assert_eq!(traffic_loss(&st), 0, "it is shown, not lost");
    t.gs_dkt = 4_864;
    assert_eq!(draw(&[t], &PLAIN).1.gs_display_clamped, 0);
}

fn line_of(alt_ft: i32, vrate: i16, assigned: Option<(i32, Option<i32>)>) -> String {
    let a = assigned.map(|(assigned_ft, interim_ft)| AssignedAltitude {
        address: 1,
        assigned_ft,
        interim_ft,
    });
    let mut b = text_new();
    altitude_line_text(&mut b, alt_ft, vrate, a.as_ref());
    text_str(&b).to_string()
}

// REQ: OA-DSP-086, OA-DSP-103
#[test]
fn without_an_assigned_altitude_the_line_is_the_altitude_and_the_trend() {
    for (alt_ft, vrate) in [
        (35_000, 0),
        (28_000, 1_500),
        (38_000, -1_500),
        (4_000, NO_VRATE),
    ] {
        let mut b = text_new();
        alt_text(&mut b, alt_ft);
        trend_text(&mut b, vrate);
        assert_eq!(line_of(alt_ft, vrate, None), text_str(&b));
    }
    // No Mode C and nothing assigned: the dashes of today, not an `X`.
    assert_eq!(line_of(NO_ALT, NO_VRATE, None), "---?");
}

// REQ: OA-DSP-086, OA-DSP-103
#[test]
fn an_assigned_altitude_gives_the_eram_forms() {
    let (up, down) = ("\u{2191}", "\u{2193}");
    let at = Some((35_000, None));
    // At the level: the reported altitude is dropped, and stays dropped inside the band.
    assert_eq!(line_of(35_000, 0, at), "350C");
    assert_eq!(line_of(34_800, 0, at), "350C");
    assert_eq!(line_of(35_200, 300, at), "350C");
    assert_eq!(line_of(35_200, -1_500, at), "350C", "still in the band");
    assert_eq!(line_of(34_799, 0, at), format!("350{up}347"));
    assert_eq!(line_of(35_201, 0, at), format!("350{down}352"));
    // Climbing to 350 from 280, descending to 350 from 380; an unknown rate is approaching.
    assert_eq!(line_of(28_000, 1_800, at), format!("350{up}280"));
    assert_eq!(line_of(38_000, -1_800, at), format!("350{down}380"));
    assert_eq!(line_of(28_000, NO_VRATE, at), format!("350{up}280"));
    assert_eq!(line_of(38_000, NO_VRATE, at), format!("350{down}380"));
    assert_eq!(line_of(38_000, 0, at), format!("350{down}380"));
    // Passed through the level and going on: `+` above and climbing, `-` below and descending.
    let at = Some((23_000, None));
    assert_eq!(line_of(25_300, 1_500, at), "230+253");
    assert_eq!(line_of(25_300, 500, at), "230+253");
    assert_eq!(line_of(25_300, 499, at), format!("230{down}253"));
    assert_eq!(line_of(20_700, -1_500, at), "230-207");
    assert_eq!(line_of(20_700, -500, at), "230-207");
    assert_eq!(line_of(20_700, -499, at), format!("230{up}207"));
    // An interim altitude, with the reported one.
    let interim = Some((35_000, Some(10_000)));
    assert_eq!(line_of(25_300, 1_500, interim), "100T253");
    assert_eq!(line_of(10_000, 0, interim), "100T100");
    // No Mode C with an altitude assigned: `X`.
    assert_eq!(line_of(NO_ALT, NO_VRATE, at), "X");
    assert_eq!(line_of(NO_ALT, 0, interim), "X");
    // Beyond three digits is marked, as everywhere.
    assert_eq!(
        line_of(120_000, 0, Some((35_000, None))),
        format!("350{down}999+")
    );
}

// REQ: OA-DSP-086
#[test]
fn the_assigned_altitude_reaches_the_block_by_address_and_only_that_blocks_line() {
    let mut a = measured(1);
    a.callsign = callsign("AAL1");
    a.alt_ft = 28_000;
    a.vrate_fpm = 1_800;
    let mut b = measured(2);
    b.callsign = callsign("UAL2");
    b.alt_ft = 28_000;
    b.lat_e7 += 100_000;
    let mut set = targets_new(2).unwrap();
    for t in [a, b] {
        targets_push(&mut set, &t).unwrap();
    }
    let assigned = [AssignedAltitude {
        address: 1,
        assigned_ft: 35_000,
        interim_ft: None,
    }];
    let mut spans = block_spans_new(2);
    let mut l = list_new(traffic_caps(2, &PLAIN).unwrap()).unwrap();
    build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            alerts: &[],
            flash: Flash::Static,
            assigned: &assigned,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    let rows = block_lines(&l);
    assert_eq!(rows[0], "AAL1");
    assert_eq!(rows[1], "350\u{2191}280", "the assigned form");
    let ub = rows.iter().position(|r| r == "UAL2").unwrap();
    assert_eq!(
        rows[ub + 1],
        "280",
        "no assignment: reported altitude and trend"
    );
    // The same rows as a build with no marks, apart from that line.
    let mut plain_list = list_new(traffic_caps(2, &PLAIN).unwrap()).unwrap();
    build_traffic(&mut plain_list, &proj(), &oa_geo::wgs84(), &set, &PLAIN).unwrap();
    assert_eq!(block_lines(&plain_list)[2..], rows[2..]);
    // Unsorted assignments are refused.
    let bad = [assigned[0], assigned[0]];
    let mut l = list_new(traffic_caps(2, &PLAIN).unwrap()).unwrap();
    assert!(build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            alerts: &[],
            flash: Flash::Static,
            assigned: &bad,
            ..BlockMarks::default()
        },
    )
    .is_err());
}

/// Draws one tracking target with a leader, its mode A code and an emergency code, given the
/// ownership entries.
fn draw_owned(owner: &[BlockOwnership], t: Target) -> (DisplayList, TrafficStats) {
    draw_owned_in(owner, t, &PLAIN)
}

fn draw_owned_in(
    owner: &[BlockOwnership],
    t: Target,
    style: &TrafficStyle,
) -> (DisplayList, TrafficStats) {
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &t).unwrap();
    let mut spans = block_spans_new(1);
    let mut l = list_new(traffic_caps(1, style).unwrap()).unwrap();
    let st = build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        style,
        &mut spans,
        &BlockMarks {
            ownership: owner,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    (l, st)
}

fn moving() -> Target {
    let mut t = measured(5);
    t.callsign = callsign("UAL5");
    t.track_ddeg = 900;
    t.gs_dkt = 4_500;
    t.ident = 0o1200;
    t.ident_age_s = 2;
    t.ident_state = IDENT_OBSERVED;
    t
}

fn colours(l: &DisplayList) -> std::collections::BTreeSet<u8> {
    let mut c = std::collections::BTreeSet::new();
    c.extend(l.lines.colour.iter().copied());
    c.extend(l.rects.colour.iter().copied());
    c.extend(l.texts.colour.iter().copied());
    c
}

// FAA-HF-STD-010A 5.2: colour is never the only code, so a block of unknown ownership carries the
// mark under the default style, and an owned or not-owned one does not.
// REQ: OA-DSP-104
#[test]
fn the_default_style_marks_a_block_of_unknown_ownership_and_no_other() {
    let own = |owner| [BlockOwnership { address: 5, owner }];
    let rows = |o: &[BlockOwnership]| block_lines(&draw_owned_in(o, moving(), &DEFAULT_STYLE).0);
    assert_eq!(rows(&[])[0], "UAL5*");
    assert_eq!(rows(&own(Ownership::Owned))[0], "UAL5");
    assert_eq!(rows(&own(Ownership::NotOwned))[0], "UAL5");
    // Only the first row differs from the unmarked block.
    assert_eq!(rows(&[])[1..], rows(&own(Ownership::Owned))[1..]);
}

// REQ: OA-DSP-040, OA-DSP-104
#[test]
fn an_owned_track_is_white_with_a_full_block_and_a_not_owned_one_is_green_and_limited() {
    let own = |owner| [BlockOwnership { address: 5, owner }];
    let (full, st_full) = draw_owned(&own(Ownership::Owned), moving());
    let (unknown, st_unknown) = draw_owned(&[], moving());
    let (limited, st_limited) = draw_owned(&own(Ownership::NotOwned), moving());
    // Owned: symbol, leader and every block row in white (the text colour), nothing in green.
    assert_eq!(colours(&full), [pal::TEXT].into());
    // Unknown ownership: green with the full block, as every track was before.
    assert_eq!(colours(&unknown), [pal::TARGET].into());
    assert_eq!(colours(&limited), [pal::TARGET].into());
    let rows = |l: &DisplayList| block_lines(l);
    let cid5 = format!("{} 450", cid(5));
    assert_eq!(
        rows(&full),
        ["UAL5", "270", &cid5, "MODE A 1200 AGE 2s"],
        "owned: the full block"
    );
    assert_eq!(rows(&unknown), rows(&full), "unknown: the full block");
    // Not owned: the callsign, the altitude, and the tags; no ID, speed or Mode A line.
    assert_eq!(rows(&limited), ["UAL5", "270"]);
    // Same geometry in all three: only colour and rows differ.
    assert_eq!(full.lines.x0, limited.lines.x0);
    assert_eq!(full.rects.x0, limited.rects.x0);
    assert_eq!(
        (
            st_full.owned_tracks,
            st_full.not_owned_tracks,
            st_full.ownership_unknown_tracks
        ),
        (1, 0, 0)
    );
    assert_eq!(
        (
            st_unknown.owned_tracks,
            st_unknown.not_owned_tracks,
            st_unknown.ownership_unknown_tracks
        ),
        (0, 0, 1)
    );
    assert_eq!(
        (
            st_limited.owned_tracks,
            st_limited.not_owned_tracks,
            st_limited.ownership_unknown_tracks
        ),
        (0, 1, 0)
    );
}

// REQ: OA-DSP-085, OA-DSP-104
#[test]
fn a_limited_block_keeps_the_state_tags_the_alert_tag_and_the_emergency_word() {
    let mut t = moving();
    t.flags = T_COAST | T_LOW_QUALITY;
    t.ident = SQUAWK_EMERGENCY;
    let owner = [BlockOwnership {
        address: 5,
        owner: Ownership::NotOwned,
    }];
    let (l, _) = draw_owned(&owner, t);
    assert_eq!(block_lines(&l)[..3], ["UAL5", "270", "CST LQ"]);
    assert!(texts_of(&l)
        .iter()
        .any(|(text, _, colour)| text == "EMRG" && *colour == pal::ALERT));
    // The tag row above a limited block is the same as above a full one.
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &t).unwrap();
    let alerts = [mark(5, AlertState::Unacknowledged, AlertState::None)];
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let mut spans = block_spans_new(1);
    build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            alerts: &alerts,
            ownership: &owner,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    assert_eq!(block_lines(&l)[..4], ["CA", "UAL5", "270", "CST LQ"]);
}

// REQ: OA-DSP-040, OA-DSP-104
#[test]
fn ownership_entries_must_be_sorted_by_address() {
    let bad = [
        BlockOwnership {
            address: 9,
            owner: Ownership::Owned,
        },
        BlockOwnership {
            address: 5,
            owner: Ownership::Owned,
        },
    ];
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &moving()).unwrap();
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let mut spans = block_spans_new(1);
    assert!(build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            ownership: &bad,
            ..BlockMarks::default()
        },
    )
    .is_err());
}

/// The rows and lines of one aircraft, `a` with the style and the leaders given.
fn draw_leader(
    t: Target,
    style: &TrafficStyle,
    leaders: &[BlockLeader],
) -> (DisplayList, TrafficStats) {
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &t).unwrap();
    let mut spans = block_spans_new(1);
    let mut l = list_new(traffic_caps(1, style).unwrap()).unwrap();
    let st = build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        style,
        &mut spans,
        &BlockMarks {
            leaders,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    (l, st)
}

fn leader_style(dir: LeaderDir, len: u8) -> TrafficStyle {
    TrafficStyle {
        leader_dir: dir,
        leader_len: len,
        ..PLAIN
    }
}

// REQ: OA-DSP-040, OA-DSP-105
#[test]
fn the_default_leader_is_east_length_one_where_the_block_always_was() {
    assert_eq!((PLAIN.leader_dir, PLAIN.leader_len), (LeaderDir::E, 1));
    let mut t = plain(ORD.0, ORD.1);
    t.callsign = callsign("UAL1");
    t.alt_ft = 35_000;
    let (l, st) = draw_leader(t, &PLAIN, &[]);
    let c = centre();
    let first = &texts_of(&l)[0];
    assert_eq!(first.1, off(c, 14, -30), "14 px right, 30 px up, as before");
    assert_eq!(st.leader_lines, 1);
}

// REQ: OA-DSP-040, OA-DSP-105
#[test]
fn each_direction_hangs_the_block_from_the_end_of_its_leader() {
    let mut t = plain(ORD.0, ORD.1);
    t.callsign = callsign("UAL1");
    t.alt_ft = 35_000;
    let c = centre();
    // (direction, text alignment, end of the leader and first row anchor from the centre, px) at
    // length 2 (22 px out; the diagonals 15 px on each axis).
    let table = [
        (LeaderDir::E, ALIGN_LEFT, (22, 0), (22, -30)),
        (LeaderDir::NE, ALIGN_LEFT, (15, -15), (15, -75)),
        (LeaderDir::N, ALIGN_CENTRE, (0, -22), (0, -82)),
        (LeaderDir::NW, ALIGN_RIGHT, (-15, -15), (-15, -75)),
        (LeaderDir::W, ALIGN_RIGHT, (-22, 0), (-22, -30)),
        (LeaderDir::SW, ALIGN_RIGHT, (-15, 15), (-15, 15)),
        (LeaderDir::S, ALIGN_CENTRE, (0, 22), (0, 22)),
        (LeaderDir::SE, ALIGN_LEFT, (15, 15), (15, 15)),
    ];
    for (dir, align, end, anchor) in table {
        let (l, st) = draw_leader(t, &leader_style(dir, 2), &[]);
        let row = &texts_of(&l)[0];
        assert_eq!(row.1, off(c, anchor.0, anchor.1), "{dir:?} anchor");
        assert_eq!(l.texts.align[0], align, "{dir:?} alignment");
        let line = lines_of(&l).pop().unwrap();
        assert_eq!(
            (line.1, line.2, line.3),
            (off(c, end.0, end.1), pal::TARGET, LAYER_LEADER)
        );
        // The line starts at the symbol's edge, 8 px out, on the same ray.
        let want = if end.0 != 0 && end.1 != 0 {
            (end.0.signum() * 5, end.1.signum() * 5)
        } else {
            (end.0.signum() * 8, end.1.signum() * 8)
        };
        assert_eq!(line.0, off(c, want.0, want.1), "{dir:?} start");
        assert_eq!(st.leader_lines, 1);
    }
}

// REQ: OA-DSP-040, OA-DSP-105
#[test]
fn leader_lengths_run_from_none_to_three_and_centred_has_no_line() {
    let mut t = plain(ORD.0, ORD.1);
    t.callsign = callsign("UAL1");
    t.alt_ft = 35_000;
    let c = centre();
    let x_of = |len: u8| {
        let (l, st) = draw_leader(t, &leader_style(LeaderDir::E, len), &[]);
        (texts_of(&l)[0].1 .0 - c.0, st.leader_lines)
    };
    assert_eq!(
        x_of(0),
        (6 * 16, 0),
        "length 0: the block beside the symbol, no line"
    );
    assert_eq!(x_of(1), (14 * 16, 1));
    assert_eq!(x_of(2), (22 * 16, 1));
    assert_eq!(x_of(3), (30 * 16, 1));
    // Centred: above the symbol, centred, no line, whatever the length.
    for len in 0..=3 {
        let (l, st) = draw_leader(t, &leader_style(LeaderDir::Centred, len), &[]);
        assert_eq!(texts_of(&l)[0].1, off(c, 0, -66));
        assert_eq!(l.texts.align[0], ALIGN_CENTRE);
        assert_eq!(st.leader_lines, 0);
    }
    // Longer than three is refused, in the style and in a block's own.
    assert!(traffic_caps(1, &leader_style(LeaderDir::E, 4)).is_err());
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &t).unwrap();
    let bad = [BlockLeader {
        address: t.addr,
        dir: LeaderDir::E,
        len: 4,
    }];
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let mut spans = block_spans_new(1);
    assert!(build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            leaders: &bad,
            ..BlockMarks::default()
        },
    )
    .is_err());
}

// REQ: OA-DSP-040, OA-DSP-105
#[test]
fn a_blocks_own_leader_replaces_the_styles_and_the_line_follows_the_block() {
    let mut t = plain(ORD.0, ORD.1);
    t.callsign = callsign("UAL1");
    t.alt_ft = 35_000;
    let c = centre();
    let own = [BlockLeader {
        address: t.addr,
        dir: LeaderDir::W,
        len: 3,
    }];
    let (l, _) = draw_leader(t, &leader_style(LeaderDir::E, 1), &own);
    assert_eq!(texts_of(&l)[0].1, off(c, -30, -30));
    assert_eq!(l.texts.align[0], ALIGN_RIGHT);
    // Another address keeps the style's.
    let other = [BlockLeader {
        address: t.addr + 1,
        dir: LeaderDir::W,
        len: 3,
    }];
    let (l, _) = draw_leader(t, &leader_style(LeaderDir::E, 1), &other);
    assert_eq!(texts_of(&l)[0].1, off(c, 14, -30));
    // No block text (a symbol-only block with no doubt), no line to nothing.
    let mut bare = plain(ORD.0, ORD.1);
    bare.addr = 77;
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &bare).unwrap();
    let policy = [TrafficBlockPolicy {
        address: 77,
        detail: TrafficBlockDetail::SymbolOnly,
        flight_callsign: None,
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }];
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let st = build_traffic_with_policy(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        Some(&policy),
    )
    .unwrap();
    assert_eq!(st.leader_lines, 0);
}

fn scratch_and_out(n: usize) -> (DeclutterScratch, Vec<BlockLeader>) {
    (declutter_scratch_new(n), Vec::with_capacity(n))
}

/// Aircraft 1..=n at `spots` (pixels from the centre).
fn crowd(spots: &[(i32, i32)]) -> (TargetSet, Projection) {
    let p = proj();
    let c = centre();
    let mut set = targets_new(spots.len()).unwrap();
    for (k, (dx, dy)) in spots.iter().enumerate() {
        let (lat, lon) = oa_display::project::unproject(&p, c.0 + dx * 16, c.1 + dy * 16).unwrap();
        let mut t = plain(lat, lon);
        t.addr = 1 + k as u32;
        t.callsign = callsign("AAL1");
        t.alt_ft = 35_000;
        targets_push(&mut set, &t).unwrap();
    }
    (set, p)
}

// REQ: OA-DSP-040, OA-DSP-106
#[test]
fn the_declutter_turns_a_block_away_from_a_neighbour_and_keeps_a_clear_one_east() {
    // 1 alone is clear: east. 2 sits 40 px east of 1, where 1's east block would go: 1 turns.
    let (set, p) = crowd(&[(0, 0), (40, 0), (-200, 150)]);
    let (mut scratch, mut out) = scratch_and_out(3);
    declutter_leaders(&p, &set, &PLAIN, &[], &[], &mut scratch, &mut out);
    let dir = |addr: u32| out.iter().find(|l| l.address == addr).unwrap().dir;
    assert_eq!(dir(3), LeaderDir::E, "nothing near it");
    assert_ne!(
        dir(1),
        LeaderDir::E,
        "its east block would cover the symbol of 2"
    );
    assert!(
        out.windows(2).all(|w| w[0].address < w[1].address),
        "sorted for the build"
    );
    assert!(out.iter().all(|l| l.len == PLAIN.leader_len));
    // Pure: the same frame gives the same answer.
    let first = out.clone();
    let mut again = Vec::new();
    declutter_leaders(&p, &set, &PLAIN, &[], &[], &mut scratch, &mut again);
    assert_eq!(first, again);
}

// The map-based entry point places on the whole-pixel centres of the symbols, so it gives the
// answer the pixel-based one gives for the same centres. Mutation killed: take the centre in
// 1/16 pixel units, or its remainder, for whole pixels.
// REQ: OA-DSP-040, OA-DSP-106
#[test]
fn the_declutter_over_targets_equals_the_declutter_over_their_pixel_centres() {
    let spots = [
        (0, 0),
        (40, 0),
        (45, 30),
        (-30, -20),
        (-200, 150),
        (70, -25),
    ];
    let (set, p) = crowd(&spots);
    let (mut scratch, mut by_map) = scratch_and_out(spots.len());
    declutter_leaders(&p, &set, &PLAIN, &[], &[], &mut scratch, &mut by_map);
    let c = centre();
    let centres: Vec<(i32, i32, u32)> = spots
        .iter()
        .enumerate()
        .map(|(k, (dx, dy))| {
            let (lat, lon) =
                oa_display::project::unproject(&p, c.0 + dx * 16, c.1 + dy * 16).unwrap();
            let (x, y) = oa_display::project::project(&p, lat, lon).unwrap();
            (x / 16, y / 16, 1 + k as u32)
        })
        .collect();
    let mut by_pixels = Vec::new();
    declutter_centres(&centres, &PLAIN, &[], &[], &mut scratch, &mut by_pixels);
    assert_eq!(by_map.len(), spots.len());
    assert_eq!(by_map, by_pixels);
}

// The names the command line spells the directions with are these, and only these.
// REQ: OA-DSP-040, OA-DSP-105
#[test]
fn the_leader_directions_have_their_command_line_names() {
    let names = [
        (LeaderDir::N, "N"),
        (LeaderDir::NE, "NE"),
        (LeaderDir::E, "E"),
        (LeaderDir::SE, "SE"),
        (LeaderDir::S, "S"),
        (LeaderDir::SW, "SW"),
        (LeaderDir::W, "W"),
        (LeaderDir::NW, "NW"),
        (LeaderDir::Centred, "C"),
    ];
    for (dir, name) in names {
        assert_eq!(dir.name(), name);
        assert_eq!(LeaderDir::parse(name), Some(dir), "{name}");
    }
    for bad in ["", "n", "NN", "NORTH", "EN", " E"] {
        assert_eq!(LeaderDir::parse(bad), None, "{bad:?}");
    }
}

// REQ: OA-DSP-040, OA-DSP-106
#[test]
fn a_block_keeps_its_direction_from_frame_to_frame_while_it_is_clear() {
    let (set, p) = crowd(&[(0, 0), (40, 0)]);
    let (mut scratch, mut out) = scratch_and_out(2);
    declutter_leaders(&p, &set, &PLAIN, &[], &[], &mut scratch, &mut out);
    let before = out.clone();
    // The neighbour moves a little: 1's choice is still clear, so it stays, whatever the
    // preference order would now say.
    let (moved, _) = crowd(&[(0, 0), (44, 6)]);
    let mut pure = Vec::new();
    declutter_leaders(&p, &moved, &PLAIN, &[], &[], &mut scratch, &mut pure);
    let mut kept = Vec::new();
    declutter_leaders(&p, &moved, &PLAIN, &[], &before, &mut scratch, &mut kept);
    assert_eq!(kept[0], before[0], "1 keeps the direction it had");
    // A previous choice that is no longer clear is given up for the first clear one.
    let blocked = [BlockLeader {
        address: 1,
        dir: LeaderDir::E,
        len: 1,
    }];
    let mut out2 = Vec::new();
    declutter_leaders(&p, &set, &PLAIN, &[], &blocked, &mut scratch, &mut out2);
    assert_ne!(out2[0].dir, LeaderDir::E);
}

// REQ: OA-DSP-040, OA-DSP-106
#[test]
fn a_leader_the_controller_set_is_kept_and_others_work_round_it() {
    let (set, p) = crowd(&[(0, 0), (-40, 0)]);
    let (mut scratch, mut out) = scratch_and_out(2);
    // 1 is fixed east at length 3, its block (30 to 90 px) reaching the space east of 2.
    let fixed = [BlockLeader {
        address: 1,
        dir: LeaderDir::E,
        len: 3,
    }];
    declutter_leaders(&p, &set, &PLAIN, &fixed, &[], &mut scratch, &mut out);
    assert_eq!(out[0], fixed[0]);
    assert_ne!(out[1].dir, LeaderDir::E, "2 avoids the fixed block");
}

// REQ: OA-DSP-040, OA-DSP-106
#[test]
fn the_declutter_result_draws_the_blocks_apart() {
    let (set, p) = crowd(&[(0, 0), (40, 0), (20, 30)]);
    let (mut scratch, mut out) = scratch_and_out(3);
    declutter_leaders(&p, &set, &PLAIN, &[], &[], &mut scratch, &mut out);
    let mut spans = block_spans_new(3);
    let mut l = list_new(traffic_caps(3, &PLAIN).unwrap()).unwrap();
    build_traffic_marked(
        &mut l,
        &p,
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            leaders: &out,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    // The first row of each block sits inside that block's box and no two boxes meet.
    let c = centre();
    let spots = [(0, 0), (40, 0), (20, 30)];
    let boxes: Vec<[i32; 4]> = (0..3)
        .map(|k| {
            let (first, rows) = block_span(&spans, k).unwrap();
            let row = &texts_of(&l)[first];
            let (x, y) = ((row.1 .0 - c.0) / 16, (row.1 .1 - c.1) / 16);
            let w = 7 * 8;
            let (x0, x1) = match l.texts.align[first] {
                ALIGN_LEFT => (x, x + w),
                ALIGN_RIGHT => (x - w, x),
                _ => (x - w / 2, x + w / 2),
            };
            assert!(rows >= 3);
            [x0, y, x1, y + 14 * rows as i32]
        })
        .collect();
    for a in 0..3 {
        for b in 0..3 {
            if a != b {
                let (p, q) = (boxes[a], boxes[b]);
                let overlap = p[0] < q[2] && q[0] < p[2] && p[1] < q[3] && q[1] < p[3];
                assert!(!overlap, "blocks {a} and {b} overlap: {p:?} {q:?}");
            }
        }
        // And no block covers another aircraft's symbol.
        for (k, s) in spots.iter().enumerate() {
            if k != a {
                let inside = boxes[a][0] < s.0 + 4
                    && s.0 - 4 < boxes[a][2]
                    && boxes[a][1] < s.1 + 4
                    && s.1 - 4 < boxes[a][3];
                assert!(!inside, "block {a} covers symbol {k}");
            }
        }
    }
}

// REQ: OA-DSP-040, OA-DSP-106
#[test]
fn the_declutter_places_at_most_a_bounded_number_and_off_map_targets_have_no_entry() {
    let (mut scratch, mut out) = scratch_and_out(4);
    let p = proj();
    let mut set = targets_new(2).unwrap();
    let mut on = plain(ORD.0, ORD.1);
    on.addr = 1;
    let mut off_map = plain(ORD.0 + 200_000_000, ORD.1);
    off_map.addr = 2;
    for t in [on, off_map] {
        targets_push(&mut set, &t).unwrap();
    }
    declutter_leaders(&p, &set, &PLAIN, &[], &[], &mut scratch, &mut out);
    assert_eq!(out.iter().map(|l| l.address).collect::<Vec<_>>(), [1]);
    // The replay's default capacity of 1024 targets fits.
    const _: () = assert!(MAX_DECLUTTER_TARGETS >= 1024);
}

/// Draws `t` with the given source entries.
fn draw_sourced(sources: &[BlockSource], t: Target) -> (DisplayList, TrafficStats) {
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &t).unwrap();
    let mut spans = block_spans_new(1);
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let st = build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            sources,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    (l, st)
}

// The source of a track is read from the symbol's form, not its colour: a tick above the outline
// for ADS-B only, below it for beacon only, the plain symbol otherwise; the state forms (diamond
// for uncertain) keep their own outline and take the tick too.
// REQ: OA-DSP-040, OA-DSP-111
#[test]
fn a_single_source_track_has_its_own_symbol_form_in_the_same_colour() {
    let src = |source| [BlockSource { address: 5, source }];
    let (plain, st_plain) = draw_sourced(&[], moving());
    let (adsb, st_adsb) = draw_sourced(&src(TrackSource::AdsbOnly), moving());
    let (beacon, st_beacon) = draw_sourced(&src(TrackSource::BeaconOnly), moving());
    let base = lines_of(&plain);
    for (l, sign) in [(&adsb, -1), (&beacon, 1)] {
        let got = lines_of(l);
        assert_eq!(got.len(), base.len() + 1);
        // Everything of the plain symbol is still drawn, in the same colour.
        assert!(base.iter().all(|line| got.contains(line)));
        let extra = got.iter().find(|line| !base.contains(line)).unwrap();
        // A vertical tick of SOURCE_TICK_PX from the outline, above (-) or below (+) the centre.
        let ((x0, y0), (x1, y1), colour, layer) = *extra;
        assert_eq!(x0, x1);
        assert_eq!((y1 - y0).abs(), SOURCE_TICK_PX * 16);
        assert_eq!((y1 - y0).signum(), sign);
        assert_eq!((colour, layer), (base[0].2, base[0].3));
    }
    assert_eq!(colours(&adsb), colours(&plain));
    assert_ne!(lines_of(&adsb), lines_of(&beacon));
    assert_eq!(
        (st_plain.adsb_only_tracks, st_plain.beacon_only_tracks),
        (0, 0)
    );
    assert_eq!(
        (st_adsb.adsb_only_tracks, st_adsb.beacon_only_tracks),
        (1, 0)
    );
    assert_eq!(
        (st_beacon.adsb_only_tracks, st_beacon.beacon_only_tracks),
        (0, 1)
    );
    // The text of the block is the same.
    assert_eq!(texts_of(&adsb), texts_of(&plain));
}

// REQ: OA-DSP-040, OA-DSP-111
#[test]
fn source_entries_must_be_address_sorted_and_others_are_ignored() {
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &moving()).unwrap();
    let bad = [
        BlockSource {
            address: 9,
            source: TrackSource::AdsbOnly,
        },
        BlockSource {
            address: 9,
            source: TrackSource::BeaconOnly,
        },
    ];
    let mut spans = block_spans_new(1);
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    assert!(build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            sources: &bad,
            ..BlockMarks::default()
        },
    )
    .is_err());
    let other = [BlockSource {
        address: 9,
        source: TrackSource::AdsbOnly,
    }];
    let (l, st) = draw_sourced(&other, moving());
    assert_eq!(lines_of(&l), lines_of(&draw_sourced(&[], moving()).0));
    assert_eq!(st.adsb_only_tracks, 0);
}

// A frame that clamps an altitude shown against an assigned one counts it, once for each altitude
// written; the assigned altitude and the reported one are both counted.
// REQ: OA-DSP-086, OA-DSP-103
#[test]
fn an_altitude_line_with_an_assigned_altitude_counts_each_clamped_altitude() {
    let count = |alt_ft: i32, assigned: i32, interim: Option<i32>| {
        let a = AssignedAltitude {
            address: 1,
            assigned_ft: assigned,
            interim_ft: interim,
        };
        let mut b = text_new();
        altitude_line_text(&mut b, alt_ft, 0, Some(&a))
    };
    assert_eq!(count(35_000, 35_000, None), 0);
    assert_eq!(count(120_000, 35_000, None), 1);
    assert_eq!(count(120_000, 130_000, None), 2);
    assert_eq!(count(35_000, 130_000, None), 1);
    assert_eq!(count(130_000, 35_000, Some(110_000)), 2);
    assert_eq!(count(35_000, 35_000, Some(110_000)), 1);
}

// The lists of a frame hold as many entries as there are possible targets and no more.
// REQ: OA-DSP-040
#[test]
fn a_list_of_marks_holds_at_most_the_largest_number_of_targets() {
    let build = |n: usize| {
        let alerts: Vec<BlockAlertMark> = (0..n as u32)
            .map(|address| BlockAlertMark {
                address,
                conflict: AlertState::Unacknowledged,
                terrain: AlertState::None,
                altitude: AlertState::None,
                route: AlertState::None,
                sua: AlertState::None,
                conflict_grade: 0,
            })
            .collect();
        let mut set = targets_new(1).unwrap();
        targets_push(&mut set, &moving()).unwrap();
        let mut spans = block_spans_new(1);
        let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
        build_traffic_marked(
            &mut l,
            &proj(),
            &oa_geo::wgs84(),
            &set,
            &PLAIN,
            &mut spans,
            &BlockMarks {
                alerts: &alerts,
                ..BlockMarks::default()
            },
        )
    };
    assert!(build(MAX_TARGETS).is_ok());
    assert!(build(MAX_TARGETS + 1).is_err());
}

// The symbol centres are the projected positions in whole pixels: targets far apart on the map
// are far apart to the declutter and keep the east, and the order of the choices is the order of
// the addresses.
// REQ: OA-DSP-040, OA-DSP-106
#[test]
fn targets_far_apart_on_the_map_keep_the_east() {
    let (set, p) = crowd(&[(-200, 30), (190, -40), (7, 0)]);
    let (mut scratch, mut out) = scratch_and_out(3);
    declutter_leaders(&p, &set, &PLAIN, &[], &[], &mut scratch, &mut out);
    assert_eq!(
        out.iter().map(|l| (l.address, l.dir)).collect::<Vec<_>>(),
        [(1, LeaderDir::E), (2, LeaderDir::E), (3, LeaderDir::E)]
    );
}

// The history dots of the second target are its own, in the set's own rows, and a dot that cannot
// be projected is counted.
// REQ: OA-DSP-046
#[test]
fn each_target_draws_its_own_history_and_counts_a_dot_it_cannot_place() {
    let p = proj();
    let c = centre();
    let spot = |dx: i32, dy: i32| {
        let (lat, lon) = oa_display::project::unproject(&p, c.0 + dx * 16, c.1 + dy * 16).unwrap();
        (lat, lon)
    };
    let (a_lat, a_lon) = spot(-100, 0);
    let (b_lat, b_lon) = spot(100, 0);
    let mut a = plain(a_lat, a_lon);
    a.addr = 1;
    a.trail = [(0, 0); MAX_TRAIL];
    let mut b = plain(b_lat, b_lon);
    b.addr = 2;
    b.trail = [(0, 0); MAX_TRAIL];
    // Target a: one dot at (-100, 20). Target b: two dots, at (100, 40) and (100, 60).
    let da = spot(-100, 20);
    let db = [spot(100, 40), spot(100, 60)];
    a.trail[0] = da;
    a.trail_len = 1;
    b.trail[0] = db[0];
    b.trail[1] = db[1];
    b.trail_len = 2;
    let (l, st) = draw(&[a, b], &PLAIN);
    let dots: Vec<(i32, i32)> = (0..l.rects.x0.len())
        .filter(|&i| l.rects.layer[i] == LAYER_TRAIL)
        .map(|i| {
            (
                (l.rects.x0[i] + l.rects.x1[i]) / 2 / 16,
                (l.rects.y0[i] + l.rects.y1[i]) / 2 / 16,
            )
        })
        .collect();
    let near = |got: (i32, i32), dx: i32, dy: i32| {
        let want = ((c.0 / 16) + dx, (c.1 / 16) + dy);
        (got.0 - want.0).abs() <= 1 && (got.1 - want.1).abs() <= 1
    };
    assert_eq!(dots.len(), 3, "{dots:?}");
    assert!(near(dots[0], -100, 20), "{dots:?}");
    assert!(near(dots[1], 100, 40), "{dots:?}");
    assert!(near(dots[2], 100, 60), "{dots:?}");
    assert_eq!(st.trail_dropped, 0);
    // A history position that cannot be projected (the antipode of the centre, which is found by
    // a search about the opposite side of the globe) is counted and the rest are drawn.
    let opposite = (-ORD.0, ORD.1 + 1_800_000_000);
    let antipode = (-120..=120)
        .flat_map(|i| (-120..=120).map(move |j| (i, j)))
        .map(|(i, j)| (opposite.0 + i * 500_000, opposite.1 + j * 500_000))
        .find(|&(lat, lon)| project(&p, lat, lon).is_none())
        .expect("a position the projection cannot place");
    b.trail[1] = antipode;
    let (_, st) = draw(&[a, b], &PLAIN);
    assert_eq!(st.trail_dropped, 1);
}

// The block policy given to the span builder is applied: a symbol-only block has no text, and the
// same target without the policy has its block.
// REQ: OA-DSP-040
#[test]
fn the_span_builder_applies_the_block_policy() {
    let mut t = plain(ORD.0, ORD.1);
    t.addr = 9;
    t.callsign = callsign("AAL9");
    t.alt_ft = NO_ALT;
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &t).unwrap();
    let policy = [TrafficBlockPolicy {
        address: 9,
        detail: TrafficBlockDetail::SymbolOnly,
        flight_callsign: None,
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }];
    let rows = |policy: Option<&[TrafficBlockPolicy]>| {
        let mut spans = block_spans_new(1);
        let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
        build_traffic_spans(
            &mut l,
            &proj(),
            &oa_geo::wgs84(),
            &set,
            &PLAIN,
            policy,
            &mut spans,
        )
        .unwrap();
        block_span(&spans, 0).map_or(0, |(_, n)| n)
    };
    assert!(rows(None) >= 2);
    assert_eq!(rows(Some(&policy)), 0);
}

// REQ: OA-CA-061
#[test]
fn the_ca_inhibited_mark_is_a_tag_at_every_block_level_and_marks_only_named_addresses() {
    assert_eq!(tags_aged(T_CA_INHIBITED, 0), "CI");
    assert!(doubt_tags_present(T_CA_INHIBITED));
    assert!(is_tag_line("CST CI"));
    let mut set = targets_new(8).unwrap();
    for addr in [0xA1, 0xA2, 0xA3] {
        let mut t = plain(ORD.0, ORD.1);
        t.addr = addr;
        assert!(targets_push(&mut set, &t).is_ok());
    }
    assert_eq!(targets_mark(&mut set, &[0xA1, 0xA3], T_CA_INHIBITED), 2);
    assert_eq!(targets_mark(&mut set, &[], T_CA_INHIBITED), 0);
    let cols = targets_columns(&set);
    let marked: Vec<bool> = cols.flags.iter().map(|f| f & T_CA_INHIBITED != 0).collect();
    assert_eq!(marked, [true, false, true]);
}

// REQ: OA-CA-004
#[test]
fn the_radius_cap_mark_is_a_tag_the_shell_sets_and_a_target_cannot_carry() {
    assert_eq!(T_R95_CLAMPED, 1 << 15);
    assert_eq!(tags_aged(T_R95_CLAMPED, 0), "RCAP");
    assert_eq!(tags_aged(T_CA_INHIBITED | T_R95_CLAMPED, 0), "CI RCAP");
    assert!(doubt_tags_present(T_R95_CLAMPED));
    assert!(is_tag_line("CST RCAP"));
    let mut set = targets_new(8).unwrap();
    let mut own = plain(ORD.0, ORD.1);
    own.flags = T_R95_CLAMPED;
    assert!(targets_push(&mut set, &own).is_err());
    for addr in [0xA1, 0xA2, 0xA3] {
        let mut t = plain(ORD.0, ORD.1);
        t.addr = addr;
        assert!(targets_push(&mut set, &t).is_ok());
    }
    assert_eq!(targets_mark(&mut set, &[0xA2], T_R95_CLAMPED), 1);
    let cols = targets_columns(&set);
    let marked: Vec<bool> = cols.flags.iter().map(|f| f & T_R95_CLAMPED != 0).collect();
    assert_eq!(marked, [false, true, false]);
}

// REQ: OA-DSP-146
#[test]
fn unmarking_clears_only_the_named_flag_and_counts_the_targets_that_had_it() {
    let mut set = targets_new(8).unwrap();
    for (addr, flags) in [
        (0xA1, T_CA_INHIBITED | T_TWO_AIRCRAFT),
        (0xA2, T_TWO_AIRCRAFT),
        (0xA3, T_CA_INHIBITED),
        (0xA4, T_CA_INHIBITED),
    ] {
        let mut t = plain(ORD.0, ORD.1);
        t.addr = addr;
        t.flags = flags;
        assert!(targets_push(&mut set, &t).is_ok());
    }
    assert_eq!(targets_unmark(&mut set, T_CA_INHIBITED), 3);
    let flags = targets_columns(&set).flags.to_vec();
    assert_eq!(flags, [T_TWO_AIRCRAFT, T_TWO_AIRCRAFT, 0, 0]);
    // Nothing left to clear: nothing counted, nothing changed.
    assert_eq!(targets_unmark(&mut set, T_CA_INHIBITED), 0);
    assert_eq!(targets_columns(&set).flags.to_vec(), flags);
    assert_eq!(targets_unmark(&mut set, T_TWO_AIRCRAFT), 2);
    assert_eq!(targets_columns(&set).flags.to_vec(), [0, 0, 0, 0]);
}

/// Draws `ts` through the full-block build and returns the frame's rows and counts.
fn draw_all(ts: &[Target]) -> (DisplayList, TrafficStats) {
    let mut set = targets_new(ts.len().max(1)).unwrap();
    for t in ts {
        targets_push(&mut set, t).unwrap();
    }
    let st = PLAIN;
    let mut l = list_new(traffic_caps(targets_capacity(&set), &st).unwrap()).unwrap();
    let stats = build_traffic(&mut l, &proj(), &oa_geo::wgs84(), &set, &st).unwrap();
    (l, stats)
}

fn code_at(code: u16, addr: u32, dlat: i32) -> Target {
    let mut t = with_code(code);
    t.addr = addr;
    t.lat_e7 += dlat;
    t
}

fn dup_rows(l: &DisplayList) -> usize {
    texts_of(l).iter().filter(|(t, _, _)| t == "DUP").count()
}

// REQ: OA-DSP-119
#[test]
fn two_tracks_on_one_discrete_code_both_carry_dup_and_are_counted() {
    let (l, st) = draw_all(&[
        code_at(0o4021, 1, 0),
        code_at(0o4021, 2, 20_000),
        code_at(0o4022, 3, 40_000),
    ]);
    assert_eq!(st.duplicate_code_tracks, 2);
    assert_eq!(dup_rows(&l), 2);
    assert_eq!(st.drawn, 3);
    // A third track on the code makes three.
    let (_, st) = draw_all(&[
        code_at(0o4021, 1, 0),
        code_at(0o4021, 2, 20_000),
        code_at(0o4021, 3, 40_000),
    ]);
    assert_eq!(st.duplicate_code_tracks, 3);
}

// All of the block's tags at once: the red alert row `CA LA ALT` above the block and, in the tag
// line, `CI DUP`; none replaces another, and each is counted once.
// REQ: OA-DSP-101, OA-DSP-118, OA-DSP-119, OA-CA-061
#[test]
fn ca_la_alt_ci_and_dup_all_show_on_one_block() {
    let mut set = targets_new(2).unwrap();
    for (addr, dlat) in [(1_u32, 0), (2, 20_000)] {
        let mut t = code_at(0o4021, addr, dlat);
        t.callsign = callsign("AAL1");
        t.alt_ft = 35_000;
        targets_push(&mut set, &t).unwrap();
    }
    assert_eq!(targets_mark(&mut set, &[1], T_CA_INHIBITED), 1);
    let on = AlertState::Acknowledged;
    let alerts = [BlockAlertMark {
        address: 1,
        conflict: on,
        terrain: on,
        altitude: on,
        route: AlertState::None,
        sua: AlertState::None,
        conflict_grade: 0,
    }];
    let mut spans = block_spans_new(2);
    let mut l = list_new(traffic_caps(2, &PLAIN).unwrap()).unwrap();
    let st = build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &BlockMarks {
            alerts: &alerts,
            flash: Flash::Static,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    let rows: Vec<String> = texts_of(&l).into_iter().map(|t| t.0).collect();
    assert!(rows.iter().any(|r| r == "CA LA ALT"), "{rows:?}");
    assert!(rows.iter().any(|r| r == "CI DUP"), "{rows:?}");
    assert!(rows.iter().any(|r| r == "DUP"), "the other track: {rows:?}");
    assert_eq!(
        (
            st.alert_tags,
            st.altitude_deviation_tracks,
            st.duplicate_code_tracks
        ),
        (1, 1, 2)
    );
}

// REQ: OA-DSP-119
#[test]
fn a_frame_without_a_duplicate_is_identical_to_the_frame_before_the_mark_existed() {
    // Same codes shared only where a duplicate does not count: block codes, 1200 and the
    // emergency codes, an unknown code, a stale code, a conflicting code.
    let mut stale = code_at(0o4021, 5, 80_000);
    stale.ident_age_s = DUP_MAX_AGE_S + 1;
    let mut unknown = plain(ORD.0, ORD.1);
    unknown.addr = 6;
    let ts = [
        code_at(0o4100, 1, 0),
        code_at(0o4100, 2, 20_000),
        code_at(0o1200, 3, 40_000),
        code_at(0o1200, 4, 60_000),
        code_at(0o4021, 7, 100_000),
        stale,
        unknown,
    ];
    let (l, st) = draw_all(&ts);
    assert_eq!(st.duplicate_code_tracks, 0);
    assert_eq!(dup_rows(&l), 0);
    // Without the repeated 4021 the digest of the rest is the same drawing.
    let (l2, _) = draw_all(&ts);
    assert_eq!(texts_of(&l), texts_of(&l2));
    for e in [
        0o7500u16, 0o7600, 0o7700, 0o1200, 0o1202, 0o1203, 0o1255, 0o1277,
    ] {
        let (_, st) = draw_all(&[code_at(e, 1, 0), code_at(e, 2, 20_000)]);
        assert_eq!(st.duplicate_code_tracks, 0, "{e:o}");
    }
}

// REQ: OA-DSP-119
#[test]
fn the_duplicate_mark_changes_only_the_tag_line_and_clears_with_the_frame() {
    let mut set = targets_new(4).unwrap();
    targets_push(&mut set, &code_at(0o4021, 1, 0)).unwrap();
    targets_push(&mut set, &code_at(0o4021, 2, 20_000)).unwrap();
    let cp = targets_checkpoint(&set).unwrap();
    // The checkpoint carries the code counts: it draws the same two marks.
    let st = PLAIN;
    let mut l = list_new(traffic_caps(targets_capacity(&cp), &st).unwrap()).unwrap();
    let stats = build_traffic(&mut l, &proj(), &oa_geo::wgs84(), &cp, &st).unwrap();
    assert_eq!(stats.duplicate_code_tracks, 2);
    targets_clear(&mut set);
    targets_push(&mut set, &code_at(0o4021, 1, 0)).unwrap();
    let mut l = list_new(traffic_caps(targets_capacity(&set), &st).unwrap()).unwrap();
    let stats = build_traffic(&mut l, &proj(), &oa_geo::wgs84(), &set, &st).unwrap();
    assert_eq!(stats.duplicate_code_tracks, 0);
    // The mark is drawn at every detail level, as a doubt tag.
    let (l, _) = draw_detail_pair(TrafficBlockDetail::SymbolOnly);
    assert_eq!(dup_rows(&l), 2);
    let (l, _) = draw_detail_pair(TrafficBlockDetail::AltitudeOnly);
    assert_eq!(dup_rows(&l), 2);
    // A target may not bring the bit itself.
    let mut t = plain(ORD.0, ORD.1);
    t.flags = T_DUPLICATE_CODE;
    assert!(targets_push(&mut set, &t).is_err());
}

fn draw_detail_pair(detail: TrafficBlockDetail) -> (DisplayList, TrafficStats) {
    let mut ts = [code_at(0o4021, 1, 0), code_at(0o4021, 2, 20_000)];
    if detail == TrafficBlockDetail::AltitudeOnly {
        for t in &mut ts {
            t.alt_ft = 12_000;
        }
    }
    let mut set = targets_new(2).unwrap();
    for t in &ts {
        targets_push(&mut set, t).unwrap();
    }
    let policy: Vec<_> = ts
        .iter()
        .map(|t| TrafficBlockPolicy {
            address: t.addr,
            detail,
            flight_callsign: None,
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            identity_claims: 0,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        })
        .collect();
    let st = PLAIN;
    let mut l = list_new(traffic_caps(targets_capacity(&set), &st).unwrap()).unwrap();
    let stats =
        build_traffic_with_policy(&mut l, &proj(), &oa_geo::wgs84(), &set, &st, Some(&policy))
            .unwrap();
    (l, stats)
}

// REQ: OA-DSP-041
#[test]
fn the_notices_are_drawn_at_the_notice_size_asked_for_and_today_is_the_default() {
    let mut set = targets_new(1).unwrap();
    let t = plain(ORD.0, ORD.1);
    assert!(targets_push(&mut set, &t).is_ok());
    assert!(targets_push(&mut set, &t).is_err());
    let draw = |notice_px: Option<u8>| {
        let mut spans = block_spans_new(1);
        let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
        build_traffic_marked(
            &mut l,
            &proj(),
            &oa_geo::wgs84(),
            &set,
            &PLAIN,
            &mut spans,
            &BlockMarks {
                notice_px,
                ..BlockMarks::default()
            },
        )
        .unwrap();
        l
    };
    let notice_size = |l: &DisplayList| {
        let i = texts_of(l)
            .iter()
            .position(|t| t.0.starts_with("TARGETS NOT DRAWN"))
            .unwrap();
        l.texts.size[i]
    };
    let (none, today, big) = (draw(None), draw(Some(12)), draw(Some(17)));
    assert_eq!(none, today);
    assert_eq!(notice_size(&none), 12);
    assert_eq!(notice_size(&big), 17);
}

// REQ: OA-DSP-041
#[test]
fn the_notice_rows_sit_where_the_notice_size_puts_them_by_number() {
    let mut set = targets_new(1).unwrap();
    assert!(targets_push(&mut set, &plain(ORD.0, ORD.1)).is_ok());
    assert!(targets_push(&mut set, &plain(ORD.0, ORD.1)).is_err());
    let draw = |notice_px: Option<u8>| {
        let mut spans = block_spans_new(1);
        let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
        build_traffic_marked(
            &mut l,
            &proj(),
            &oa_geo::wgs84(),
            &set,
            &PLAIN,
            &mut spans,
            &BlockMarks {
                notice_px,
                ..BlockMarks::default()
            },
        )
        .unwrap();
        let i = texts_of(&l)
            .iter()
            .position(|t| t.0.starts_with("TARGETS NOT DRAWN"))
            .unwrap();
        l.texts.y[i]
    };
    // The proj() frame is 600 px high. Row 0 is 22 px from the bottom (22 + 5 * 7 / 6 = 27 at 17 px).
    assert_eq!(draw(None), (600 - 22) * 16);
    assert_eq!(draw(Some(17)), (600 - 27) * 16);
}

// REQ: OA-DSP-126
#[test]
fn the_rte_tag_follows_alt_and_a_frame_without_it_is_unchanged() {
    let (none, unack, ack) = (
        AlertState::None,
        AlertState::Unacknowledged,
        AlertState::Acknowledged,
    );
    let with = |conflict, altitude, route| BlockAlertMark {
        address: 1,
        conflict,
        terrain: AlertState::None,
        altitude,
        route,
        sua: AlertState::None,
        conflict_grade: 0,
    };
    let rows = |m: BlockAlertMark, f: Flash| -> (Vec<String>, u32, u32) {
        let (l, st, _) = draw_marked(&[m], f);
        let tags = texts_of(&l)
            .into_iter()
            .filter(|t| t.2 == pal::ALERT)
            .map(|t| t.0.trim().to_owned())
            .filter(|t| t.contains("CA") || t.contains("ALT") || t.contains("RTE"))
            .collect();
        (tags, st.alert_tags, st.altitude_deviation_tracks)
    };
    // After ALT, beside CA, never in place of either; the altitude count is not the route's.
    assert_eq!(
        rows(with(unack, unack, unack), Flash::Static),
        (vec!["CA ALT RTE".to_owned()], 1, 1)
    );
    assert_eq!(
        rows(with(none, none, ack), Flash::Static),
        (vec!["RTE".to_owned()], 1, 0)
    );
    assert_eq!(rows(with(unack, none, ack), Flash::Static).0, ["CA RTE"]);
    // The off phase leaves out an unacknowledged tag and keeps an acknowledged one.
    assert_eq!(
        rows(with(none, none, unack), Flash::Off).0,
        Vec::<String>::new()
    );
    assert_eq!(rows(with(none, none, ack), Flash::Off).0, ["RTE"]);
    // No route mark: the picture is the one drawn with no altitude or route mark at all.
    let plain = draw_marked(&[with(unack, none, none)], Flash::Static).0;
    let before = draw_marked(&[mark(1, unack, none)], Flash::Static).0;
    assert_eq!(texts_of(&plain), texts_of(&before));
}

/// Two targets with long rows (a Mode A line, 18 characters) 100 px apart, and a third far away.
fn long_rows(spots: &[(i32, i32)]) -> (TargetSet, Projection) {
    let p = proj();
    let c = centre();
    let mut set = targets_new(spots.len()).unwrap();
    for (k, (dx, dy)) in spots.iter().enumerate() {
        let (lat, lon) = oa_display::project::unproject(&p, c.0 + dx * 16, c.1 + dy * 16).unwrap();
        let mut t = moving();
        t.lat_e7 = lat;
        t.lon_e7 = lon;
        t.addr = 10 + k as u32;
        targets_push(&mut set, &t).unwrap();
    }
    (set, p)
}

fn overlaps_with(set: &TargetSet, p: &Projection, leaders: &[BlockLeader]) -> (u32, BlockSpans) {
    let mut spans = block_spans_new(targets_len(set));
    let mut l = list_new(traffic_caps(targets_len(set), &DEFAULT_STYLE).unwrap()).unwrap();
    build_traffic_marked(
        &mut l,
        p,
        &oa_geo::wgs84(),
        set,
        &DEFAULT_STYLE,
        &mut spans,
        &BlockMarks {
            leaders,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    (block_row_overlaps(&l, &spans), spans)
}

// The declutter measured every block as a 60 px box, so two blocks whose long rows run into each
// other were both kept east. With the measured extent one of them turns away.
// REQ: OA-DSP-040, OA-DSP-106
#[test]
fn the_declutter_keeps_blocks_with_long_rows_from_running_into_each_other() {
    let (set, p) = long_rows(&[(0, 0), (100, 0)]);
    let (mut scratch, mut out) = scratch_and_out(2);
    let mut spans = block_spans_new(2);
    let mut l = list_new(traffic_caps(2, &DEFAULT_STYLE).unwrap()).unwrap();
    build_traffic_marked(
        &mut l,
        &p,
        &oa_geo::wgs84(),
        &set,
        &DEFAULT_STYLE,
        &mut spans,
        &BlockMarks::default(),
    )
    .unwrap();
    // Blocks with nothing measured are placed by the nominal box: both stay east and collide.
    declutter_leaders(&p, &set, &DEFAULT_STYLE, &[], &[], &mut scratch, &mut out);
    assert_eq!(overlaps_with(&set, &p, &out).0, 1, "{out:?}");
    // Placed by the measured extent, no two blocks meet.
    block_sizes(&l, &spans, &set, &mut scratch);
    declutter_leaders(&p, &set, &DEFAULT_STYLE, &[], &[], &mut scratch, &mut out);
    assert_eq!(overlaps_with(&set, &p, &out).0, 0, "{out:?}");
}

// A block alone, or two far apart, count no overlap, and a pair counts once however many rows meet.
// REQ: OA-DSP-040
#[test]
fn block_row_overlaps_counts_each_pair_of_blocks_once() {
    let (far, p) = long_rows(&[(0, 0), (-300, 200)]);
    assert_eq!(overlaps_with(&far, &p, &[]).0, 0);
    let (near, p) = long_rows(&[(0, 0), (100, 0)]);
    assert_eq!(overlaps_with(&near, &p, &[]).0, 1);
    // Just clear: the second block starts after the first one's longest row (hull edge touching).
    let (clear, p) = long_rows(&[(0, 0), (260, 0)]);
    assert_eq!(overlaps_with(&clear, &p, &[]).0, 0);
}

// The measured box hangs from the same anchor as the nominal one: to the right of an east block, to
// the left of a west one, about the middle of a block above. An odd width shows the rounding.
// REQ: OA-DSP-106
#[test]
fn a_measured_block_box_hangs_from_the_nominal_anchor_by_its_alignment() {
    let nominal = |dir| block_box_px(dir, 1, BLOCK_SIZE);
    let (e, w, n) = (
        nominal(LeaderDir::E),
        nominal(LeaderDir::W),
        nominal(LeaderDir::N),
    );
    assert_eq!(
        block_box_measured(LeaderDir::E, 1, BLOCK_SIZE, 181, 54),
        [e[0], e[1], e[0] + 181, e[1] + 54]
    );
    assert_eq!(
        block_box_measured(LeaderDir::W, 1, BLOCK_SIZE, 181, 54),
        [w[2] - 181, w[1], w[2], w[1] + 54]
    );
    let m = (n[0] + n[2]) / 2;
    assert_eq!(
        block_box_measured(LeaderDir::N, 1, BLOCK_SIZE, 181, 54),
        [(2 * m - 181) / 2, n[1], (2 * m + 181) / 2, n[1] + 54]
    );
    // Concrete figures at the default size, length 1: east starts 14 px right of the symbol.
    assert_eq!(e[0], 14);
    assert_eq!(
        block_box_measured(LeaderDir::E, 1, BLOCK_SIZE, 100, 54),
        [14, e[1], 114, e[1] + 54]
    );
    assert_eq!(
        block_box_measured(LeaderDir::W, 1, BLOCK_SIZE, 100, 54),
        [-114, w[1], -14, w[1] + 54]
    );
    let c = block_box_measured(LeaderDir::N, 1, BLOCK_SIZE, 101, 54);
    assert_eq!((c[0], c[2]), (-50, 50));
}

// The extent of a block is the width of its longest row and the height of its rows, and a target
// with no block has none.
// REQ: OA-DSP-106
#[test]
fn the_measured_extent_of_a_block_is_its_longest_row_by_its_rows() {
    let (set, p) = long_rows(&[(0, 0)]);
    let (mut scratch, _) = scratch_and_out(1);
    let mut spans = block_spans_new(1);
    let mut l = list_new(traffic_caps(1, &DEFAULT_STYLE).unwrap()).unwrap();
    build_traffic_marked(
        &mut l,
        &p,
        &oa_geo::wgs84(),
        &set,
        &DEFAULT_STYLE,
        &mut spans,
        &BlockMarks::default(),
    )
    .unwrap();
    assert_eq!(measured_size(&scratch, 10), None, "nothing measured yet");
    block_sizes(&l, &spans, &set, &mut scratch);
    assert_eq!(
        measured_size(&scratch, 10),
        Some(BlockSize {
            address: 10,
            w: 180,
            h: 54
        })
    );
    assert_eq!(measured_size(&scratch, 11), None);
    // A target with no rows has no extent.
    let none = block_spans_from_rows(&[(0, 0)]);
    block_sizes(&l, &none, &set, &mut scratch);
    assert_eq!(measured_size(&scratch, 10), None);
}

// Two blocks whose hulls overlap but whose rows do not (a short row beside a long one) do not
// count: only intersecting rows do.
// REQ: OA-DSP-040
#[test]
fn block_row_overlaps_needs_intersecting_rows_not_overlapping_hulls() {
    let mut l = list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 8,
        text_bytes: 128,
    })
    .unwrap();
    let mut put = |x: i32, y: i32, s: &str| {
        push_text(&mut l, (x * 16, y * 16), 10, ALIGN_LEFT, pal::TEXT, 0, s).unwrap();
    };
    // Block A: a short row over a long one. Block B: a short row inside A's hull, beside the short
    // row and above the long one.
    put(0, 0, "AAAA");
    put(0, 14, "AAAAAAAAAAAA");
    put(60, 0, "BB");
    let spans = block_spans_from_rows(&[(0, 2), (2, 1)]);
    assert_eq!(block_row_overlaps(&l, &spans), 0);
    // Moving B down onto the long row makes the rows meet.
    let mut l2 = l.clone();
    l2.texts.y[2] = 14 * 16;
    assert_eq!(block_row_overlaps(&l2, &spans), 1);
}

fn draw_stated(
    t: &Target,
    stated: &[BlockEmergency],
) -> Result<(DisplayList, TrafficStats), String> {
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, t).unwrap();
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let mut spans = block_spans_new(1);
    let marks = BlockMarks {
        emergencies: stated,
        ..BlockMarks::default()
    };
    let st = build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &mut spans,
        &marks,
    )
    .map_err(|e| format!("{e:?}"))?;
    Ok((l, st))
}

// Derivation: an emergency the engine states beyond the aircraft's own code (an ADS-B status) is
// drawn as the word of its code in the alert colour and counts as an emergency track; it replaces
// the word of the own code (the stated one stands), leaves the Mode A line saying what the
// aircraft squawks, and changes nothing for another aircraft. A list that is not address-sorted,
// or names a code with no word, is refused.
// REQ: OA-DSP-180
#[test]
fn an_emergency_stated_beyond_the_own_code_draws_its_word_and_leaves_the_mode_a_line() {
    let own = |code: u16| {
        let mut t = plain(ORD.0, ORD.1);
        t.ident = code;
        t.ident_age_s = 4;
        t.ident_state = IDENT_OBSERVED;
        t
    };
    let stated = |code| {
        [BlockEmergency {
            address: 0xA1B2C3,
            code,
        }]
    };
    for (code, word) in [(0o7700, "EMRG"), (0o7600, "RDOF"), (0o7500, "HIJK")] {
        // No code of its own states one.
        for t in [plain(ORD.0, ORD.1), own(0o1200)] {
            let (l, st) = draw_stated(&t, &stated(code)).unwrap();
            let rows = emergency_rows(&l);
            assert_eq!(rows.len(), 1, "{word}");
            assert_eq!((rows[0].0.as_str(), rows[0].2), (word, pal::ALERT));
            assert_eq!(st.emergency_tracks, 1);
            let texts = texts_of(&l);
            assert_eq!(
                texts.iter().any(|(s, _, _)| s == "MODE A 1200 AGE 4s"),
                t.ident == 0o1200,
                "{word}: the line says what is squawked"
            );
        }
    }
    // The stated one stands over a lower code of its own, and the same word is drawn once.
    let (l, st) = draw_stated(&own(0o7600), &stated(0o7500)).unwrap();
    let rows = emergency_rows(&l);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "HIJK");
    assert_eq!(st.emergency_tracks, 1);
    let (l, _) = draw_stated(&own(0o7500), &stated(0o7500)).unwrap();
    assert_eq!(emergency_rows(&l).len(), 1);
    // Another aircraft's entry changes nothing here.
    let other = [BlockEmergency {
        address: 0x000001,
        code: 0o7700,
    }];
    let (l, st) = draw_stated(&plain(ORD.0, ORD.1), &other).unwrap();
    assert!(emergency_rows(&l).is_empty());
    assert_eq!(st.emergency_tracks, 0);
    // Refused: no emergency word for the code, and the list out of order or with a repeat.
    assert!(draw_stated(&plain(ORD.0, ORD.1), &stated(0o1200)).is_err());
    let twice = [
        BlockEmergency {
            address: 5,
            code: 0o7700,
        },
        BlockEmergency {
            address: 5,
            code: 0o7600,
        },
    ];
    assert!(draw_stated(&plain(ORD.0, ORD.1), &twice).is_err());
}

// Derivation: a refusal for a malformed target reads as its reason; the default style is the
// default of the module; a target with an identity state past the last, or an observed one with no
// code or a code past 7777 octal, is refused and counted by reason.
// REQ: OA-DSP-041
#[test]
fn a_malformed_target_is_refused_by_its_reason_and_the_default_style_is_the_module_default() {
    assert_eq!(
        TrafficError::Malformed { what: "x" }.to_string(),
        "target refused and counted: x"
    );
    assert_eq!(TrafficStyle::default(), DEFAULT_STYLE);
    let mut set = targets_new(8).unwrap();
    let mut bad = plain(ORD.0, ORD.1);
    bad.ident_state = IDENT_CONFLICT + 1;
    assert!(matches!(
        targets_push(&mut set, &bad),
        Err(TrafficError::Malformed { .. })
    ));
    let mut bad = plain(ORD.0, ORD.1);
    bad.ident_state = IDENT_OBSERVED;
    bad.ident = NO_IDENT;
    assert!(targets_push(&mut set, &bad).is_err());
    bad.ident = 0o7777 + 1;
    assert!(targets_push(&mut set, &bad).is_err());
    bad.ident = 0o7777;
    bad.ident_age_s = 1;
    assert!(targets_push(&mut set, &bad).is_ok());
    assert_eq!(targets_columns(&set).addr.len(), 1);
}

// Derivation: an observed code with no age on record shows its age as more than the maximum.
// REQ: OA-DSP-041
#[test]
fn an_observed_mode_a_code_with_no_age_on_record_reads_older_than_the_maximum() {
    let mut target = plain(ORD.0, ORD.1);
    target.ident = 0o1234;
    target.ident_age_s = u32::MAX;
    target.ident_state = IDENT_OBSERVED;
    let texts = texts_of(&draw(&[target], &PLAIN).0);
    assert!(texts
        .iter()
        .any(|(text, _, _)| text == "MODE A 1234 AGE >MAXs"));
}

// Derivation: a policy that is not strictly increasing by address (a repeat, or a drop) is refused,
// and so is an altitude-only or symbol-only entry that names a flight's callsign.
// REQ: OA-DSP-041
#[test]
fn a_policy_out_of_order_or_naming_a_callsign_in_a_fallback_mode_is_refused() {
    let mut target = plain(ORD.0, ORD.1);
    target.addr = 2;
    target.alt_ft = 27_000;
    let entry =
        |address: u32, detail: TrafficBlockDetail, callsign: Option<[u8; 8]>| TrafficBlockPolicy {
            address,
            detail,
            flight_callsign: callsign,
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            identity_claims: 0,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        };
    let sym = TrafficBlockDetail::SymbolOnly;
    assert_bad_policy_is_atomic(&target, &[entry(2, sym, None), entry(2, sym, None)]);
    assert_bad_policy_is_atomic(&target, &[entry(3, sym, None), entry(2, sym, None)]);
    assert_bad_policy_is_atomic(
        &target,
        &[entry(
            2,
            TrafficBlockDetail::AltitudeOnly,
            Some(callsign("AAL1")),
        )],
    );
    target.alt_ft = NO_ALT;
    assert_bad_policy_is_atomic(&target, &[entry(2, sym, Some(callsign("AAL1")))]);
}

// Derivation: a leader table that is not strictly increasing by address is refused by the marked
// build, whole.
// REQ: OA-DSP-041
#[test]
fn leaders_out_of_order_are_refused_by_the_marked_build() {
    let mut set = targets_new(2).unwrap();
    targets_push(&mut set, &plain(ORD.0, ORD.1)).unwrap();
    let leaders = [
        BlockLeader {
            address: 5,
            dir: LeaderDir::PREFERENCE[0],
            len: 10,
        },
        BlockLeader {
            address: 5,
            dir: LeaderDir::PREFERENCE[0],
            len: 10,
        },
    ];
    let marks = BlockMarks {
        leaders: &leaders,
        ..BlockMarks::default()
    };
    let mut list = list_new(traffic_caps(2, &PLAIN).unwrap()).unwrap();
    let mut spans = block_spans_new(2);
    assert!(matches!(
        build_traffic_marked(
            &mut list,
            &proj(),
            &oa_geo::wgs84(),
            &set,
            &PLAIN,
            &mut spans,
            &marks
        ),
        Err(DisplayError::BadView(_))
    ));
    assert!(list.lines.x0.is_empty());
}

// Derivation: a block with no text rows (symbol only) has no extent and no overlap, a capacity of
// more targets than the display holds is refused by its text bytes, two capacity sets whose text
// bytes together pass the limit are refused, and declutter places only the first 2048 targets on
// the map.
// REQ: OA-DSP-041
#[test]
fn blocks_without_rows_and_capacities_past_the_limits_are_handled_by_name() {
    let mut target = plain(ORD.0, ORD.1);
    target.addr = 1;
    let policy = [TrafficBlockPolicy {
        address: 1,
        detail: TrafficBlockDetail::SymbolOnly,
        flight_callsign: None,
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }];
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &target).unwrap();
    let mut list = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    let mut spans = block_spans_new(1);
    build_traffic_spans(
        &mut list,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        Some(&policy),
        &mut spans,
    )
    .unwrap();
    assert_eq!(block_row_overlaps(&list, &spans), 0);
    let mut scratch = declutter_scratch_new(1);
    block_sizes(&list, &spans, &set, &mut scratch);
    let mut out = Vec::new();
    declutter_leaders(&proj(), &set, &PLAIN, &[], &[], &mut scratch, &mut out);
    assert_eq!(out.len(), 1);

    // Rows fit the limit up to some count of targets; their text bytes do not.
    let refused: Vec<_> = (1..=14)
        .filter_map(|k| traffic_caps(k * 50_000, &PLAIN).err())
        .collect();
    assert!(refused.iter().any(|e| matches!(
        e,
        DisplayError::TooLarge {
            what: "traffic text bytes",
            ..
        }
    )));
    let big = ListCaps {
        text_bytes: MAX_LIST_TEXT_BYTES,
        ..traffic_caps(1, &PLAIN).unwrap()
    };
    assert!(matches!(
        caps_add(&big, &big),
        Err(DisplayError::TooLarge {
            what: "text bytes",
            ..
        })
    ));

    let n = 2049;
    let mut many = targets_new(n).unwrap();
    for i in 0..n as u32 {
        let mut t = plain(ORD.0, ORD.1);
        t.addr = i + 1;
        targets_push(&mut many, &t).unwrap();
    }
    let mut scratch = declutter_scratch_new(n);
    let mut out = Vec::new();
    declutter_leaders(&proj(), &many, &PLAIN, &[], &[], &mut scratch, &mut out);
    assert_eq!(out.len(), 2048);
}

// Derivation: a list one row short at any row of any table is refused by the push that needs the
// row, for targets that coast, are uncertain, carry an alert tag and a single-source tick.
// REQ: OA-DSP-041
#[test]
fn a_list_short_by_any_row_is_refused_at_the_row_that_needs_it() {
    let mut a = plain(ORD.0, ORD.1);
    a.addr = 1;
    a.flags = T_COAST | T_UNCERTAIN;
    a.r95_m = 500.0;
    a.alt_ft = 12_000;
    a.gs_dkt = 2500;
    a.track_ddeg = 900;
    a.callsign = callsign("AAL1");
    let mut b = plain(ORD.0 + 100_000, ORD.1);
    b.addr = 2;
    b.alt_ft = 8_000;
    let mut set = targets_new(2).unwrap();
    targets_push(&mut set, &a).unwrap();
    targets_push(&mut set, &b).unwrap();
    let alerts = [BlockAlertMark {
        address: 1,
        conflict: AlertState::Unacknowledged,
        conflict_grade: 0,
        terrain: AlertState::None,
        sua: AlertState::None,
        altitude: AlertState::None,
        route: AlertState::None,
    }];
    let sources = [
        BlockSource {
            address: 1,
            source: TrackSource::AdsbOnly,
        },
        BlockSource {
            address: 2,
            source: TrackSource::BeaconOnly,
        },
    ];
    let marks = BlockMarks {
        alerts: &alerts,
        sources: &sources,
        ..BlockMarks::default()
    };
    let p = proj();
    let ell = oa_geo::wgs84();
    let full = traffic_caps(2, &PLAIN).unwrap();
    let mut l = list_new(full).unwrap();
    let mut spans = block_spans_new(2);
    build_traffic_marked(&mut l, &p, &ell, &set, &PLAIN, &mut spans, &marks).unwrap();
    let used = [
        l.lines.x0.len(),
        l.rects.x0.len(),
        l.circles.x.len(),
        l.texts.x.len(),
    ];
    for (table, rows) in used.iter().enumerate() {
        for k in 0..*rows {
            let caps = match table {
                0 => ListCaps { lines: k, ..full },
                1 => ListCaps { rects: k, ..full },
                2 => ListCaps { circles: k, ..full },
                _ => ListCaps { texts: k, ..full },
            };
            let mut l = list_new(caps).unwrap();
            let mut spans = block_spans_new(2);
            let r = build_traffic_marked(&mut l, &p, &ell, &set, &PLAIN, &mut spans, &marks);
            assert!(
                matches!(r, Err(DisplayError::Full { .. })),
                "table {table} rows {k}: {r:?}"
            );
        }
    }
}

// Derivation: a target past the pole is refused when it is pushed, and counted as refused.
// REQ: OA-DSP-041
#[test]
fn a_position_past_the_pole_is_refused_when_it_is_pushed() {
    let mut set = targets_new(2).unwrap();
    let mut far = plain(900_000_001, 0);
    far.addr = 1;
    assert_eq!(
        targets_push(&mut set, &far),
        Err(TrafficError::Malformed {
            what: "position outside the globe"
        })
    );
    assert_eq!(targets_columns(&set).addr.len(), 0);
}

// Derivation: an uncertainty circle whose far point is the antipode of the projection centre cannot
// be placed by the projection, so the circle is counted as failed and the target is still drawn;
// the projection turns longitude by n (1.0034 on the equator), so that is 6378137 * pi / n metres,
// about 19 970 326 m, east of a target at the centre; the radii about it are tried.
// REQ: OA-DSP-041
#[test]
fn an_uncertainty_circle_ending_at_the_antipode_of_the_centre_is_counted_as_failed() {
    let p = projection_new(0, 0, 20.0, 800, 600, 0).unwrap();
    let mut failed = 0;
    for k in 0..60 {
        let mut set = targets_new(1).unwrap();
        let mut t = plain(0, 0);
        t.flags = T_UNCERTAIN;
        t.r95_m = 19_970_300.0 + 2.0 * k as f32;
        targets_push(&mut set, &t).unwrap();
        let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
        let st = build_traffic(&mut l, &p, &oa_geo::wgs84(), &set, &PLAIN).unwrap();
        assert_eq!(st.drawn, 1);
        failed += st.circle_failed;
    }
    assert!(failed >= 1, "{failed}");
}
