//! The open alerts and altitude memory of an aircraft that is given another key (OA-CA-072).
//! Every configuration value is a SYNTHETIC TEST VALUE.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_ca::*;
use oa_geo::aeqd::{frame_new, unproject};
use oa_safety::net::{state_table_new, StateTable};

const S: i64 = 1_000_000_000;
const BASE: (f64, f64) = (41.5, -88.0);

fn vol(h_m: f64, v_ft: f64) -> Volume {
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

fn cfg() -> CaConfig {
    CaConfig {
        max_tracks: 512,
        max_open: 512,
        max_candidates: 4096,
        look_ahead_ns: 120 * S,
        hysteresis_ns: 5 * S,
        work_budget: 1_000_000,
        eval_budget: 10_000,
        max_speed_mps: 700.0,
        r95_cap_m: 20_000.0,
        grid_band_m: 10_000.0,
        default_volume: vol(5000.0, 300.0),
        volumes: [vol(1.0, 1.0); MAX_VOLUMES],
        n_volumes: 0,
        development_settings: false,
        vrate_bound_fpm: oa_ca::DEFAULT_VRATE_BOUND_FPM,
    }
}

fn trk(addr: u32, x: f64, y: f64, ve: f32, alt: f32, flags: u8) -> CaTrack {
    let (lat, lon) = unproject(&frame_new(BASE.0, BASE.1), x, y).unwrap();
    CaTrack {
        lat_deg: lat,
        lon_deg: lon,
        addr,
        vel_east_mps: ve,
        vel_north_mps: 0.0,
        r95_m: 0.0,
        alt_ft: alt,
        vrate_fpm: if alt.is_nan() { f32::NAN } else { 0.0 },
        flags,
        ground: AIRBORNE,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: oa_ca::NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
    }
}

struct Rig {
    st: CaState,
    alerts: AlertLog,
    events: EventLog,
    net: StateTable,
}

fn rig() -> Rig {
    Rig {
        st: ca_new(&cfg()).unwrap(),
        alerts: alert_log_new(256).unwrap(),
        events: event_log_new(256).unwrap(),
        net: state_table_new(10 * S, S).unwrap(),
    }
}

fn step(r: &mut Rig, t_s: i64, rows: &[CaTrack]) {
    ca_cycle(
        &mut r.st,
        t_s * S,
        rows,
        &mut r.alerts,
        &mut r.events,
        &mut r.net,
    );
}

/// Two tracks head on, 40 km apart, closing at 400 m/s, at one altitude, `y` metres north of the
/// line of the first pair (a second pair far away has another `y`).
fn head_on(a: u32, b: u32, y: f64, flags_a: u8, flags_b: u8) -> [CaTrack; 2] {
    [
        trk(a, -20_000.0, y, 200.0, 10_000.0, flags_a),
        trk(b, 20_000.0, y, -200.0, 10_000.0, flags_b),
    ]
}

fn pairs(r: &Rig) -> Vec<(u32, u32)> {
    ca_open(&r.st)
        .iter()
        .map(|a| (a.addr_a, a.addr_b))
        .collect()
}

/// The alert of a pair renamed in place: the same alert under other addresses.
fn same_but_addresses(a: &Alert, b: &Alert) -> bool {
    let mut b = *b;
    b.addr_a = a.addr_a;
    b.addr_b = a.addr_b;
    // NaN fields compare unequal: compare the bytes of the record.
    format!("{a:?}") == format!("{b:?}")
}

// REQ: OA-CA-072
#[test]
fn an_alert_goes_on_under_the_new_key_with_its_start_and_figures() {
    // (old, new, expected pair): the old key is the smaller or the larger of the pair, and the new
    // one is below or above the partner.
    let cases = [
        (5, 3, (3, 6)),
        (5, 9, (6, 9)),
        (6, 3, (3, 5)),
        (6, 9, (5, 9)),
    ];
    for (old, new, expected) in cases {
        let mut r = rig();
        let rows = head_on(5, 6, 0.0, 0, 0);
        for t in 1..=3 {
            step(&mut r, t, &rows);
        }
        let before = ca_open(&r.st)[0];
        assert_eq!((before.addr_a, before.addr_b), (5, 6));
        let done = ca_rename_key(&mut r.st, &mut r.alerts, old, new);
        assert_eq!(
            done,
            CaRenamed {
                alerts: 1,
                altitudes: 1,
                ..CaRenamed::default()
            },
            "{old}->{new}"
        );
        assert_eq!(pairs(&r), [expected], "{old}->{new}");
        let after = ca_open(&r.st)[0];
        assert!(same_but_addresses(&before, &after), "{old}->{new}");
        assert_eq!(after.start_ns, before.start_ns);
    }
}

// REQ: OA-CA-072
#[test]
fn the_open_alerts_stay_in_pair_order_and_the_next_cycle_extends_the_renamed_one() {
    let mut r = rig();
    let mut rows = head_on(5, 6, 0.0, 0, 0).to_vec();
    rows.extend(head_on(7, 8, 60_000.0, 0, 0));
    rows.sort_by_key(|t| t.addr);
    for t in 1..=3 {
        step(&mut r, t, &rows);
    }
    assert_eq!(pairs(&r), [(5, 6), (7, 8)]);
    let start = ca_open(&r.st)[0].start_ns;
    let done = ca_rename_key(&mut r.st, &mut r.alerts, 5, 9);
    assert_eq!(done.alerts, 1);
    assert_eq!(pairs(&r), [(6, 9), (7, 8)]);
    // The next cycle finds the renamed pair: no second alert, the start of the first.
    let rows: Vec<CaTrack> = rows
        .iter()
        .map(|t| CaTrack {
            addr: if t.addr == 5 { 9 } else { t.addr },
            ..*t
        })
        .collect();
    let mut sorted = rows;
    sorted.sort_by_key(|t| t.addr);
    step(&mut r, 4, &sorted);
    assert_eq!(pairs(&r), [(6, 9), (7, 8)]);
    assert_eq!(ca_open(&r.st)[0].start_ns, start);
    assert_eq!(ca_open(&r.st)[0].end_ns, 4 * S);
    assert_eq!(ca_totals(&r.st).opened, 2);
}

// REQ: OA-CA-072
#[test]
fn a_key_with_no_alert_or_a_rename_to_itself_or_zero_changes_nothing() {
    let mut r = rig();
    let rows = head_on(5, 6, 0.0, 0, 0);
    for t in 1..=3 {
        step(&mut r, t, &rows);
    }
    let before = ca_open(&r.st).to_vec();
    for (old, new) in [(99, 100), (5, 5), (0, 9), (5, 0)] {
        let done = ca_rename_key(&mut r.st, &mut r.alerts, old, new);
        assert_eq!(done, CaRenamed::default(), "{old}->{new}");
        assert_eq!(ca_open(&r.st).len(), 1);
        assert_eq!(format!("{:?}", ca_open(&r.st)), format!("{before:?}"));
    }
}

// REQ: OA-CA-072
#[test]
fn an_alert_between_the_two_keys_ends_and_is_counted() {
    for (old, new) in [(5, 6), (6, 5)] {
        let mut r = rig();
        let mut rows = head_on(5, 6, 0.0, 0, 0).to_vec();
        rows.extend(head_on(7, 8, 60_000.0, 0, 0));
        rows.sort_by_key(|t| t.addr);
        for t in 1..=3 {
            step(&mut r, t, &rows);
        }
        let done = ca_rename_key(&mut r.st, &mut r.alerts, old, new);
        assert_eq!(
            done,
            CaRenamed {
                alerts: 1,
                self_pairs: 1,
                ..CaRenamed::default()
            },
            "{old}->{new}"
        );
        assert_eq!(pairs(&r), [(7, 8)]);
    }
}

// REQ: OA-CA-072
#[test]
fn an_alert_between_the_two_keys_is_closed_into_the_alert_log_as_the_same_aircraft() {
    for (old, new) in [(5, 6), (6, 5)] {
        let mut r = rig();
        let rows = head_on(5, 6, 0.0, 0, 0);
        for t in 1..=3 {
            step(&mut r, t, &rows);
        }
        let before = ca_open(&r.st)[0];
        assert!(r.alerts.items.is_empty());
        let closed_before = ca_totals(&r.st).closed;
        ca_rename_key(&mut r.st, &mut r.alerts, old, new);
        // One entry, the alert as it stood with the close reason added, between its own keys.
        let mut expect = before;
        expect.flags |= AF_SAME_AIRCRAFT;
        assert_eq!(AF_SAME_AIRCRAFT, 512);
        assert_eq!(r.alerts.items.len(), 1, "{old}->{new}");
        assert_eq!(
            format!("{:?}", r.alerts.items[0]),
            format!("{expect:?}"),
            "{old}->{new}"
        );
        assert_eq!((r.alerts.items[0].addr_a, r.alerts.items[0].addr_b), (5, 6));
        assert_eq!(r.alerts.items[0].end_ns, 3 * S);
        assert_eq!(r.alerts.overflow, 0);
        assert!(ca_open(&r.st).is_empty());
        // Counted as closed, as any close is.
        let totals = ca_totals(&r.st);
        assert_eq!(totals.closed, closed_before + 1);
        assert_eq!(totals.alerts_dropped, 0);
        // The cycle's own closes carry no such flag.
        assert_eq!(before.flags & AF_SAME_AIRCRAFT, 0);
    }
}

// REQ: OA-CA-072
#[test]
fn a_close_the_alert_log_has_no_room_for_is_counted_dropped() {
    let mut r = rig();
    r.alerts = alert_log_new(1).unwrap();
    let mut rows = head_on(5, 6, 0.0, 0, 0).to_vec();
    rows.extend(head_on(7, 8, 60_000.0, 0, 0));
    rows.sort_by_key(|t| t.addr);
    for t in 1..=3 {
        step(&mut r, t, &rows);
    }
    // The first fits (capacity one), the second does not: overflow one and one dropped.
    ca_rename_key(&mut r.st, &mut r.alerts, 5, 6);
    assert_eq!((r.alerts.items.len(), r.alerts.overflow), (1, 0));
    ca_rename_key(&mut r.st, &mut r.alerts, 7, 8);
    assert_eq!((r.alerts.items.len(), r.alerts.overflow), (1, 1));
    assert_eq!(r.alerts.items[0].addr_a, 5);
    let totals = ca_totals(&r.st);
    assert_eq!((totals.closed, totals.alerts_dropped), (2, 1));
    assert!(ca_open(&r.st).is_empty());
}

/// A scenario with two alerts that the rename of 6 to 5 joins: (5, 7) and (6, 7). Track 7 is
/// head on to whichever of 5 and 6 is present; `first` and `second` are the two pairs in the order
/// they open. Returns the rig and the two alerts as open before the rename.
fn two_alerts_of_one_pair(first: u32, second: u32) -> (Rig, Alert, Alert) {
    let mut r = rig();
    let flag_of = |a: u32| if a == 5 { F_UNCERTAIN } else { F_COAST };
    for t in 1..=3 {
        let mut rows = vec![
            trk(first, -20_000.0, 0.0, 200.0, 10_000.0, flag_of(first)),
            trk(7, 20_000.0, 0.0, -200.0, 10_000.0, F_COAST),
        ];
        rows.sort_by_key(|t| t.addr);
        step(&mut r, t, &rows);
    }
    for t in 4..=6 {
        let mut rows = vec![
            trk(second, -20_000.0, 0.0, 200.0, 10_000.0, flag_of(second)),
            trk(7, 20_000.0, 0.0, -200.0, 10_000.0, F_COAST),
        ];
        rows.sort_by_key(|t| t.addr);
        step(&mut r, t, &rows);
    }
    let open = ca_open(&r.st).to_vec();
    assert_eq!(open.len(), 2, "{open:?}");
    let by = |a: u32| *open.iter().find(|x| x.addr_a == a).unwrap();
    (r, by(first.min(7)), by(second.min(7)))
}

// REQ: OA-CA-072
#[test]
fn two_alerts_of_one_pair_become_one_with_the_earlier_start_and_the_later_end() {
    // (first alert's key, second alert's key): the renamed alert is the later or the earlier one.
    for (first, second) in [(5, 6), (6, 5)] {
        let (mut r, a_first, a_second) = two_alerts_of_one_pair(first, second);
        assert_eq!(
            (
                a_first.start_ns,
                a_first.end_ns,
                a_second.start_ns,
                a_second.end_ns
            ),
            (a_first.start_ns, 3 * S, 4 * S, 6 * S)
        );
        assert_ne!(a_first.flags & a_second.flags, 0, "the alerts share a flag");
        assert_ne!(a_first.flags, a_second.flags);
        let done = ca_rename_key(&mut r.st, &mut r.alerts, 6, 5);
        assert_eq!(
            done,
            CaRenamed {
                alerts: 1,
                merged: 1,
                // The memory of 6 moves only if 6 was in the last cycle.
                altitudes: u32::from(second == 6),
                ..CaRenamed::default()
            },
            "{first} then {second}"
        );
        assert_eq!(pairs(&r), [(5, 7)]);
        let kept = ca_open(&r.st)[0];
        assert_eq!(kept.start_ns, a_first.start_ns);
        assert_eq!(kept.end_ns, 6 * S);
        assert_eq!(kept.flags, a_first.flags | a_second.flags);
        // The rest of the record is the earlier alert's (the two alerts are the same geometry, so
        // the worst of both is equal), but the cycles of the two spans, apart, are all of them.
        let mut expect = a_first;
        expect.addr_a = 5;
        expect.addr_b = 7;
        expect.end_ns = 6 * S;
        expect.flags = a_first.flags | a_second.flags;
        expect.ticks_conflict = a_first.ticks_conflict + a_second.ticks_conflict;
        assert_eq!(expect.ticks_conflict, 6);
        assert_eq!(format!("{kept:?}"), format!("{expect:?}"));
    }
}

fn lost_events(r: &Rig) -> Vec<(u32, f32)> {
    let mut v: Vec<(u32, f32)> = r
        .events
        .items
        .iter()
        .map(|e| (e.addr, e.last_alt_ft))
        .collect();
    v.sort_by_key(|e| e.0);
    v
}

// REQ: OA-CA-072
#[test]
fn the_memory_of_a_known_altitude_goes_to_the_new_key() {
    let mut r = rig();
    let rows = [
        trk(5, 0.0, 0.0, 0.0, 10_000.0, 0),
        trk(6, 0.0, 50_000.0, 0.0, 8_000.0, 0),
        trk(7, 0.0, 90_000.0, 0.0, 6_000.0, 0),
    ];
    step(&mut r, 1, &rows);
    let done = ca_rename_key(&mut r.st, &mut r.alerts, 5, 9);
    assert_eq!(
        done,
        CaRenamed {
            altitudes: 1,
            ..CaRenamed::default()
        }
    );
    // The renamed track loses its altitude, and so does one that was never renamed: both are
    // seen, the old key is not.
    let rows = [
        trk(6, 0.0, 50_000.0, 0.0, f32::NAN, 0),
        trk(7, 0.0, 90_000.0, 0.0, f32::NAN, 0),
        trk(9, 0.0, 0.0, 0.0, f32::NAN, 0),
    ];
    step(&mut r, 2, &rows);
    assert_eq!(lost_events(&r), [(6, 8_000.0), (7, 6_000.0), (9, 10_000.0)]);
    // The old key has no memory afterwards: it is not given the altitude, and nothing is lost
    // for it.
    let mut r = rig();
    step(&mut r, 1, &rows_with(5, 10_000.0, 9, 20_000.0));
    ca_rename_key(&mut r.st, &mut r.alerts, 5, 12);
    step(&mut r, 2, &rows_with(5, f32::NAN, 12, f32::NAN));
    assert_eq!(lost_events(&r), [(12, 10_000.0)]);
}

fn rows_with(a: u32, alt_a: f32, b: u32, alt_b: f32) -> Vec<CaTrack> {
    let mut rows = vec![
        trk(a, 0.0, 0.0, 0.0, alt_a, 0),
        trk(b, 0.0, 50_000.0, 0.0, alt_b, 0),
    ];
    rows.sort_by_key(|t| t.addr);
    rows
}

// REQ: OA-CA-072
#[test]
fn the_altitude_memory_the_new_key_already_has_stands() {
    let mut r = rig();
    step(&mut r, 1, &rows_with(5, 10_000.0, 9, 20_000.0));
    let done = ca_rename_key(&mut r.st, &mut r.alerts, 5, 9);
    assert_eq!(done, CaRenamed::default());
    step(&mut r, 2, &rows_with(5, f32::NAN, 9, f32::NAN));
    // Track 5 has no memory now, track 9 keeps its own.
    assert_eq!(lost_events(&r), [(9, 20_000.0)]);
}

/// An alert of the pair `(a, b)` from `start` s to `end` s with every figure a distinct round value.
fn synthetic(a: u32, b: u32, start: i64, end: i64) -> Alert {
    Alert {
        addr_a: a,
        addr_b: b,
        start_ns: start * S,
        end_ns: end * S,
        peak_ns: start * S,
        ttl_first_s: 100.0,
        ttl_peak_s: 60.0,
        h_now_peak_m: 10_000.0,
        h_miss_peak_m: 500.0,
        min_h_miss_m: 400.0,
        min_v_miss_ft: 200.0,
        h_eff_m: 5_000.0,
        v_eff_ft: 300.0,
        alt_ft: 10_000.0,
        lat_e7: 415_000_000,
        lon_e7: -880_000_000,
        ticks_conflict: 10,
        ticks_current: 4,
        ticks_unevaluated: 2,
        flags: AF_COAST,
        ground_either: 0,
        later_ds: 0,
        area_shown: 0,
    }
}

/// The alerts of two keys, the rename of `old` to `new` and the one alert that results. `a` is the
/// alert of the old key, `b` the new key's; both are written as of partner 6 (any order) and are
/// placed under their keys.
fn join(old: u32, new: u32, a: Alert, b: Alert) -> (CaRenamed, Rig, Alert) {
    let mut r = rig();
    let under = |key: u32, alert: Alert| Alert {
        addr_a: 6u32.min(key),
        addr_b: 6u32.max(key),
        ..alert
    };
    {
        let open = ca_tables_mut(&mut r.st).open;
        open.push(under(old, a));
        open.push(under(new, b));
        open.sort_by_key(|x| (x.addr_a, x.addr_b));
    }
    let done = ca_rename_key(&mut r.st, &mut r.alerts, old, new);
    assert_eq!(ca_open(&r.st).len(), 1);
    let kept = ca_open(&r.st)[0];
    (done, r, kept)
}

// The earlier-start alert has the later end and the milder figures; the later alert has the worse
// miss, peak, hold and flags. The one alert has the earlier start and its first-cycle figures, the
// later end and the worst of every other field. Run with the earlier alert under each key.
// REQ: OA-CA-072
#[test]
fn a_joined_alert_has_the_worst_of_both_and_the_earlier_start_and_later_end() {
    for (old, new) in [(5, 9), (9, 5)] {
        for earlier_is_old in [true, false] {
            let mut mild = synthetic(0, 0, 1, 9);
            mild.flags = AF_COAST | AF_ONE_GROUND;
            let mut worse = synthetic(0, 0, 2, 5);
            worse.ttl_first_s = 90.0;
            worse.ttl_peak_s = 20.0;
            worse.peak_ns = 4 * S;
            worse.h_now_peak_m = 3_000.0;
            worse.h_miss_peak_m = 100.0;
            worse.min_h_miss_m = 50.0;
            worse.min_v_miss_ft = 20.0;
            worse.h_eff_m = 4_000.0;
            worse.v_eff_ft = 250.0;
            worse.alt_ft = 8_000.0;
            worse.lat_e7 = 410_000_000;
            worse.lon_e7 = -870_000_000;
            worse.ticks_conflict = 7;
            worse.ticks_current = 3;
            worse.ticks_unevaluated = 1;
            worse.flags = AF_RATE_UNKNOWN;
            worse.ground_either = 1;
            let (a, b) = if earlier_is_old {
                (mild, worse)
            } else {
                (worse, mild)
            };
            // The spans [1, 9] and [2, 5] share cycles, so the counts are the larger.
            let (done, _, kept) = join(old, new, a, b);
            let label = format!("{old}->{new}, earlier is old {earlier_is_old}");
            assert_eq!(
                done,
                CaRenamed {
                    alerts: 1,
                    merged: 1,
                    ..CaRenamed::default()
                },
                "{label}"
            );
            let pair = (6u32.min(new), 6u32.max(new));
            assert_eq!((kept.addr_a, kept.addr_b), pair, "{label}");
            assert_eq!((kept.start_ns, kept.end_ns), (S, 9 * S), "{label}");
            // The first cycle is the earlier alert's.
            assert_eq!(kept.ttl_first_s, 100.0, "{label}");
            // The peak is the worse alert's, whole.
            assert_eq!(kept.peak_ns, 4 * S, "{label}");
            assert_eq!(kept.ttl_peak_s, 20.0, "{label}");
            assert_eq!(kept.h_now_peak_m, 3_000.0, "{label}");
            assert_eq!(kept.h_miss_peak_m, 100.0, "{label}");
            assert_eq!((kept.h_eff_m, kept.v_eff_ft), (4_000.0, 250.0), "{label}");
            assert_eq!(kept.alt_ft, 8_000.0, "{label}");
            assert_eq!(
                (kept.lat_e7, kept.lon_e7),
                (410_000_000, -870_000_000),
                "{label}"
            );
            // The smallest misses.
            assert_eq!(
                (kept.min_h_miss_m, kept.min_v_miss_ft),
                (50.0, 20.0),
                "{label}"
            );
            assert_eq!(kept.ground_either, 1, "{label}");
            assert_eq!(
                kept.flags,
                AF_COAST | AF_ONE_GROUND | AF_RATE_UNKNOWN,
                "{label}"
            );
            assert_eq!(
                (
                    kept.ticks_conflict,
                    kept.ticks_current,
                    kept.ticks_unevaluated
                ),
                (10, 4, 2),
                "{label}"
            );
        }
    }
}

// The span of the later alert starts after the earlier one ended: the cycles are different ones
// and add; one cycle shared (the later start is the earlier end) counts that cycle twice, so the
// larger stands.
// REQ: OA-CA-072
#[test]
fn the_cycle_counts_of_a_joined_alert_add_only_for_spans_apart() {
    for (second_start, apart) in [(4, false), (5, true), (6, true), (3, false)] {
        let first = synthetic(0, 0, 1, 4);
        let mut second = synthetic(0, 0, second_start, second_start + 2);
        second.ticks_conflict = 3;
        second.ticks_current = 2;
        second.ticks_unevaluated = 1;
        let (_, _, kept) = join(5, 9, first, second);
        let expect = if apart { (13, 6, 3) } else { (10, 4, 2) };
        assert_eq!(
            (
                kept.ticks_conflict,
                kept.ticks_current,
                kept.ticks_unevaluated
            ),
            expect,
            "second starts at {second_start} s, first ends at 4 s"
        );
    }
    // The count saturates rather than wrapping.
    let mut first = synthetic(0, 0, 1, 2);
    first.ticks_conflict = u32::MAX;
    let second = synthetic(0, 0, 5, 6);
    let (_, _, kept) = join(5, 9, first, second);
    assert_eq!(kept.ticks_conflict, u32::MAX);
}

// Each comparison on both sides: the smaller miss wins whichever alert has it, and a NaN vertical
// miss (no altitude) yields to a number.
// REQ: OA-CA-072
#[test]
fn a_joined_alert_takes_the_smaller_miss_whichever_alert_has_it_and_a_number_over_nan() {
    for (h_old, h_new) in [(10.0f32, 20.0f32), (20.0, 10.0), (15.0, 15.0)] {
        for (v_old, v_new) in [
            (1.0f32, 2.0f32),
            (2.0, 1.0),
            (f32::NAN, 7.0),
            (7.0, f32::NAN),
        ] {
            let mut a = synthetic(0, 0, 1, 3);
            a.min_h_miss_m = h_old;
            a.min_v_miss_ft = v_old;
            let mut b = synthetic(0, 0, 2, 4);
            b.min_h_miss_m = h_new;
            b.min_v_miss_ft = v_new;
            let (_, _, kept) = join(5, 9, a, b);
            assert_eq!(kept.min_h_miss_m, h_old.min(h_new), "{h_old} {h_new}");
            assert_eq!(kept.min_v_miss_ft, v_old.min(v_new), "{v_old} {v_new}");
        }
    }
    // Neither has an altitude: still none.
    let mut a = synthetic(0, 0, 1, 3);
    a.min_v_miss_ft = f32::NAN;
    let mut b = synthetic(0, 0, 2, 4);
    b.min_v_miss_ft = f32::NAN;
    let (_, _, kept) = join(5, 9, a, b);
    assert!(kept.min_v_miss_ft.is_nan());
}

// The peak order: the smaller time to loss, then the smaller predicted miss, then the earlier peak
// cycle; all equal, the alert that stands as the earlier start.
// REQ: OA-CA-072
#[test]
fn the_peak_of_a_joined_alert_is_the_more_urgent_by_time_then_miss_then_cycle() {
    let mark = |alert: &mut Alert, ttl: f32, miss: f32, peak_s: i64, alt: f32| {
        alert.ttl_peak_s = ttl;
        alert.h_miss_peak_m = miss;
        alert.peak_ns = peak_s * S;
        alert.alt_ft = alt;
    };
    // (ttl, miss, peak s) of the earlier alert, of the later alert, and the altitude (the marker)
    // that the peak must carry.
    let cases = [
        // The later alert has the smaller time: it wins, with a larger miss and a later cycle.
        ((30.0, 100.0, 1), (29.0, 900.0, 9), 2.0),
        // The earlier alert has the smaller time.
        ((29.0, 900.0, 9), (30.0, 100.0, 1), 1.0),
        // Equal times: the smaller miss wins, either way.
        ((30.0, 200.0, 5), (30.0, 100.0, 9), 2.0),
        ((30.0, 100.0, 9), (30.0, 200.0, 5), 1.0),
        // Equal times and misses: the earlier peak cycle wins, either way.
        ((30.0, 100.0, 9), (30.0, 100.0, 8), 2.0),
        ((30.0, 100.0, 8), (30.0, 100.0, 9), 1.0),
        // All equal: the alert with the earlier start.
        ((30.0, 100.0, 8), (30.0, 100.0, 8), 1.0),
    ];
    for (n, (first, second, expect_alt)) in cases.into_iter().enumerate() {
        let mut a = synthetic(0, 0, 1, 3);
        mark(&mut a, first.0, first.1, first.2, 1.0);
        let mut b = synthetic(0, 0, 2, 4);
        mark(&mut b, second.0, second.1, second.2, 2.0);
        let (_, _, kept) = join(5, 9, a, b);
        assert_eq!(kept.alt_ft, expect_alt, "case {n}");
    }
}

// Equal starts: the alert of the smaller original key stands. The old key's alert has the
// first-cycle marker 1, the new key's alert 2.
// REQ: OA-CA-072
#[test]
fn with_equal_starts_the_alert_of_the_smaller_original_key_stands() {
    for (old, new, expect) in [(5, 9, 1.0), (9, 5, 2.0)] {
        let mut a = synthetic(0, 0, 3, 5);
        a.ttl_first_s = 1.0;
        let mut b = synthetic(0, 0, 3, 5);
        b.ttl_first_s = 2.0;
        let (_, _, kept) = join(old, new, a, b);
        assert_eq!(kept.ttl_first_s, expect, "{old}->{new}");
        assert_eq!(kept.start_ns, 3 * S);
    }
    // A start one tick earlier wins against the smaller key, whichever key it is under.
    for (old, new) in [(5, 9), (9, 5)] {
        let mut a = synthetic(0, 0, 3, 5);
        a.ttl_first_s = 1.0;
        let mut b = synthetic(0, 0, 3, 5);
        b.start_ns -= 1;
        b.ttl_first_s = 2.0;
        let (_, _, kept) = join(old, new, a, b);
        assert_eq!(kept.ttl_first_s, 2.0, "{old}->{new}");
        assert_eq!(kept.start_ns, 3 * S - 1);
    }
}

// An alert an area inhibit has let go stays shown as long as either of the two joined would (0 never
// hidden, 1 hidden, more the second it was last out of every area).
// REQ: OA-CA-072, OA-CA-035
#[test]
fn a_joined_alert_keeps_the_later_time_out_of_an_inhibited_area() {
    for (a, b, expect) in [(0, 1, 1), (1, 90, 90), (90, 1, 90), (90, 120, 120)] {
        let mut first = synthetic(0, 0, 1, 3);
        first.area_shown = a;
        let mut second = synthetic(0, 0, 2, 4);
        second.area_shown = b;
        let (_, _, kept) = join(5, 9, first, second);
        assert_eq!(kept.area_shown, expect, "{a} {b}");
    }
}

// The text of an alert names every field, the time out of an inhibited area only once there is one.
// REQ: OA-CA-035
#[test]
fn the_text_of_an_alert_names_the_time_out_of_an_area_only_when_it_has_one() {
    let mut alert = synthetic(0, 0, 1, 3);
    let plain = format!("{alert:?}");
    assert!(plain.starts_with("Alert { addr_a: "), "{plain}");
    assert!(plain.ends_with("ground_either: 0 }"), "{plain}");
    assert_eq!(plain.matches(": ").count(), 21, "{plain}");
    alert.area_shown = 1;
    let hidden = plain.replace(" }", ", area_shown: 1 }");
    assert_eq!(format!("{alert:?}"), hidden);
}

// Both alerts on the ground at their peak stay on the ground; neither does not; one does.
// REQ: OA-CA-072
#[test]
fn the_ground_flag_of_a_joined_alert_is_either_alerts() {
    for (a, b, expect) in [(0u8, 0u8, 0u8), (1, 0, 1), (0, 1, 1), (1, 1, 1)] {
        let mut first = synthetic(0, 0, 1, 3);
        first.ground_either = a;
        let mut second = synthetic(0, 0, 2, 4);
        second.ground_either = b;
        let (_, _, kept) = join(5, 9, first, second);
        assert_eq!(kept.ground_either, expect, "{a} {b}");
        // The flags are the union as well, whether or not they overlap.
        let mut first = synthetic(0, 0, 1, 3);
        first.flags = AF_COAST | AF_ONE_GROUND;
        let mut second = synthetic(0, 0, 2, 4);
        second.flags = AF_COAST | AF_RATE_UNKNOWN;
        let (_, _, kept) = join(5, 9, first, second);
        assert_eq!(kept.flags, AF_COAST | AF_ONE_GROUND | AF_RATE_UNKNOWN);
    }
}
