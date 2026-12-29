//! Made-up streams only: no flight, fix or time here is of a recording.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::flight::{flight_apply_event, flight_driver_new_bounded, FlightDriverConfig};
use crate::input::parse_event_line;

const S: i64 = 1_000_000_000;

fn name<const N: usize>(text: &str) -> [u8; N] {
    let mut out = [0; N];
    out[..text.len()].copy_from_slice(text.as_bytes());
    out
}

fn flight(gufi: u128, plan: &str, callsign: &str, dep: &str, arr: &str) -> NamedFlight {
    NamedFlight {
        key: FlightKey {
            kind: oa_flight::KEY_GUFI,
            gufi,
            callsign: [0; 8],
            dep: [0; 12],
            arr: [0; 12],
        },
        plan_id: name(plan),
        callsign: name(callsign),
        departure: name(dep),
        arrival: name(arr),
        address: u32::try_from(gufi).unwrap(),
    }
}

/// The room of the tables of these tests.
const ROOM: usize = 16;

fn put(table: &mut MeterTable, row: &Meter, source_ns: i64) {
    apply(table, row, source_ns, ROOM);
}

fn table_of(flights: &[NamedFlight]) -> MeterTable {
    let mut table = MeterTable::default();
    reserve(&mut table, ROOM);
    table.names.extend_from_slice(flights);
    index_names(&mut table);
    table
}

/// A row from centre `ZAA` that names by callsign alone and says nothing.
fn row(callsign: &str) -> Meter {
    Meter {
        source: name("ZAA"),
        change: MeterChange::Set,
        plan_id: [0; 12],
        callsign: name(callsign),
        departure: [0; 4],
        arrival: [0; 4],
        fix: name("FIXAA"),
        scheduling_fix: [0; 8],
        sta_s: TIME_NOT_SENT,
        eta_s: TIME_NOT_SENT,
        frozen: Frozen::NotStated,
    }
}

fn named(callsign: &str, plan: &str, dep: &str, arr: &str) -> Meter {
    Meter {
        plan_id: name(plan),
        departure: name(dep),
        arrival: name(arr),
        ..row(callsign)
    }
}

fn whose(table: &MeterTable, row: &Meter) -> Result<u128, &'static str> {
    match resolve(table, row) {
        Ok(flight) => Ok(flight.key.gufi),
        Err(Miss::None) => Err("none"),
        Err(Miss::Two) => Err("two"),
        Err(Miss::Contradicted) => Err("contradicted"),
    }
}

// Derivation: the plan identifier comes first, then the callsign with both airports, then the
// callsign alone where one flight has it. Two candidates, or a name that denies the one found,
// apply to none. The publication's `ORD` is the feed's `KORD`.
// REQ: OA-REG-159
#[test]
fn a_row_names_a_flight_by_plan_then_pair_then_callsign_and_never_the_nearest() {
    let table = table_of(&[
        flight(1, "PLAN00000001", "AAA1", "KORD", "KDEN"),
        flight(2, "PLAN00000002", "AAA1", "KSFO", "KDEN"),
        flight(3, "PLAN00000003", "BBB2", "KORD", "KDEN"),
        flight(4, "PLAN00000004", "CCC3", "", ""),
    ]);
    let cases = [
        (named("AAA1", "PLAN00000002", "", ""), Ok(2)),
        (named("BBB2", "PLAN00000001", "", ""), Err("contradicted")),
        (named("AAA1", "", "ORD", "DEN"), Ok(1)),
        (named("AAA1", "PLAN00000009", "SFO", "DEN"), Ok(2)),
        (named("AAA1", "", "", ""), Err("two")),
        (named("AAA1", "", "BOS", "DEN"), Err("two")),
        (named("BBB2", "", "", ""), Ok(3)),
        (named("BBB2", "", "BOS", "DEN"), Err("contradicted")),
        (named("CCC3", "", "BOS", "DEN"), Ok(4)),
        (named("DDD4", "", "ORD", "DEN"), Err("none")),
        (named("", "PLAN00000009", "", ""), Err("none")),
    ];
    for (row, expected) in cases {
        assert_eq!(whose(&table, &row), expected, "{row:?}");
    }
}

