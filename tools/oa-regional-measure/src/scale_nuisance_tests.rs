//! Exact-value tests of the nuisance measurement (OA-REG-084).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::type_complexity
)]

use crate::scale_nuisance::*;
use crate::scale_rate_dump::rate_stats_text;
use oa_ca::Alert;

const S: i64 = 1_000_000_000;

fn config() -> oa_ca::CaConfig {
    let text = synthetic_preset_text();
    let preset = oa_ca::ca_preset_parse(text.as_bytes(), "ZAU").expect("the preset parses");
    crate::surveillance::regional_ca_config(
        crate::surveillance::DEFAULT_SURVEILLANCE_PROFILE,
        Some(&preset),
    )
}

fn fix(time_s: i64, lat_e7: i32, lon_e7: i32, alt_ft: Option<i32>) -> Fix {
    Fix {
        time_ns: time_s * S,
        lat_e7,
        lon_e7,
        alt_ft,
    }
}

fn alert(a: u32, b: u32, start_s: i64, end_s: i64) -> Alert {
    Alert {
        addr_a: a,
        addr_b: b,
        start_ns: start_s * S,
        end_ns: end_s * S,
        peak_ns: start_s * S,
        ttl_first_s: 60.0,
        ttl_peak_s: 60.0,
        h_now_peak_m: 0.0,
        h_miss_peak_m: 0.0,
        min_h_miss_m: 0.0,
        min_v_miss_ft: 0.0,
        h_eff_m: 0.0,
        v_eff_ft: 0.0,
        alt_ft: 0.0,
        lat_e7: 0,
        lon_e7: 0,
        ticks_conflict: 1,
        ticks_current: 0,
        ticks_unevaluated: 0,
        flags: 0,
        ground_either: 0,
        later_ds: 0,
        area_shown: 0,
    }
}

// 0.09 degree of latitude is 10,007.5 m on the sphere of the measurement.
const TEN_KM_E7: i32 = 900_000;

// REQ: OA-REG-084
#[test]
fn the_synthetic_preset_has_5_nm_everywhere_and_3_nm_below_10000_ft_at_each_terminal() {
    let text = synthetic_preset_text();
    assert_eq!(
        text.lines().filter(|l| l.starts_with("volume=")).count(),
        30
    );
    let c = config();
    assert_eq!(c.n_volumes, 30);
    assert_eq!(c.hysteresis_ns, 120 * S); // the hold of OA-CA-076
    assert_eq!(c.look_ahead_ns, 120 * S);
    // Over Kansas, no terminal near: 5 NM and 1,000 ft.
    assert_eq!(
        oa_ca::volume_minima(&c, 390_000_000, -980_000_000, Some(30_000.0)),
        (9260.0, 1000.0)
    );
    // At O'Hare below 10,000 ft: 3 NM; at 10,000 ft exactly, still in the band; above it, 5 NM.
    let ord = (419_800_000, -879_000_000);
    assert_eq!(
        oa_ca::volume_minima(&c, ord.0, ord.1, Some(3_000.0)),
        (5556.0, 1000.0)
    );
    assert_eq!(
        oa_ca::volume_minima(&c, ord.0, ord.1, Some(10_000.0)),
        (5556.0, 1000.0)
    );
    assert_eq!(
        oa_ca::volume_minima(&c, ord.0, ord.1, Some(10_001.0)),
        (9260.0, 1000.0)
    );
}

// REQ: OA-REG-084
#[test]
fn a_degree_of_latitude_is_111_km_and_a_pair_is_judged_at_both_sides_of_each_minimum() {
    let a = fix(0, 390_000_000, -980_000_000, Some(30_000));
    let km = |e7: i32| fix(0, 390_000_000 + e7, -980_000_000, Some(30_000));
    let d = distance_m(&a, &km(TEN_KM_E7));
    assert!((d - 10_007.5).abs() < 1.0, "{d}");
    let c = config();
    // 5 NM is 9,260 m: 832,700 e-7 degree of latitude is 9,259.5 m, 833,000 is 9,262.8 m.
    let at = |e7: i32, dz: i32| {
        let b = Fix {
            alt_ft: Some(30_000 + dz),
            ..km(e7)
        };
        judge_pair(&c, &a, &b).unwrap()
    };
    assert_eq!(at(832_700, 999), (true, true));
    assert_eq!(at(833_000, 999), (false, true));
    assert_eq!(at(832_700, 1000), (false, true));
    // 1.5 times: 13,890 m; 1,249,000 e-7 degree is 13,888 m and 1,250,000 is 13,899 m.
    assert_eq!(at(1_249_000, 1499), (false, true));
    assert_eq!(at(1_250_000, 1499), (false, false));
    assert_eq!(at(1_249_000, 1500), (false, false));
    // An unknown altitude says nothing.
    let unknown = Fix {
        alt_ft: None,
        ..km(0)
    };
    assert_eq!(judge_pair(&c, &a, &unknown), None);
}

