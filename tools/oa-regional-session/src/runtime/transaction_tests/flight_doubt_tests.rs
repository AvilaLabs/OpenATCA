//! `FP?`: a block says so when a flight plan claims the aircraft and is not shown (S1), and is
//! silent when there is no plan or the plan is shown.

use super::*;

const TRACK_ADDRESS: u32 = 0x000abc;

/// One flight's rows at `receipt_ns`: its plan in `plan_status`, the address, and the callsign
/// `callsign`. `first_sequence` keeps the per-source sequence strictly increasing in a batch.
fn flight_rows(
    receipt_ns: i64,
    gufi: u128,
    first_sequence: u32,
    plan_status: u8,
    callsign: &str,
) -> Vec<NormalizedEvent> {
    [
        format!("FLIGHT\tPLAN\tPLAN{gufi:08}\t{plan_status}"),
        "FLIGHT\tADDRESS".to_owned(),
        format!("FLIGHT\tIDENTITY_PARTIAL\t{callsign}\t-\t-"),
    ]
    .iter()
    .zip(first_sequence..)
    .map(|(body, sequence)| {
        parse_event_line(&format!(
            "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tFLIGHT\t{gufi:032x}\t{TRACK_ADDRESS:06x}\tZAU\t{body}"
        ))
        .expect("valid synthetic flight row")
    })
    .collect()
}

/// One report of the track `N123AB`, with the flight rows of `flights` at the first scan only.
fn scan_batch(receipt_ns: i64, with_flights: &[(u128, u8, &str)]) -> ReceiptBatch {
    let mut events = vec![parse_event_line(&format!(
        "v1\t{receipt_ns}\t{receipt_ns}\t1\tSURVEILLANCE\t00000000000000000000000000000000\t{TRACK_ADDRESS:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tN123AB\tACCURACY\t10000\t2000\t0\tOK"
    ))
    .expect("valid synthetic report")];
    let mut sequence = 1;
    for &(gufi, plan_status, callsign) in with_flights {
        events.extend(flight_rows(
            receipt_ns,
            gufi,
            sequence,
            plan_status,
            callsign,
        ));
        sequence += 3;
    }
    ReceiptBatch {
        receipt_ns,
        source_clock_regressions: 0,
        events,
    }
}

/// Steps a ZAU runtime through one scan per second, the flight rows at the first, until
/// `last_second`; the drawn text rows of the last frame.
fn drawn_after(flights: &[(u128, u8, &str)], scan_seconds: &[i64]) -> Vec<String> {
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    for (index, &second) in scan_seconds.iter().enumerate() {
        let flights = if index == 0 { flights } else { &[] };
        regional_step(
            &mut runtime,
            &scan_batch(second * surveillance::SECOND_NS, flights),
        )
        .expect("one track frame");
    }
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("runtime text rows")
        .into_iter()
        .map(|row| row.text)
        .collect()
}

const FOUR_SCANS: [i64; 4] = [1, 2, 3, 4];
const ACTIVE: u8 = oa_flight::ST_ACTIVE;

fn shows_fp(rows: &[String]) -> bool {
    rows.iter().any(|row| {
        oa_display::core::traffic::is_tag_line(row) && row.split(' ').any(|w| w == "FP?")
    })
}

fn shows_callsign(rows: &[String]) -> bool {
    rows.iter().any(|row| row == "N123AB")
}

// Two flights claim one address: the block is the fallback one, says `FP?` and draws no callsign.
// REQ: OA-DSP-085
// REQ: OA-DSP-098
#[test]
fn two_flights_claiming_one_address_show_fp_and_no_callsign() {
    let rows = drawn_after(&[(1, ACTIVE, "N123AB"), (2, ACTIVE, "N123AB")], &FOUR_SCANS);
    assert!(shows_fp(&rows), "{rows:?}");
    assert!(!shows_callsign(&rows), "{rows:?}");
}

// One plan whose callsign differs from the one the aircraft transmits.
// REQ: OA-DSP-085
// REQ: OA-DSP-098
#[test]
fn a_plan_with_a_mismatched_callsign_shows_fp() {
    let rows = drawn_after(&[(1, ACTIVE, "N999ZZ")], &FOUR_SCANS);
    assert!(shows_fp(&rows), "{rows:?}");
    assert!(!shows_callsign(&rows), "{rows:?}");
}