fn timed(sta_s: i64, eta_s: i64, scheduling_fix: &str) -> Meter {
    Meter {
        sta_s,
        eta_s,
        scheduling_fix: name(scheduling_fix),
        ..row("AAA1")
    }
}

fn times(table: &MeterTable) -> Vec<(i64, i64, Frozen)> {
    let held = table.held.iter();
    held.map(|h| (h.sta_s, h.eta_s, h.frozen)).collect()
}

// Derivation: a row sets only what it says; an older one sets nothing; times at one scheduling fix
// are not carried to another; an empty time takes the value and its freeze word back.
// REQ: OA-REG-160
#[test]
fn a_row_changes_what_it_says_and_nothing_else() {
    let mut table = table_of(&[flight(1, "", "AAA1", "", "")]);
    put(&mut table, &timed(1_000, 900, "FIXAA"), 10 * S);
    let freeze = Meter {
        frozen: Frozen::Yes,
        ..row("AAA1")
    };
    put(&mut table, &freeze, 11 * S);
    put(&mut table, &timed(5_000, TIME_NOT_SENT, ""), 9 * S);
    assert_eq!(times(&table), [(1_000, 900, Frozen::Yes)]);
    assert_eq!(table.counts.out_of_order, 1);
    put(&mut table, &timed(TIME_CLEARED, 950, ""), 12 * S);
    assert_eq!(times(&table), [(NONE, 950, Frozen::NotStated)]);
    put(&mut table, &timed(2_000, TIME_NOT_SENT, "OTHER"), 13 * S);
    assert_eq!(times(&table), [(2_000, NONE, Frozen::NotStated)]);
    let unnamed = Meter {
        fix: [0; 8],
        ..timed(3_000, 1, "")
    };
    put(&mut table, &unnamed, 14 * S);
    assert_eq!((table.counts.no_fix, table.held.len()), (1, 1));
}

// Derivation: a centre takes back its own times, of one fix or of all; a flight that is gone takes
// all of them with it; past the room a new flight and fix is counted and overwrites nothing.
// REQ: OA-REG-160
#[test]
fn a_delete_takes_one_centres_times_and_a_flight_that_ends_takes_all() {
    let mut table = table_of(&[flight(1, "", "AAA1", "", "")]);
    let at = |source: &str, fix: &str| Meter {
        source: name(source),
        fix: name(fix),
        ..timed(1_000, TIME_NOT_SENT, "")
    };
    for (source, fix) in [("ZAA", "FIXAA"), ("ZAA", "FIXBB"), ("ZBB", "FIXAA")] {
        put(&mut table, &at(source, fix), 10 * S);
    }
    let one = Meter {
        change: MeterChange::DeleteFix,
        ..at("ZAA", "FIXAA")
    };
    put(&mut table, &one, 11 * S);
    assert_eq!(table.held.len(), 2);
    let all = Meter {
        change: MeterChange::DeleteFlight,
        fix: [0; 8],
        ..at("ZAA", "")
    };
    put(&mut table, &all, 12 * S);
    let left: Vec<_> = table.held.iter().map(|h| h.source).collect();
    assert_eq!(left, [name::<4>("ZBB")]);
    table.names.clear();
    index_names(&mut table);
    assert!(table.held.is_empty());

    // The room is the bound, not what the allocator gave.
    let mut table = table_of(&[flight(1, "", "AAA1", "", "")]);
    for n in 0..3 {
        apply(&mut table, &at("ZAA", &format!("F{n}")), 10 * S, 2);
    }
    assert_eq!((table.held.len(), table.counts.full), (2, 1));
}