// Derivation: as conflict alert, a pair is judged at 3 NM only where both aircraft are in the
// 3 NM volume: 7,408 m apart near O'Hare, at 10,300 and 9,500 ft, one is above its 10,000 ft.
// REQ: OA-REG-084, OA-CA-008
#[test]
fn a_recorded_pair_with_one_aircraft_out_of_the_terminal_volume_is_judged_at_five_miles() {
    let c = config();
    let a = |alt| fix(0, 419_800_000, -879_000_000, Some(alt));
    let b = |alt| fix(0, 420_466_000, -879_000_000, Some(alt));
    for (alts, loss) in [
        ((10_300, 9_500), true),
        ((9_500, 10_300), true),
        ((10_000, 9_500), false),
        ((10_300, 10_400), true),
    ] {
        let (a, b) = (a(alts.0), b(alts.1));
        assert_eq!(judge_pair(&c, &a, &b).unwrap().0, loss, "{alts:?}");
        assert_eq!(loss_ratio(&c, &a, &b).unwrap().0 < 1.0, loss, "{alts:?}");
    }
}

// REQ: OA-REG-084
#[test]
fn nearest_rank_and_the_duration_buckets_are_exact_at_their_edges() {
    let v = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
    assert_eq!(nearest_rank(&v, 50), 5);
    assert_eq!(nearest_rank(&v, 90), 9);
    assert_eq!(nearest_rank(&v, 99), 10);
    assert_eq!(nearest_rank(&v, 100), 10);
    assert_eq!(nearest_rank(&v, 1), 1);
    assert_eq!(nearest_rank(&[], 50), 0);
    assert_eq!(nearest_rank(&[7], 99), 7);
}

fn run_pair(gap_e7: i32, dz: i32) -> String {
    // One pair, alert 10 to 12 s, cleared in the frame at 15 s, recorded `gap_e7` apart.
    let mut n = Nuisance::new(config());
    let (a, b) = (1u32, 2u32);
    for t in 0..=400 {
        n.note_fix(a, fix(t, 390_000_000, -980_000_000, Some(30_000)));
        n.note_fix(
            b,
            fix(t, 390_000_000 + gap_e7, -980_000_000, Some(30_000 + dz)),
        );
        let open = [alert(a, b, 10, t.min(12))];
        let closed = [alert(a, b, 10, 12)];
        match t {
            10..=12 => n.observe(t * S, &open, &[], None),
            15 => n.observe(t * S, &[], &closed, None),
            _ => n.observe(t * S, &[], &[], None),
        }
    }
    n.report(0, false)
}

// REQ: OA-REG-084
#[test]
fn a_two_second_alert_between_aircraft_that_never_meet_is_a_transient_nuisance() {
    let report = run_pair(5_000_000, 3000);
    assert!(
        report.contains("conflict alerts raised 1 (still open at the end 0)"),
        "{report}"
    );
    assert!(report.contains("\nnuisance\t1\t100.00%"), "{report}");
    let row = report
        .lines()
        .find(|l| l.starts_with("nuisance\t"))
        .unwrap();
    let cols: Vec<&str> = row.split('\t').collect();
    // alerts, share, rate, under 3 s, re-raised
    assert_eq!((cols[1], cols[4], cols[5]), ("1", "1", "0"), "{row}");
}

// REQ: OA-REG-084
#[test]
fn an_alert_is_loss_when_the_recorded_pair_loses_separation_in_the_120_s_after_it_cleared() {
    // The pair is 55 km apart in the alert and closes to 780 m, 500 ft apart, at t = 100: inside 5 NM
    // and 1,000 ft, 85 s after the alert cleared.
    let mut n = Nuisance::new(config());
    for t in 0..=300 {
        let gap = if t < 100 { 5_000_000 } else { 70_000 };
        n.note_fix(1, fix(t, 390_000_000, -980_000_000, Some(30_000)));
        n.note_fix(2, fix(t, 390_000_000 + gap, -980_000_000, Some(30_500)));
        match t {
            10..=12 => n.observe(t * S, &[alert(1, 2, 10, t)], &[], None),
            15 => n.observe(t * S, &[], &[alert(1, 2, 10, 12)], None),
            _ => n.observe(t * S, &[], &[], None),
        }
    }
    // The window ends at 135 s: t = 100 is inside it, so loss.
    let report = n.report(0, false);
    let row = report.lines().find(|l| l.starts_with("loss\t")).unwrap();
    assert!(row.starts_with("loss\t1\t100.00%"), "{row}");
    // One second past the window (cleared at 15, +120 = 135, so a loss at 136 does not count).
    let mut late = Nuisance::new(config());
    for t in 0..=300 {
        let gap = if t < 136 { 5_000_000 } else { 70_000 };
        late.note_fix(1, fix(t, 390_000_000, -980_000_000, Some(30_000)));
        late.note_fix(2, fix(t, 390_000_000 + gap, -980_000_000, Some(30_500)));
        match t {
            10..=12 => late.observe(t * S, &[alert(1, 2, 10, t)], &[], None),
            15 => late.observe(t * S, &[], &[alert(1, 2, 10, 12)], None),
            _ => late.observe(t * S, &[], &[], None),
        }
    }
    let report = late.report(0, false);
    assert!(
        report.lines().any(|l| l.starts_with("nuisance\t1\t")),
        "{report}"
    );
}

