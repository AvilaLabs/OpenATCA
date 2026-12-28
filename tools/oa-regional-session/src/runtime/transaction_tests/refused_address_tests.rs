//! A plan refused at its filed address, through a whole cutoff: the frame, the published join, the
//! conflict alert's claim and a controller's entry (OA-FLT-095).

#![allow(clippy::indexing_slicing)]

use super::entry_unrecorded_tests::{audited, entry_at, scratch};
use super::pointout_tag_tests::{flight_rows, TRACK_ADDRESS};
use super::*;
use oa_display::interaction::Intent;

const GUFI: u128 = 1;

/// The report at `second`: the aircraft says `callsign` and squawks `squawk`.
fn report(second: i64, callsign: &str, squawk: &str) -> ReceiptBatch {
    let receipt_ns = second * surveillance::SECOND_NS;
    ReceiptBatch {
        route_text: Default::default(),
        receipt_ns,
        source_clock_regressions: 0,
        events: vec![parse_event_line(&format!(
            "v1\t{receipt_ns}\t{receipt_ns}\t{second}\tSURVEILLANCE\t00000000000000000000000000000000\t{TRACK_ADDRESS:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\t{callsign}\tACCURACY\t10000\t2000\t0\tOK\tSQUAWK\t{squawk}"
        ))
        .expect("valid synthetic report")],
    }
}

/// What a cutoff shows of the plan: drawn on the track, how it is published as joined, and whether
/// the conflict alert counts the track as one with a plan.
fn shown(runtime: &mut RegionalRuntime, batch: &ReceiptBatch) -> (Option<u128>, (u8, u32), bool) {
    let frame = regional_step(runtime, batch).expect("cutoff");
    let drawn = frame
        .flights
        .iter()
        .find(|row| row.address == TRACK_ADDRESS)
        .and_then(|row| row.view.as_ref())
        .map(|view| view.gufi);
    let view = frame.flight_data.iter().find(|view| view.gufi == GUFI);
    let join = read_frame::published::join_of(runtime, view.expect("the flight's data"));
    let buffers = runtime.frame_buffers.as_ref().expect("buffers");
    let plan = track_has_plan(
        &buffers.claimed,
        &buffers.join,
        &Default::default(),
        TRACK_ADDRESS,
    );
    (drawn, join, plan)
}

// Derivation: flight 1 is `N123AB` with the code 4123 and files the track's address. While the
// track says that name it is drawn there, published as joined by address and counted as a plan's.
// Saying another name and another code it is none of the three, and an altitude entry on the track
// is refused and changes nothing. Saying the plan's name again, the plan is back.
// REQ: OA-FLT-095
#[test]
fn a_plan_refused_at_its_address_is_off_the_track_until_the_name_agrees_again() {
    let dir = scratch("refused-address");
    let mut runtime = audited(&dir);
    let mut first = report(3, "N123AB", "4123");
    let mut beacon = flight_rows(3, GUFI, TRACK_ADDRESS, "SECTOR1")[0];
    beacon.sequence = 3_000;
    beacon.kind =
        crate::input::EventKind::Flight(crate::input::FlightOperation::SetBeacon { code: 0o4123 });
    first.events.push(beacon);
    let on = (
        Some(GUFI),
        (oa_display_interface::JOIN_ADDRESS, TRACK_ADDRESS),
        true,
    );
    assert_eq!(shown(&mut runtime, &first), on);
    // A first report under another name leaves the track with no name, which refuses nothing.
    let unread = (
        None,
        (
            oa_display_interface::JOIN_ADDRESS_UNCONFIRMED,
            TRACK_ADDRESS,
        ),
        true,
    );
    assert_eq!(shown(&mut runtime, &report(4, "XYZ9", "5555")), unread);
    let off = (None, (oa_display_interface::JOIN_NONE, 0), false);
    assert_eq!(shown(&mut runtime, &report(5, "XYZ9", "5555")), off);
    let buffers = runtime.frame_buffers.as_ref().expect("buffers");
    assert!(!buffers.claimed.contains(&TRACK_ADDRESS));
    let mut entry = entry_at(&runtime, 6, 0, Intent::SetAssignedAltitude(15_000));
    let operator = entry.events.pop().expect("the entry");
    let mut batch = report(6, "XYZ9", "5555");
    batch.events.push(operator);
    let frame = regional_step(&mut runtime, &batch).expect("cutoff");
    let refusal = &frame.controller_dispatches[0].refusal;
    assert!(refusal.contains("operator selection"), "{refusal}");
    assert!(frame
        .flight_data
        .iter()
        .all(|view| view.assigned.a_ft != 15_000));
    assert_eq!(shown(&mut runtime, &report(7, "N123AB", "5555")), unread);
    assert_eq!(shown(&mut runtime, &report(8, "N123AB", "5555")), on);
    std::fs::remove_dir_all(&dir).expect("remove the chain");
}