// Derivation: the records come in the order of the meter fix and then the scheduled time. 1,000 s
// less an estimate of 900 s is 100 s to lose. A centre silent for 302 s has its times stale; one
// heard 300 s ago does not, though the time it gave is 301 s old and its newest row applied to no
// flight. The times are the scheduling fix's: it is named, and whether it is the meter fix is said.
// REQ: OA-REG-161
#[test]
fn the_frame_lists_each_fix_in_scheduled_order_and_says_what_it_does_not_know() {
    let mut table = table_of(&[
        flight(1, "", "AAA1", "", ""),
        flight(2, "", "BBB2", "", ""),
        flight(3, "", "CCC3", "", ""),
    ]);
    let mut records = Vec::new();
    overlays(&table, 0, &mut records);
    assert!(records.is_empty(), "no record before a row is heard");
    let of = |callsign: &str, fix: &str, row: Meter| Meter {
        callsign: name(callsign),
        fix: name(fix),
        ..row
    };
    let frozen = Meter {
        frozen: Frozen::Yes,
        ..timed(1_000, 900, "FIXBB")
    };
    let moving = Meter {
        frozen: Frozen::No,
        ..timed(800, TIME_NOT_SENT, "OTHER")
    };
    put(&mut table, &of("AAA1", "FIXBB", frozen), 100 * S);
    put(&mut table, &of("BBB2", "FIXBB", moving), 100 * S);
    for (callsign, second) in [("CCC3", 101), ("DDD4", 102)] {
        let row = Meter {
            source: name("ZBB"),
            ..of(callsign, "FIXAA", timed(2_000, 2_060, ""))
        };
        put(&mut table, &row, second * S);
    }
    list(&mut table);
    overlays(&table, 402 * S, &mut records);
    let head = records[0];
    assert_eq!(head.kind, dif::OVERLAY_METER_STATE);
    assert_eq!((head.a, head.b, head.c, head.d, head.e), (3, 0, 1, 0, 0));
    // The newest row heard applied to no flight, and is the publication's sign of life still.
    assert_eq!(i64::from_le_bytes(head.id), 300);
    let listed: Vec<_> = records[1..]
        .iter()
        .map(|o| (o.id, o.other, o.a, o.b, o.state, o.text.as_str()))
        .collect();
    let none = dif::METER_NO_ESTIMATE;
    let (cc, bb, aa) = (name("CCC3"), name("BBB2"), name("AAA1"));
    assert_eq!(
        listed,
        [
            (cc, name("FIXAA"), 2_000, -60, 0, ""),
            (bb, name("FIXBB"), 800, none, 1 | 8 | 16, "OTHER"),
            (aa, name("FIXBB"), 1_000, 100, 2 | 4 | 16, "FIXBB"),
        ]
    );
    assert_eq!((records[1].c, records[1].d), (301, 301));
    assert_eq!((records[2].c, records[2].d), (302, -1));
}

fn event(second: i64, sequence: u64, rest: &str) -> NormalizedEvent {
    let at = second * S;
    let line = format!("v1\t{at}\t{at}\t{sequence}\t{rest}");
    parse_event_line(&line).expect("row")
}

fn meter_line(sta: &str, eta: &str, frozen: &str) -> String {
    let none = "0".repeat(32);
    format!(
        "FLIGHT\t{none}\t000000\tZAU1\tMETER\tZAU\tSET\tPLAN00000007\tAAA7\tORD\tDEN\tFIXAA\t\
         FIXAA\t{sta}\t{eta}\t{frozen}"
    )
}

fn loaded(flights: usize) -> FlightDriver {
    let config = FlightDriverConfig {
        flight_capacity: flights,
        refusal_log_capacity: 16,
        conflict_log_capacity: 16,
    };
    let mut driver = flight_driver_new_bounded(config, flights).expect("driver");
    for n in 0..flights {
        let head = format!("FLIGHT\t{:032X}\t000000\tZAU1\tFLIGHT", n + 1);
        let sequence = u64::try_from(n).unwrap() * 2;
        for (place, rest) in [
            format!("{head}\tPLAN\tP{n:011}\t2"),
            format!("{head}\tIDENTITY\tT{n:06}\tKORD\tKDEN"),
        ]
        .iter()
        .enumerate()
        {
            let event = event(100, sequence + place as u64 + 1, rest);
            flight_apply_event(&mut driver, &event).expect("applied");
        }
    }
    driver
}