// REQ: OA-REG-084
#[test]
fn an_alert_for_the_same_pair_within_120_s_of_its_clear_is_a_reraise_and_after_it_is_new() {
    let mut n = Nuisance::new(config());
    for t in 0..=500 {
        n.note_fix(1, fix(t, 390_000_000, -980_000_000, Some(30_000)));
        n.note_fix(2, fix(t, 391_000_000, -980_000_000, Some(34_000)));
    }
    // Alert A 10..12 cleared in the frame at 15. B begins at 135 (120 s after: a re-raise),
    // cleared at 140. C begins at 261 (121 s after B cleared at 140: not).
    let steps: [(i64, Option<(i64, i64)>, Option<(i64, i64)>); 6] = [
        (12, Some((10, 12)), None),
        (15, None, Some((10, 12))),
        (135, Some((135, 135)), None),
        (140, None, Some((135, 135))),
        (261, Some((261, 261)), None),
        (265, None, Some((261, 261))),
    ];
    for (t, open, closed) in steps {
        let o: Vec<Alert> = open.iter().map(|&(s, e)| alert(1, 2, s, e)).collect();
        let c: Vec<Alert> = closed.iter().map(|&(s, e)| alert(2, 1, s, e)).collect();
        n.observe(t * S, &o, &c, None);
    }
    let report = n.report(0, false);
    let row = report.lines().find(|l| l.starts_with("all\t3\t")).unwrap();
    let cols: Vec<&str> = row.split('\t').collect();
    assert_eq!(cols[5], "1", "{report}");
    // Single-cycle alerts last 0 s, two seconds is under 3.
    assert_eq!(cols[4], "3", "{report}");
}

// REQ: OA-REG-084
#[test]
fn an_alert_with_no_recorded_altitude_is_unverifiable_and_one_open_at_the_end_is_counted() {
    let mut n = Nuisance::new(config());
    n.note_fix(1, fix(10, 390_000_000, -980_000_000, None));
    n.note_fix(2, fix(10, 390_000_000, -980_000_000, Some(30_000)));
    n.observe(10 * S, &[alert(1, 2, 10, 10)], &[], None);
    let report = n.report(5, false);
    assert!(
        report.contains("conflict alerts raised 1 (still open at the end 1)"),
        "{report}"
    );
    assert!(
        report
            .lines()
            .any(|l| l.starts_with("unverifiable\t1\t100.00%")),
        "{report}"
    );
    assert!(report.contains("peak live tracks 5"), "{report}");
}

// REQ: OA-REG-084
#[test]
fn a_position_between_two_reports_is_interpolated_when_they_are_30_s_apart_or_less() {
    // A sits still; B passes through A between its two reports, 33 km each side of it.
    let run = |gap_s: i64| {
        let mut n = Nuisance::new(config());
        for t in 0..=gap_s + 5 {
            n.note_fix(1, fix(t, 390_000_000, -980_000_000, Some(30_000)));
        }
        n.note_fix(2, fix(0, 393_000_000, -980_000_000, Some(30_000)));
        n.note_fix(2, fix(gap_s, 387_000_000, -980_000_000, Some(30_000)));
        n.observe(0, &[alert(1, 2, 0, 0)], &[], None);
        n.observe((gap_s + 5) * S, &[alert(1, 2, 0, gap_s + 5)], &[], None);
        n.report(0, false)
    };
    // At 15 s B is at A's latitude, 0 m away.
    assert!(
        run(30).lines().any(|l| l.starts_with("loss\t1\t")),
        "{}",
        run(30)
    );
    // 31 s apart: no position between the reports, and neither report is near A.
    assert!(
        run(31).lines().any(|l| l.starts_with("nuisance\t1\t")),
        "{}",
        run(31)
    );
}

// REQ: OA-REG-084
#[test]
fn a_second_with_no_report_around_it_and_no_altitude_is_not_judged() {
    // Reports of B at 4 s and 40 s, 36 s apart: nothing at 10 s, the alert is unverifiable.
    let mut n = Nuisance::new(config());
    n.note_fix(1, fix(10, 390_000_000, -980_000_000, Some(30_000)));
    n.note_fix(2, fix(4, 390_000_000, -980_000_000, Some(30_000)));
    n.note_fix(2, fix(40, 390_000_000, -980_000_000, Some(30_000)));
    n.observe(10 * S, &[alert(1, 2, 10, 10)], &[], None);
    assert!(n
        .report(0, false)
        .lines()
        .any(|l| l.starts_with("unverifiable\t1\t")));
    // An altitude known at one report only is unknown between them.
    let mut half = Nuisance::new(config());
    half.note_fix(1, fix(10, 390_000_000, -980_000_000, Some(30_000)));
    half.note_fix(2, fix(4, 390_000_000, -980_000_000, Some(30_000)));
    half.note_fix(2, fix(14, 390_000_000, -980_000_000, None));
    half.observe(10 * S, &[alert(1, 2, 10, 10)], &[], None);
    assert!(half
        .report(0, false)
        .lines()
        .any(|l| l.starts_with("unverifiable\t1\t")));
}

