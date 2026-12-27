//! A level bust judged against an altitude that reached us late waits for the feed, through whole
//! cutoffs (OA-FLT-091).
use super::*;
use crate::session_rules::{apply, changes_since, NAMES_HELD_CHANGED};

const BASE: i64 = 1_800_000_000_000_000_000;
const SEC: i64 = surveillance::SECOND_NS;
const GUFI: u128 = 0x1000_0000_0000_0000_0000_0000_0000_0007;
const AIRCRAFT: u32 = 0x00ab_0001;

/// One flight line received `at_s` seconds on, stated `lag_s` seconds before.
fn flight(at_s: i64, lag_s: i64, sequence: i64, operation: &str) -> NormalizedEvent {
    let receipt_ns = BASE + at_s * SEC;
    let source_ns = receipt_ns - lag_s * SEC;
    parse_event_line(&format!(
        "v1\t{receipt_ns}\t{source_ns}\t{sequence}\tFLIGHT\t{GUFI:032x}\t{AIRCRAFT:06x}\tZAU\tFLIGHT\t{operation}"
    ))
    .expect("flight line")
}

/// The cutoff `at_s` seconds on: the aircraft at `feet`, climbing `fpm`, before the flight lines of
/// the cutoff (a batch gives its surveillance reports first).
fn cutoff(at_s: i64, (feet, fpm): (i32, i32), mut events: Vec<NormalizedEvent>) -> ReceiptBatch {
    let receipt_ns = BASE + at_s * SEC;
    let line = format!(
        "v1\t{receipt_ns}\t{receipt_ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\t{AIRCRAFT:06x}\tZAU\tPOS\t410000000\t{}\t{feet}\t200000\t0\t{fpm}\tCALLSIGN\tAAL1\tACCURACY\t10000\t2000\t0\tOK",
        100 + at_s,
        -870_000_000 + 23_800 * at_s
    );
    events.insert(0, parse_event_line(&line).expect("position line"));
    ReceiptBatch {
        route_text: Default::default(),
        receipt_ns,
        source_clock_regressions: 0,
        events,
    }
}

/// A flight assigned 10,000 ft by a message `lag_s` old, its aircraft level there until 20 s and
/// at `feet(t)` after. The level busts told by each cutoff up to `until_s`, and the runtime.
fn told_by(
    lag_s: i64,
    until_s: i64,
    feet: impl Fn(i64) -> i32,
    later: impl Fn(i64) -> Option<NormalizedEvent>,
) -> (Vec<(i64, u64)>, RegionalRuntime) {
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    let plan = [
        "PLAN\tPLAN00000007\t2",
        "ADDRESS",
        "IDENTITY\tAAL1\tKORD\tKLGA",
        "ASSIGNED\t10000",
    ];
    let plan = (1..)
        .zip(plan)
        .map(|(n, operation)| flight(0, lag_s, n, operation))
        .collect();
    regional_step(&mut runtime, &cutoff(0, (10_000, 0), plan)).expect("plan");
    let told = (1..=until_s / 2)
        .map(|n| {
            let at = n * 2;
            let height_at = |at: i64| if at <= 20 { 10_000 } else { feet(at) };
            // The rate of the two seconds since the last report.
            let height = (height_at(at), (height_at(at) - height_at(at - 2)) * 30);
            let lines = later(at).into_iter().collect();
            regional_step(&mut runtime, &cutoff(at, height, lines)).expect("cutoff");
            (at, regional_level_bust_alerts_raised(&runtime))
        })
        .collect();
    (told, runtime)
}

fn first_told(told: &[(i64, u64)]) -> Option<i64> {
    told.iter()
        .find(|(_, raised)| *raised > 0)
        .map(|&(at, _)| at)
}

/// Down 25 ft a second from 10,000 ft at 20 s, to 8,000 ft: gently enough for the track to follow.
fn descends(at: i64) -> i32 {
    (10_000 - 25 * i32::try_from(at - 20).unwrap()).max(8_000)
}

// Derivation: the track follows the descent within 25 ft, so it is within the 300 ft tolerance at
// 32 s and outside it at 34 s: it leaves with that update and the next, at 36 s, raises the bust.
// An altitude stated as it arrived, as an entry is, is judged at once. One 50 s old on arrival
// waits: a message stated at 33 s, before the leaving, does not release it, one stated at 34 s does,
// at its arrival at 72 s, and the rules before 10 are told of. With no message stated since the
// leaving it is told 90 s after it, at 124 s. An aircraft back at its level before the feed is
// heard, and a new altitude that the hearing brings, raise nothing.
// REQ: OA-FLT-091
#[test]
fn a_level_bust_on_a_late_altitude_waits_for_the_feed_and_ninety_seconds_at_the_most() {
    let silent = |_| None;
    assert_eq!(first_told(&told_by(0, 60, descends, silent).0), Some(36));

    // 89 s old, each states a time before the leaving, and keeps the flight's lease.
    let old = |at: i64| (40..=122).contains(&at).then(|| flight(at, 89, at, "LIVE"));
    assert_eq!(first_told(&told_by(50, 126, descends, old).0), Some(124));

    let heard = |at: i64| match at {
        70 => Some(flight(at, 37, 70, "LIVE")),
        72 => Some(flight(at, 38, 72, "LIVE")),
        _ => None,
    };
    let (told, mut runtime) = told_by(50, 80, descends, heard);
    assert_eq!(first_told(&told), Some(72));
    apply(&mut runtime, 9);
    assert!(changes_since(&runtime).contains(&Some(NAMES_HELD_CHANGED)));

    // Back up from 40 s, level again at 60 s.
    let returns =
        |at: i64| descends(at.min(40)) + 25 * i32::try_from((at - 40).clamp(0, 20)).unwrap();
    assert_eq!(first_told(&told_by(50, 80, returns, heard).0), None);

    let assigned = |at: i64| (at == 72).then(|| flight(at, 38, 72, "ASSIGNED\t8000"));
    assert_eq!(first_told(&told_by(50, 80, descends, assigned).0), None);
}

// Derivation: the plan is stated at 0 s and no more, so it is stale from 61 s on and the flight's
// altitude is no longer given. The bust that waits is judged against the 10,000 ft left: it is told
// at 124 s all the same, and stands 60 s, to the cutoff at 182 s and not the one at 184 s. A plan
// that takes another name at 40 s takes the altitude away too. An aircraft back at its level before
// 124 s is told of nothing.
// REQ: OA-FLT-091
#[test]
fn a_waiting_level_bust_is_not_lost_when_its_altitude_is_no_longer_given() {
    let silent = |_| None;
    let (told, runtime) = told_by(50, 182, descends, silent);
    assert_eq!(first_told(&told), Some(124));
    assert_eq!(regional_level_bust_tracks(&runtime), 1);
    let (_, runtime) = told_by(50, 184, descends, silent);
    assert_eq!(regional_level_bust_tracks(&runtime), 0);

    let renamed = |at: i64| (at == 40).then(|| flight(at, 38, 40, "IDENTITY\tDAL2\tKORD\tKLGA"));
    assert_eq!(
        first_told(&told_by(50, 130, descends, renamed).0),
        Some(124)
    );

    let returns =
        |at: i64| descends(at.min(40)) + 25 * i32::try_from((at - 40).clamp(0, 20)).unwrap();
    let (told, runtime) = told_by(50, 130, returns, silent);
    assert_eq!(first_told(&told), None);
    assert_eq!(regional_level_bust_tracks(&runtime), 0);
}
