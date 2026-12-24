//! The step's time with a full flight table (OA-REG-018). The release measurement runs on GitHub
//! (the lane workflow with `release`, `ignored` and the filter `flight_table_measure`), prints one
//! line per case to stderr, which the test harness does not capture, and asserts only correctness,
//! never a time.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use crate::runtime::{regional_flight_report, regional_reclaim, regional_step, RegionalRuntime};
use crate::scale_load::LoadVariant;
use crate::scale_run::{centre_for, new_runtime, profile_for};
use crate::session::ReceiptBatch;
use oa_regional_session::parse_event_line;
use std::io::Write;
use std::time::Instant;

const SECOND: i64 = 1_000_000_000;
/// The flights the table and the key ledger hold.
const FLIGHTS: u128 = 8_192;
/// The messages of one measured cutoff.
const MESSAGES: u128 = 1_000;
const CUTOFFS: usize = 20;

/// One cutoff at `second` with a filed plan for each of `gufis`.
fn plans(second: i64, gufis: impl Iterator<Item = u128>) -> ReceiptBatch {
    let receipt_ns = second * SECOND;
    let events = gufis
        .enumerate()
        .map(|(index, gufi)| {
            parse_event_line(&format!(
                "v1\t{receipt_ns}\t{receipt_ns}\t{}\tFLIGHT\t{gufi:032x}\tABC101\tZAU1\tFLIGHT\tPLAN\tPLAN00000001\t2",
                index + 1
            ))
            .unwrap()
        })
        .collect();
    ReceiptBatch {
        route_text: Default::default(),
        receipt_ns,
        source_clock_regressions: 0,
        events,
    }
}

/// Steps one cutoff and gives the step's time in nanoseconds.
fn timed(runtime: &mut RegionalRuntime, batch: &ReceiptBatch) -> u64 {
    let before = Instant::now();
    let frame = regional_step(runtime, batch).unwrap();
    let ns = u64::try_from(before.elapsed().as_nanos()).unwrap_or(u64::MAX);
    regional_reclaim(runtime, frame);
    ns
}

/// The median and the largest of the cutoffs that hold `gufis(cutoff)`.
fn measure<I: Iterator<Item = u128>>(
    runtime: &mut RegionalRuntime,
    second: &mut i64,
    name: &str,
    gufis: impl Fn(usize) -> I,
) {
    let mut times: Vec<u64> = (0..CUTOFFS)
        .map(|cutoff| {
            *second += 1;
            timed(runtime, &plans(*second, gufis(cutoff)))
        })
        .collect();
    times.sort_unstable();
    let mut err = std::io::stderr();
    let _ = writeln!(
        err,
        "scale-measure\tflight-table\tcase={name}\tflights={FLIGHTS}\tcutoffs={CUTOFFS}\t\
         p50_ns={}\tmax_ns={}",
        times[CUTOFFS / 2],
        times[CUTOFFS - 1],
    );
}

// Derivation: 8,192 plans for 8,192 keys fill the table; the measured cutoffs restate 1,000 of
// them, then file 1,000 plans a cutoff for new keys, each refused, so 20 cutoffs refuse 20,000.
// REQ: OA-REG-018
#[test]
#[ignore = "release measurement, run by the lane workflow"]
fn flight_table_measure_step_times_with_a_full_table() {
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Conus), profile_for(false), false).unwrap();
    let mut second = 0;
    let per_cutoff = 1_024;
    for first in (0..FLIGHTS).step_by(per_cutoff) {
        second += 1;
        let last = first + per_cutoff as u128;
        timed(&mut runtime, &plans(second, first + 1..last + 1));
    }
    let full = regional_flight_report(&runtime);
    assert_eq!(full.flights as u128, FLIGHTS);

    measure(&mut runtime, &mut second, "known-flights", |cutoff| {
        let first = cutoff as u128 * MESSAGES % (FLIGHTS - MESSAGES);
        first + 1..first + MESSAGES + 1
    });
    let known = regional_flight_report(&runtime);
    assert_eq!(known.adapter.output_capacity_refusals, 0);
    assert_eq!(
        known.unchanged - full.unchanged,
        CUTOFFS as u64 * MESSAGES as u64
    );

    measure(&mut runtime, &mut second, "no-room", |cutoff| {
        let first = FLIGHTS + cutoff as u128 * MESSAGES;
        first + 1..first + MESSAGES + 1
    });
    let refused = regional_flight_report(&runtime);
    assert_eq!(
        refused.adapter.output_capacity_refusals,
        CUTOFFS as u64 * MESSAGES as u64
    );
    assert_eq!(refused.flights as u128, FLIGHTS);

    measure(&mut runtime, &mut second, "no-message", |_| 0..0);
}