fn msaw_alert(addr: u32, start_s: i64, end_s: i64, floor: i32) -> oa_msaw::Alert {
    oa_msaw::Alert {
        addr,
        start_ns: start_s * S,
        end_ns: end_s * S,
        caution_ns: Some(start_s * S),
        warning_ns: None,
        peak: oa_msaw::Grade::Caution,
        lat_e7: 0,
        lon_e7: 0,
        alt_ft: 0.0,
        vrate_fpm: 0.0,
        speed_mps: 0.0,
        worst_margin_ft: 0.0,
        worst_floor_ft: floor,
        worst_kind: oa_msaw::FloorKind::Terrain,
        worst_lat_e7: 0,
        worst_lon_e7: 0,
        worst_radius_m: 0.0,
        worst_k: 0,
        worst_ns: 0,
        worst_flags: 0,
        r95_m: 0.0,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        ttv_min_s: 0.0,
        track_deg: -1,
        worst_kinds: 0,
        cycles: 1,
        flags: 0,
        end_reason: 0,
        protect_ns: 0,
    }
}

// REQ: OA-REG-084
#[test]
fn a_terrain_warning_is_below_when_a_recorded_altitude_in_the_box_is_under_the_floor() {
    let inside = (410_000_000, -870_000_000);
    let mut n = Nuisance::new(config());
    // 499 ft in the box at the alert: below. 500 ft: not below. 400 ft outside the box: unverifiable.
    n.note_fix(1, fix(10, inside.0, inside.1, Some(499)));
    n.note_fix(2, fix(10, inside.0, inside.1, Some(500)));
    n.note_fix(3, fix(10, 430_000_000, inside.1, Some(400)));
    let open = [
        msaw_alert(1, 10, 10, 500),
        msaw_alert(2, 10, 10, 500),
        msaw_alert(3, 10, 10, 500),
    ];
    n.observe(10 * S, &[], &[], Some((&open, &[])));
    let report = n.report(0, true);
    assert!(
        report
            .contains("terrain warnings raised 3 (still open at the end 3, peak grade warning 0)"),
        "{report}"
    );
    for class in ["below", "not below", "unverifiable"] {
        assert!(
            report
                .lines()
                .any(|l| l.starts_with(&format!("{class}\t1\t33.33%"))),
            "{class} {report}"
        );
    }
}

// REQ: OA-REG-084
#[test]
fn the_detail_tables_split_the_alerts_by_altitude_band_flag_and_pair() {
    let mut n = Nuisance::new(config());
    for t in [10, 30, 50, 70] {
        n.note_fix(1, fix(t, 390_000_000, -980_000_000, Some(30_000)));
        n.note_fix(2, fix(t, 395_000_000, -980_000_000, Some(36_000)));
    }
    let mut at = |t: i64, alt_ft: f32, flags: u16, h_eff_m: f32| {
        let mut a = alert(1, 2, t, t);
        a.alt_ft = alt_ft;
        a.flags = flags;
        a.h_eff_m = h_eff_m;
        n.observe(t * S, &[a], &[], None);
    };
    at(10, 2999.0, oa_ca::AF_RATE_UNKNOWN, 9300.0);
    at(30, 3000.0, 0, 9500.0);
    at(50, 9999.0, oa_ca::AF_ALT_UNKNOWN | oa_ca::AF_COAST, 9700.0);
    at(70, f32::NAN, 0, 9900.0);
    let report = n.report(0, false);
    assert!(report.contains("distinct pairs 1; alerts per pair p50 4 p90 4 p99 4 max 4; alerts that are not a re-raise 4\n"), "{report}");
    let row = |label: &str| {
        report
            .lines()
            .find(|l| l.starts_with(label))
            .unwrap_or_else(|| panic!("{label} {report}"))
            .to_string()
    };
    assert_eq!(row("unknown\t"), "unknown\t1\t0\t0\t1\t0\t100.00%");
    assert_eq!(row("below 3,000\t"), "below 3,000\t1\t0\t0\t1\t0\t100.00%");
    assert_eq!(
        row("3,000 to below 10,000\t"),
        "3,000 to below 10,000\t2\t0\t0\t2\t0\t100.00%"
    );
    assert_eq!(
        row("vertical rate unknown\t"),
        "vertical rate unknown\t1\t0\t0\t1\t0\t100.00%"
    );
    assert_eq!(row("coasting\t"), "coasting\t1\t0\t0\t1\t0\t100.00%");
    assert_eq!(
        row("none of these\t"),
        "none of these\t2\t0\t0\t2\t0\t100.00%"
    );
    // The nuisance class's limits: 9,300, 9,500, 9,700 and 9,900 m (the last alert's value was
    // taken at its last frame).
    assert!(
        report.contains("\nnuisance\t9500\t9900\t9900\n"),
        "{report}"
    );
}