// A plan whose last receipt is older than the track drop-after time (60 s) stops being shown,
// and the block says a plan is in doubt. One scan earlier it was shown.
// REQ: OA-DSP-085
// REQ: OA-DSP-098
#[test]
fn a_plan_whose_receipt_is_stale_beyond_the_drop_after_time_shows_fp() {
    let fresh = drawn_after(&[(1, ACTIVE, "N123AB")], &[1, 2, 3, 4, 9, 61]);
    assert!(
        shows_callsign(&fresh),
        "age 60 s is within the limit: {fresh:?}"
    );
    assert!(!shows_fp(&fresh), "{fresh:?}");
    let stale = drawn_after(&[(1, ACTIVE, "N123AB")], &[1, 2, 3, 4, 9, 62]);
    assert!(shows_fp(&stale), "{stale:?}");
    assert!(!shows_callsign(&stale), "{stale:?}");
}

// One corroborated active plan at ZAU: the full block with its callsign, and no `FP?`.
// REQ: OA-DSP-085
// REQ: OA-DSP-098
#[test]
fn a_corroborated_active_plan_shows_its_callsign_and_no_fp() {
    let rows = drawn_after(&[(1, ACTIVE, "N123AB")], &FOUR_SCANS);
    assert!(shows_callsign(&rows), "{rows:?}");
    assert!(!shows_fp(&rows), "{rows:?}");
}

// No plan at all: the fallback block as before, without `FP?`.
// REQ: OA-DSP-085
// REQ: OA-DSP-098
#[test]
fn an_aircraft_without_a_plan_shows_no_fp() {
    let rows = drawn_after(&[], &FOUR_SCANS);
    assert!(!shows_fp(&rows), "{rows:?}");
    assert!(!shows_callsign(&rows), "{rows:?}");
}

// A plan that matches the aircraft but is not active or departed (proposed) is not shown and is
// not doubt: no flight is under way on it, so it claims nothing this block holds back.
// REQ: OA-DSP-085
// REQ: OA-DSP-098
#[test]
fn a_corroborated_inactive_plan_shows_no_fp() {
    for status in [oa_flight::ST_PROPOSED, oa_flight::ST_COMPLETED] {
        let rows = drawn_after(&[(1, status, "N123AB")], &FOUR_SCANS);
        assert!(!shows_fp(&rows), "status {status}: {rows:?}");
        assert!(!shows_callsign(&rows), "status {status}: {rows:?}");
    }
}

// Every lookup status maps to doubt or none; a plan found alone is in doubt unless its identity
// matched.
// REQ: OA-DSP-085
// REQ: OA-DSP-098
#[test]
fn every_flight_view_status_maps_to_doubt_or_none() {
    let result = |status, claimants, views_written| FlightViewResult {
        status,
        claimants,
        views_written,
    };
    for (status, claimants, views, matched, expected) in [
        (FlightViewStatus::Found, 1, 1, true, false),
        (FlightViewStatus::Found, 1, 1, false, true),
        (FlightViewStatus::Found, 2, 1, true, true),
        (FlightViewStatus::Found, 1, 2, true, true),
        (FlightViewStatus::Found, 0, 0, true, true),
        (FlightViewStatus::AmbiguousAddress, 2, 0, false, true),
        (FlightViewStatus::UnknownFlight, 0, 0, false, false),
        (FlightViewStatus::UnknownCentre, 0, 0, false, true),
        (FlightViewStatus::FutureSnapshot, 1, 0, false, true),
        (FlightViewStatus::OutputCapacity, 1, 0, false, true),
    ] {
        assert_eq!(
            flight_plan_in_doubt(result(status, claimants, views), matched),
            expected,
            "{status:?} claimants {claimants} views {views} matched {matched}"
        );
    }
}

// A plan is found alone only with one claimant and one view written: either count off is not.
// REQ: OA-DSP-085
// REQ: OA-DSP-098
#[test]
fn a_plan_is_found_alone_only_with_one_claimant_and_one_view() {
    let result = |claimants, views_written| FlightViewResult {
        status: FlightViewStatus::Found,
        claimants,
        views_written,
    };
    assert!(plan_found_alone(result(1, 1)));
    assert!(!plan_found_alone(result(1, 0)));
    assert!(!plan_found_alone(result(0, 1)));
    assert!(!plan_found_alone(result(2, 1)));
    assert!(!plan_found_alone(result(1, 2)));
}
