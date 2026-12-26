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

/// The cutoff `at_s` seconds on: the aircraft at `feet`, after the flight lines of the cutoff.
fn cutoff(at_s: i64, feet: i32, mut events: Vec<NormalizedEvent>) -> ReceiptBatch {
    let receipt_ns = BASE + at_s * SEC;
    let line = format!(
        "v1\t{receipt_ns}\t{receipt_ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\t{AIRCRAFT:06x}\tZAU\tPOS\t410000000\t-870000000\t{feet}\t0\t0\t0\tCALLSIGN\tAAL1\tACCURACY\t10000\t2000\t0\tOK",
        100 + at_s
    );
    events.push(parse_event_line(&line).expect("position line"));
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
    regional_step(&mut runtime, &cutoff(0, 10_000, plan)).expect("plan");
    let told = (1..=until_s / 2)
        .map(|n| {
            let at = n * 2;
            let height = if at <= 20 { 10_000 } else { feet(at) };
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

fn descends(at: i64) -> i32 {
    if at == 22 {
        9_000
    } else {
        8_000
    }
}

// Derivation: the aircraft leaves 10,000 ft with the update of 22 s, and the second update off it,
// at 24 s, raises the bust. An altitude stated as it arrived, as an entry is, is judged at once.
// One 50 s old on arrival waits: a message stated at 21 s, before the leaving, does not release it,
// one stated at 22 s does, at its arrival at 72 s, and the rules before 10 are told of. With no
// message stated since the leaving it is told 90 s after it, at 112 s. An aircraft back at its level
// before the feed is heard, and a new altitude that the hearing brings, raise nothing.
// REQ: OA-FLT-091
#[test]
fn a_level_bust_on_a_late_altitude_waits_for_the_feed_and_ninety_seconds_at_the_most() {
    let silent = |_| None;
    assert_eq!(first_told(&told_by(0, 30, descends, silent).0), Some(24));

    // 89 s old, each states a time before the leaving, and keeps the flight's lease.
    let old = |at: i64| (40..=110).contains(&at).then(|| flight(at, 89, at, "LIVE"));
    assert_eq!(first_told(&told_by(50, 114, descends, old).0), Some(112));

    let heard = |at: i64| match at {
        70 => Some(flight(at, 49, 70, "LIVE")),
        72 => Some(flight(at, 50, 72, "LIVE")),
        _ => None,
    };
    let (told, mut runtime) = told_by(50, 80, descends, heard);
    assert_eq!(first_told(&told), Some(72));
    apply(&mut runtime, 9);
    assert!(changes_since(&runtime).contains(&Some(NAMES_HELD_CHANGED)));

    let returns = |at: i64| if at < 40 { descends(at) } else { 10_000 };
    assert_eq!(first_told(&told_by(50, 80, returns, heard).0), None);

    let assigned = |at: i64| (at == 72).then(|| flight(at, 50, 72, "ASSIGNED\t8000"));
    assert_eq!(first_told(&told_by(50, 80, descends, assigned).0), None);
}