// REQ: OA-REG-084
#[test]
fn the_traffic_kind_rows_split_1200_low_and_terminal_alerts_at_their_boundaries() {
    let ord = (419_800_000, -879_000_000);
    let far = (390_000_000, -980_000_000);
    let mut n = Nuisance::new(config());
    // Pair 1/2: at O'Hare, 3,000 ft and 2,000 ft, code 1200 on one. Pair 3/4: far from any
    // terminal at 3,001 ft and 2,000 ft. Pair 5/6: far, 30,000 ft.
    n.note_squawk(1, 0o1200);
    n.note_squawk(3, 0o1201);
    for (addr, (lat, lon), alt) in [
        (1, ord, 3000),
        (2, ord, 2000),
        (3, far, 3001),
        (4, far, 2000),
        (5, far, 30_000),
        (6, far, 30_000),
    ] {
        n.note_fix(addr, fix(10, lat, lon, Some(alt)));
    }
    n.observe(
        10 * S,
        &[
            alert(1, 2, 10, 10),
            alert(3, 4, 10, 10),
            alert(5, 6, 10, 10),
        ],
        &[],
        None,
    );
    let report = n.report(0, false);
    let row = |label: &str| {
        report
            .lines()
            .find(|l| l.starts_with(label))
            .unwrap_or_else(|| panic!("{label} {report}"))
            .split('\t')
            .nth(1)
            .unwrap()
            .to_string()
    };
    assert_eq!(row("either aircraft last reported code 1200"), "1");
    assert_eq!(row("both at or below 3,000 ft"), "1");
    assert_eq!(row("midpoint in a terminal volume"), "1");
    assert_eq!(
        row("1200 or both below 3,000 ft or in a terminal volume"),
        "1"
    );
    assert_eq!(row("none of those"), "2");
}

// REQ: OA-REG-084
#[test]
fn the_time_after_the_last_report_is_split_at_3_s_and_21_s_and_each_gap_is_held_to_60_s() {
    let mut n = Nuisance::new(config());
    // Gaps of 10 s and 100 s (held to 60): total 70 s, past 3 s 7 + 57, past 21 s 0 + 39.
    for t in [0, 10, 110] {
        n.note_fix(1, fix(t, 390_000_000, -980_000_000, Some(1000)));
    }
    n.observe(0, &[], &[], None);
    let report = n.report(0, false);
    assert!(
        report
            .contains("more than 3 s after the last report 91.43%, more than 21 s after 55.71%\n"),
        "{report}"
    );
}

// REQ: OA-REG-084
#[test]
fn the_altitude_difference_bands_and_the_examples_follow_the_recorded_pair() {
    let mut n = Nuisance::new(config());
    // Pair 1/2 is 6,000 ft apart and 1 km apart; pair 3/4 is 5,999 ft apart.
    for (addr, lat, alt) in [
        (0xa1u32, 390_000_000, 20_000),
        (0xa2, 390_090_000, 26_000),
        (0xa3, 400_000_000, 20_000),
        (0xa4, 400_090_000, 25_999),
    ] {
        n.note_fix(addr, fix(700, lat, -980_000_000, Some(alt)));
    }
    let mut a = alert(0xa1, 0xa2, 700, 700);
    a.flags = oa_ca::AF_RATE_UNKNOWN;
    let mut b = alert(0xa3, 0xa4, 700, 700);
    b.flags = oa_ca::AF_RATE_UNKNOWN;
    n.observe(0, &[], &[], None);
    n.observe(700 * S, &[a, b], &[], None);
    let report = n.report(0, false);
    assert!(report.contains("\n3,000 to under 6,000\t1\t"), "{report}");
    assert!(report.contains("\n6,000 to under 12,000\t1\t"), "{report}");
    assert!(
        report.contains("\n0000a1\t0000a2\t700\t1001\t6000\tnuisance\n"),
        "{report}"
    );
}

/// Writes a clip of a minute of two aircraft `apart_e7` of latitude apart at the same altitude,
/// flying east together at 450 kt, and returns its folder, named with `name`, and its path.
fn pair_clip(name: &str, apart_e7: i32) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("oa_nuisance_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let clip = dir.join("hour.clip");
    let base = 1_893_456_780_000_000_000i64;
    let mut bytes = Vec::new();
    for second in 0..60_i64 {
        let time = base + second * S;
        let lon = -980_000_000 + i32::try_from(second).unwrap() * 26_800;
        let rows = [
            crate::recordings::test_support::valid_adsb_row(time, 0x00a0_0001, 390_000_000, lon),
            crate::recordings::test_support::valid_adsb_row(
                time,
                0x00a0_0002,
                390_000_000 + apart_e7,
                lon,
            ),
        ];
        let frame = crate::recordings::test_support::adsb_frame(
            1,
            0,
            u64::try_from(second).unwrap() + 1,
            time,
            None,
            0,
            &rows,
        )
        .unwrap();
        bytes.extend(crate::recordings::test_support::encode_adsb_frame(&frame).unwrap());
    }
    std::fs::write(&clip, bytes).unwrap();
    (dir, clip)
}