// The time of a cutoff's meter rows over the most flights a flight table holds: 200 rows, more than
// one centre sends in a second. Written past the test harness, so that a run in release shows it.
// REQ: OA-REG-162
#[test]
#[ignore = "a timing; run in release"]
fn time_of_a_cutoff_of_meter_rows_over_a_full_flight_table() {
    use std::io::Write as _;
    let flights = crate::flight::MAX_OFFLINE_DRIVER_FLIGHTS as u64;
    let driver = loaded(crate::flight::MAX_OFFLINE_DRIVER_FLIGHTS);
    let mut table = MeterTable::default();
    let mut spent = Vec::new();
    for second in 0..30 {
        let events = (0..200u64)
            .map(|i| {
                let n = (i * 47 + second * 200) % flights;
                let line = meter_line("5000", "4940", "NO")
                    .replace("PLAN00000007", &format!("P{n:011}"))
                    .replace("AAA7", &format!("T{n:06}"));
                event(200 + i64::try_from(second).unwrap(), i + 1, &line)
            })
            .collect();
        let batch = ReceiptBatch {
            receipt_ns: 300 * S,
            source_clock_regressions: 0,
            events,
            route_text: Default::default(),
        };
        let from = std::time::Instant::now();
        meter_cutoff(
            &mut table,
            &driver,
            *b"ZAU1",
            crate::flight::MAX_OFFLINE_DRIVER_FLIGHTS,
            &batch,
        );
        let mut records = Vec::with_capacity(LISTED_MAX + 1);
        overlays(&table, 300 * S, &mut records);
        spent.push(from.elapsed().as_micros());
    }
    spent.sort_unstable();
    assert_eq!(table.counts.applied, 6_000);
    // Every flight with a time held, the most the table takes, then a cutoff with no row and
    // nothing to let go, which only looks for flights that are over.
    let all = (0..flights)
        .map(|n| {
            let line = meter_line("5000", "4940", "NO")
                .replace("PLAN00000007", &format!("P{n:011}"))
                .replace("AAA7", &format!("T{n:06}"));
            event(299, n + 1, &line)
        })
        .collect();
    let fill = ReceiptBatch {
        receipt_ns: 300 * S,
        source_clock_regressions: 0,
        events: all,
        route_text: Default::default(),
    };
    meter_cutoff(
        &mut table,
        &driver,
        *b"ZAU1",
        crate::flight::MAX_OFFLINE_DRIVER_FLIGHTS,
        &fill,
    );
    assert_eq!(table.held.len(), crate::flight::MAX_OFFLINE_DRIVER_FLIGHTS);
    let quiet = ReceiptBatch {
        receipt_ns: 300 * S,
        source_clock_regressions: 0,
        events: Vec::new(),
        route_text: Default::default(),
    };
    let mut alone: Vec<u128> = (0..30)
        .map(|_| {
            let from = std::time::Instant::now();
            meter_cutoff(
                &mut table,
                &driver,
                *b"ZAU1",
                crate::flight::MAX_OFFLINE_DRIVER_FLIGHTS,
                &quiet,
            );
            from.elapsed().as_micros()
        })
        .collect();
    alone.sort_unstable();
    let line = format!(
        "meter cutoff, {flights} flights, 200 rows: p50 {} us, max {} us; no row, {} held: p50 {} us, max {} us\n",
        spent[spent.len() / 2],
        spent[spent.len() - 1],
        table.held.len(),
        alone[alone.len() / 2],
        alone[alone.len() - 1]
    );
    std::io::stderr().write_all(line.as_bytes()).expect("told");
}
