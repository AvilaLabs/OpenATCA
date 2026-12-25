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
        route_text: Default::default(),
        receipt_ns,
        source_clock_regressions: 0,
        events,
    }
}

/// Steps a ZAU runtime through one scan per second, the flight rows at the first, until
/// `last_second`; the drawn text rows of the last frame.
fn drawn_after(flights: &[(u128, u8, &str)], scan_seconds: &[i64]) -> Vec<String> {
    drawn_by(runtime_with_centre(*b"ZAU\0"), flights, scan_seconds)
}

/// [`drawn_after`] with the radar fusion attached: its reports are the fusion's, and no radar sees
/// the aircraft.
fn drawn_with_radar(flights: &[(u128, u8, &str)], scan_seconds: &[i64]) -> Vec<String> {
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    let sites = format!(
        "{}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t5\t200\t0.000\t0.00000\n",
        crate::radar_input::SITES_HEADER
    );
    regional_attach_radar(
        &mut runtime,
        &crate::radar_input::parse_sites(sites.as_bytes()).expect("one site"),
        [7; 32],
        crate::radar_fusion::RadarFusionOptions::new(false),
    )
    .expect("radar fusion");
    drawn_by(runtime, flights, scan_seconds)
}

fn drawn_by(
    mut runtime: RegionalRuntime,
    flights: &[(u128, u8, &str)],
    scan_seconds: &[i64],
) -> Vec<String> {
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

/// One active flight at `address` with the callsign `N123AB` and the route `KAAA` to `arrival`.
fn route_flight_rows(
    receipt_ns: i64,
    gufi: u128,
    first_sequence: u32,
    address: u32,
    arrival: &str,
) -> Vec<NormalizedEvent> {
    [
        format!("FLIGHT\tPLAN\tPLAN{gufi:08}\t{ACTIVE}"),
        "FLIGHT\tADDRESS".to_owned(),
        format!("FLIGHT\tIDENTITY_PARTIAL\tN123AB\tKAAA\t{arrival}"),
    ]
    .iter()
    .zip(first_sequence..)
    .map(|(body, sequence)| {
        parse_event_line(&format!(
            "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tFLIGHT\t{gufi:032x}\t{address:06x}\tZAU\t{body}"
        ))
        .expect("valid synthetic flight row")
    })
    .collect()
}

/// The drawn text rows after four scans of the track `N123AB`, the first carrying the rows of two
/// flights of route `KAAA` to `KBBB`: the first at the track's address, the second at another
/// address and to `second_arrival`.
fn drawn_with_two_routes(second_arrival: &str) -> Vec<String> {
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    for second in 1..=4_i64 {
        let receipt_ns = second * surveillance::SECOND_NS;
        let mut batch = scan_batch(receipt_ns, &[]);
        if second == 1 {
            batch
                .events
                .extend(route_flight_rows(receipt_ns, 1, 2, TRACK_ADDRESS, "KBBB"));
            batch.events.extend(route_flight_rows(
                receipt_ns,
                2,
                5,
                TRACK_ADDRESS + 1,
                second_arrival,
            ));
        }
        regional_step(&mut runtime, &batch).expect("one track frame");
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

// The same with the radar fusion: the plan is the aircraft's by the callsign its report gave, so
// the block is the same, and one that names another callsign is still in doubt.
// REQ: OA-REG-098
// REQ: OA-DSP-085
#[test]
fn a_plan_is_matched_with_radar_as_it_is_without() {
    let rows = drawn_with_radar(&[(1, ACTIVE, "N123AB")], &FOUR_SCANS);
    assert!(shows_callsign(&rows), "{rows:?}");
    assert!(!shows_fp(&rows), "{rows:?}");
    let other = drawn_with_radar(&[(1, ACTIVE, "N999ZZ")], &FOUR_SCANS);
    assert!(shows_fp(&other), "{other:?}");
    assert!(!shows_callsign(&other), "{other:?}");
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

// Two live flights hold one callsign, departure and arrival (`C_TFMS_KEY_TWICE`) and one of them
// claims the track's address: the block says `FP?` and draws no plan callsign, as for two
// claimants of the address. With a different arrival the keys differ: no `FP?`, the plan shown.
// REQ: OA-TRK-448
#[test]
fn a_plan_key_held_by_two_live_flights_shows_fp_and_a_different_key_does_not() {
    let twice = drawn_with_two_routes("KBBB");
    assert!(shows_fp(&twice), "{twice:?}");
    assert!(!shows_callsign(&twice), "{twice:?}");
    let apart = drawn_with_two_routes("KCCC");
    assert!(!shows_fp(&apart), "{apart:?}");
    assert!(shows_callsign(&apart), "{apart:?}");
}

/// The session after four scans of the track, and the last frame: each of `flights` an active plan
/// `N123AB` at the track's address at the first, then its end (`DROP` or `COMPLETE`) at the second.
fn after_ends(flights: &[(u128, Option<&str>)]) -> (RegionalRuntime, RegionalFrame) {
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    let planned: Vec<_> = flights
        .iter()
        .map(|&(gufi, _)| (gufi, ACTIVE, "N123AB"))
        .collect();
    let mut last = None;
    for second in 1..=4_i64 {
        let receipt_ns = second * surveillance::SECOND_NS;
        let mut batch = scan_batch(receipt_ns, if second == 1 { &planned } else { &[] });
        for (&(gufi, end), sequence) in flights.iter().zip(100_u64..) {
            if let Some(end) = end.filter(|_| second == 2) {
                batch.events.push(
                    parse_event_line(&format!(
                        "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tFLIGHT\t{gufi:032x}\t{TRACK_ADDRESS:06x}\tZAU\tFLIGHT\t{end}"
                    ))
                    .expect("valid synthetic end of a plan"),
                );
            }
        }
        last = Some(regional_step(&mut runtime, &batch).expect("one track frame"));
    }
    (runtime, last.expect("four frames"))
}

/// The status of the address and the number of claimants it was decided on.
fn address_status(runtime: &mut RegionalRuntime) -> (FlightViewStatus, usize) {
    let mut views = Vec::with_capacity(4);
    let result = flight::flight_views_for_address(
        &mut runtime.flights,
        TRACK_ADDRESS,
        *b"ZAU\0",
        i64::MAX,
        &mut views,
    );
    (result.status, result.claimants)
}

fn drawn(runtime: &RegionalRuntime) -> Vec<String> {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("runtime text rows")
        .into_iter()
        .map(|row| row.text)
        .collect()
}

// A plan dropped or completed beside one that flies does not count: the flying one is the
// claimant, its plan is drawn and the frame's row, which the probe is given, holds it.
// REQ: OA-REG-002
// REQ: OA-DSP-085
#[test]
fn a_plan_not_flying_beside_one_that_flies_does_not_make_the_address_ambiguous() {
    for end in ["DROP", "COMPLETE"] {
        let (mut runtime, frame) = after_ends(&[(1, None), (2, Some(end))]);
        assert_eq!(address_status(&mut runtime), (FlightViewStatus::Found, 1));
        let rows = drawn(&runtime);
        assert!(shows_callsign(&rows), "{end}: {rows:?}");
        assert!(!shows_fp(&rows), "{end}: {rows:?}");
        let row = frame.flights.first().expect("the track's row");
        assert_eq!(row.claimants, 1, "{end}");
        assert_eq!(row.view.as_ref().map(|v| v.gufi), Some(1));
        assert_eq!(frame.flight_correlation.ambiguous_observed_tracks, 0);
    }
}

// Two plans that fly leave it open; with none flying, one or two are as doubtful as before.
// REQ: OA-REG-002
// REQ: OA-DSP-085
#[test]
fn two_flying_plans_are_ambiguous_and_plans_none_of_which_flies_count_as_before() {
    let (mut runtime, frame) = after_ends(&[(1, None), (2, None)]);
    assert_eq!(
        address_status(&mut runtime),
        (FlightViewStatus::AmbiguousAddress, 2)
    );
    assert!(shows_fp(&drawn(&runtime)));
    let row = frame.flights.first().expect("the track's row");
    assert_eq!(row.claimants, 2);
    assert!(row.view.is_none());
    assert_eq!(frame.flight_correlation.ambiguous_observed_tracks, 1);
    for (flights, claimants) in [
        (&[(1, Some("DROP"))][..], 1),
        (&[(1, Some("DROP")), (2, Some("DROP"))][..], 2),
    ] {
        let (mut runtime, _) = after_ends(flights);
        assert_eq!(
            address_status(&mut runtime),
            (FlightViewStatus::UnknownCentre, claimants)
        );
        let rows = drawn(&runtime);
        assert!(shows_fp(&rows), "{rows:?}");
        assert!(!shows_callsign(&rows), "{rows:?}");
    }
}