// The preset given to a run is the one it judges by: two aircraft 11 km apart are outside the 5 NM
// of the synthetic one and inside 12 km, and a preset of another facility is refused.
// REQ: OA-REG-084
#[test]
fn a_run_takes_the_preset_it_is_given_in_place_of_the_synthetic_one() {
    let (dir, clip) = pair_clip("preset", 990_000);
    let run = |preset: Option<&str>| {
        let setup = ClipSetup {
            preset,
            ..ClipSetup::default()
        };
        run_clip_windowed(&clip, false, &[], None, None, &setup)
    };
    let wide = synthetic_preset_text().replace(",9260,1000", ",12000,1000");
    let synthetic = run(None).unwrap();
    let given = run(Some(&wide)).unwrap();
    let elsewhere = run(Some(&wide.replace("facility=ZAU", "facility=ZNY")));
    std::fs::remove_dir_all(&dir).unwrap();
    for (report, minima, alerts) in [
        (&synthetic.0, "default 9260 m / 1000 ft", "alerts raised 0 "),
        (&given.0, "default 12000 m / 1000 ft", "alerts raised 1 "),
    ] {
        assert!(report.contains(minima), "{report}");
        assert!(report.contains(alerts), "{report}");
    }
    assert!(elsewhere.unwrap_err().starts_with("conflict-alert preset:"));
}

// Two aircraft 3 km apart: the clip is streamed through the runtime, the session alerts on the 5 NM
// preset, and the measurement judges the pair by address on the recorded reports.
// REQ: OA-REG-084
#[test]
fn a_clip_file_with_a_close_pair_gives_one_loss_alert_judged_by_address() {
    let (dir, clip) = pair_clip("clip", 270_000);
    let (report, list, _, events) = run_clip_probed(&clip, false, &[], None).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(
        report.contains("== nuisance measurement (row w2-01) =="),
        "{report}"
    );
    assert!(
        report.contains("window 0.0167 h, 2 distinct aircraft"),
        "{report}"
    );
    assert!(
        report.contains("default 9260 m / 1000 ft, 30 ordered volumes"),
        "{report}"
    );
    assert!(report.contains("conflict alerts raised 1 "), "{report}");
    assert!(
        report.lines().any(|l| l.starts_with("loss\t1\t")),
        "{report}"
    );
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), 2, "{list}");
    assert_eq!(
        lines[0],
        "addr_a\taddr_b\tstart_s\tend_s\tclass\tflags\tdz_ft\th_m\tloss_first_s\tloss_open_s\tflags_first\tvfr_both\tlow_far\tform_max_s\treraise\talt_a_ft\talt_b_ft\trate_a_fpm\trate_b_fpm\tttl_first_s"
    );
    assert!(
        lines[1].starts_with("a00001\ta00002\t1893456781\t"),
        "{list}"
    );
    assert!(lines[1].contains("\tloss\t"), "{list}");
    assert!(lines[1].contains("\t0\t300"), "{list}");
    // The pair is in loss from the alert's first second, and the seconds in loss are counted.
    let cols: Vec<&str> = lines[1].split('\t').collect();
    assert_eq!(cols.len(), 20, "{list}");
    // Level at one altitude; no rate, since the reports do not reach 10 s before the first cycle.
    assert_eq!(cols[15], cols[16], "{list}");
    assert!(cols[15].parse::<i32>().unwrap() > 1_000, "{list}");
    assert_eq!(cols[17..], ["", "", "0.0"], "{list}");
    assert_eq!(cols[8], cols[2], "{list}");
    assert!(cols[9].parse::<u32>().unwrap() > 50, "{list}");
    let lines: Vec<&str> = events.lines().collect();
    assert_eq!(lines.len(), 2, "{events}");
    assert!(lines[1].starts_with("a00001\ta00002\t18934567"), "{events}");
    // The pair is 3 km apart at the same altitude from the first second, so the event is the
    // whole run and its deepest second is 3,002 m of 9,260.
    assert!(lines[1].contains("\t0.3"), "{events}");
    // Open seconds, open at onset and the lead close the line; the alert opens with the second
    // report, so it is open for nearly every second of the loss, and not at onset.
    let columns: Vec<&str> = lines[1].split('\t').collect();
    assert_eq!(columns.len(), 14, "{events}");
    let open: u32 = columns[11].parse().unwrap();
    assert!((50..60).contains(&open), "{events}");
    assert_eq!((columns[12], columns[13]), ("0", ""), "{events}");
}

fn trace_row(
    address: u32,
    alt_ft: f32,
    rate_fpm: f32,
    bound_fpm: u16,
    report_rate_q4: i16,
) -> crate::surveillance::TraceRow {
    crate::surveillance::TraceRow {
        time_ns: 0,
        address,
        alt_ft,
        rate_fpm,
        flags: 0,
        alt_age_ds: 30,
        bound_fpm,
        report_rate_q4,
        tracker_rate_q4: 0,
        tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
        outcome: 0,
    }
}

// REQ: OA-CA-065
#[test]
fn the_trace_of_a_pair_gives_the_ranges_the_closing_and_the_time_to_the_minimum() {
    // B 5,000 ft above A. A holds a known 1,000 ft/min with the 500 drift, so it may climb at 1,500;
    // B has no rate known and reported -300 ft/min (q4 -75) with 3,930 of margin growth: its range is
    // -300 - 1,000 - 3,930 to -300 + 1,000 + 3,930, so it may descend at 5,230. Together 6,730 ft/min.
    let rows = [
        trace_row(1, 4_000.0, 1_000.0, 500, oa_ca::NO_REPORT_RATE),
        trace_row(2, 9_000.0, f32::NAN, 3_930, -75),
    ];
    let line = trace_line("id", 3, (1, 2), &rows, None);
    assert!(
        line.contains("A[alt 4000 known_rate 1000 drift 500 range 500..1500"),
        "{line}"
    );
    assert!(
        line.contains("B[alt 9000 rate_unknown range -5230..4630"),
        "{line}"
    );
    assert!(line.contains("reported -300 margin_growth 3930"), "{line}");
    assert!(line.contains("dz 5000 fastest_closing_fpm 6730"), "{line}");
    // 4,000 ft to go at 6,730 ft/min is 35.6 s.
    assert!(line.contains("s_to_1000ft 35.6"), "{line}");
    assert!(line.ends_with("alert[none]\n"), "{line}");
    // Two aircraft that cannot close: never. A pair with a row missing says so.
    let level = [
        trace_row(1, 4_000.0, 0.0, 0, oa_ca::NO_REPORT_RATE),
        trace_row(2, 9_000.0, 0.0, 0, oa_ca::NO_REPORT_RATE),
    ];
    assert!(trace_line("id", 0, (1, 2), &level, None).contains("s_to_1000ft never"));
    assert!(trace_line("id", 0, (1, 3), &level, None).contains("no row for one of the pair"));
}

// REQ: OA-CA-065
#[test]
fn the_rate_statistics_text_names_each_figure_and_none_for_an_empty_session() {
    let empty = rate_stats_text(&crate::rate_stats::RateStats::default());
    assert!(
        empty.contains("0 pairs of reports of one aircraft"),
        "{empty}"
    );
    assert!(
        empty.contains("all gaps\t0\tnone\tnone\tnone\tnone\t0"),
        "{empty}"
    );
    let mut r = crate::rate_stats::RateStats::default();
    r.note_pair(0, Some(0), 5 * S, Some(500));
    let text = rate_stats_text(&r);
    // 100 ft/min per s is the bin 10: its upper edge is 110.
    assert!(
        text.contains("all gaps\t1\t110\t110\t110\t110\t100"),
        "{text}"
    );
    assert!(text.contains("gap over 2 s to 6 s\t1\t110"), "{text}");
    assert!(text.contains("p50 6 p90 6 p99 6 p99.9 6"), "{text}");
}

/// The count of the category table row that starts with `name`.
fn category_count(report: &str, name: &str) -> usize {
    let row = report
        .lines()
        .find(|l| l.starts_with(&format!("{name}\t")))
        .unwrap_or_else(|| panic!("no category {name}: {report}"));
    row.split('\t').nth(1).unwrap().parse().unwrap()
}

/// One pair recorded `gap_e7` and `dz` ft apart for 400 s, and the alerts `(start, last, cleared,
/// flags)` it had, in seconds; the report.
fn run_alerts(spec: &[(i64, i64, i64, u16)], gap_e7: i32, dz: i32) -> String {
    let mut n = Nuisance::new(config());
    for t in 0..=400 {
        n.note_fix(1, fix(t, 390_000_000, -980_000_000, Some(30_000)));
        n.note_fix(
            2,
            fix(t, 390_000_000 + gap_e7, -980_000_000, Some(30_000 + dz)),
        );
        let mut open = Vec::new();
        let mut closed = Vec::new();
        for &(start, last, clear, flags) in spec {
            let mut a = alert(1, 2, start, t.min(last));
            a.flags = flags;
            if (start..=last).contains(&t) {
                open.push(a);
            } else if t == clear {
                a.end_ns = last * S;
                closed.push(a);
            }
        }
        n.observe(t * S, &open, &closed, None);
    }
    n.report(0, false)
}

// REQ: OA-REG-103
#[test]
fn the_nuisance_categories_are_named_with_their_rules() {
    let report = run_alerts(&[(10, 40, 45, 0)], 5_000_000, 3000);
    for name in CATEGORY_NAMES {
        assert!(
            report.lines().any(|l| l.starts_with(&format!("{name}\t"))),
            "{name}: {report}"
        );
    }
    assert!(
        report.contains("nuisance categories (the FAA's seven"),
        "{report}"
    );
    assert_eq!(CATEGORY_NAMES.len(), 9);
}

// REQ: OA-REG-103
#[test]
fn a_long_alert_for_a_pair_that_never_met_needs_no_action() {
    let report = run_alerts(&[(10, 40, 45, 0)], 5_000_000, 3000);
    assert_eq!(category_count(&report, "no action needed"), 1, "{report}");
    assert_eq!(category_count(&report, "obnoxious (short)"), 0, "{report}");
}

// REQ: OA-REG-103
#[test]
fn an_alert_of_under_20_s_that_was_not_needed_is_obnoxious() {
    let report = run_alerts(&[(10, 25, 30, 0)], 5_000_000, 3000);
    assert_eq!(category_count(&report, "obnoxious (short)"), 1, "{report}");
    assert_eq!(category_count(&report, "no action needed"), 0, "{report}");
}

// REQ: OA-REG-103
#[test]
fn a_doubt_flag_makes_it_a_tracking_error_and_the_second_within_120_s_a_repeat() {
    let report = run_alerts(&[(10, 40, 45, oa_ca::AF_COAST)], 5_000_000, 3000);
    assert_eq!(category_count(&report, "tracking error"), 1, "{report}");
    let report = run_alerts(&[(10, 40, 45, 0), (100, 130, 135, 0)], 5_000_000, 3000);
    assert_eq!(category_count(&report, "no action needed"), 1, "{report}");
    assert_eq!(category_count(&report, "repeat"), 1, "{report}");
}

// REQ: OA-REG-103
#[test]
fn the_report_breaks_the_tracking_errors_down_by_cause_and_open_alerts_per_frame() {
    // A coast alone, open for 31 of the 401 frames; and the same with the tracker's flag for one
    // aircraft, which comes first.
    let report = run_alerts(&[(10, 40, 45, oa_ca::AF_COAST)], 5_000_000, 3000);
    let row = |name: &str| {
        report
            .lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_else(|| panic!("{name}: {report}"))
            .to_owned()
    };
    assert!(row("coast or extrapolation").contains("\t1\t100.00%\t1\t0.077\t100.00%\t1"));
    assert!(row("one aircraft").contains("\t0\t0.00%\t0\t0.000\t0.00%\t0"));
    assert!(row("all open alerts\t\t").contains("\t0.077\t100.00%\t1"));
    let flagged = oa_ca::AF_COAST | oa_ca::AF_SAME_AIRCRAFT;
    let report = run_alerts(&[(10, 40, 45, flagged)], 5_000_000, 3000);
    let one = report
        .lines()
        .find(|l| l.starts_with("one aircraft"))
        .unwrap();
    assert!(
        one.contains("\t1\t100.00%\t1\t0.077\t100.00%\t1"),
        "{report}"
    );
}

// REQ: OA-REG-103
#[test]
fn an_alert_that_was_needed_is_in_no_nuisance_category() {
    // Recorded 830 m and 500 ft apart: loss.
    let report = run_alerts(&[(10, 12, 15, 0)], 70_000, 500);
    assert_eq!(
        category_count(&report, "needed (loss or near)"),
        1,
        "{report}"
    );
    for name in &CATEGORY_NAMES[..7] {
        assert_eq!(category_count(&report, name), 0, "{name}: {report}");
    }
}

// REQ: OA-REG-103
#[test]
fn the_three_categories_that_need_a_controller_are_counted_zero_and_say_so() {
    let report = run_alerts(&[(10, 40, 45, 0)], 5_000_000, 3000);
    for name in &CATEGORY_NAMES[4..7] {
        assert!(name.contains("needs a controller"), "{name}");
        assert_eq!(category_count(&report, name), 0, "{name}: {report}");
    }
}

// REQ: OA-REG-103
#[test]
fn the_relative_speed_of_two_aircraft_flying_together_is_zero_and_apart_is_not() {
    use crate::scale_nuisance::{relative_speed_mps, Fix};
    let fix = |lat_e7: i32, lon_e7: i32| Fix {
        time_ns: 0,
        lat_e7,
        lon_e7,
        alt_ft: None,
    };
    let (a, a2) = (
        fix(400_000_000, -880_000_000),
        fix(400_000_100, -880_000_000),
    );
    let (b, b2) = (
        fix(400_000_000, -879_999_000),
        fix(400_000_100, -879_999_000),
    );
    assert!(relative_speed_mps(&a, &a2, &b, &b2) < 1e-9);
    // One degree of latitude is 111,195 m: 1e-5 degree in a second is 1.1 m/s.
    let c2 = fix(400_000_200, -879_999_000);
    let v = relative_speed_mps(&a, &a2, &b, &c2);
    assert!((v - 1.112).abs() < 0.01, "{v}");
}
