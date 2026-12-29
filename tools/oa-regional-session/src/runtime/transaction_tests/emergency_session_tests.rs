//! The marked emergency through the session's own matching of tracks to flights (OA-CA-097): the
//! flights are the session's, their rows arrive on its input, and the controller's track entries
//! are its own. What the frame shows is what is asserted.

use super::*;

/// The flight of the aircraft 0, its number and its callsign.
const UAL: (u128, &str) = (1, "UAL101");
/// The flight of the aircraft 2.
const DAL: (u128, &str) = (2, "DAL202");
/// A third flight, whose plan names an aircraft that is never reported.
const SWA: (u128, &str) = (3, "SWA303");

const UNITS_REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n51\toperate\n";

fn named(callsign: &str) -> [u8; 8] {
    let mut name = [0; 8];
    name[..callsign.len()].copy_from_slice(callsign.as_bytes());
    name
}

fn session() -> Fixture {
    let mut f = chained();
    regional_set_entry_audit(
        &mut f.runtime,
        AlertControlAudit {
            audit_log: f.audit.audit_log.clone(),
            checkpoint: f.audit.checkpoint,
            registry: oa_audit_core::parse_principal_registry(UNITS_REGISTRY)
                .expect("synthetic principal registry"),
        },
    );
    f
}

/// The rows that enter `flight` with its plan on the aircraft `k`.
fn plan(flight: (u128, &str), k: u32) -> Vec<(u128, u32, String)> {
    let (gufi, callsign) = flight;
    [
        format!("FLIGHT\tPLAN\tPLAN0000000{gufi}\t2"),
        "FLIGHT\tADDRESS".to_owned(),
        format!("FLIGHT\tIDENTITY_PARTIAL\t{callsign}\t-\t-"),
        "FLIGHT\tOWNER\tSECTOR1".to_owned(),
    ]
    .into_iter()
    .map(|body| (gufi, k, body))
    .collect()
}

/// One second: the aircraft not in `silent` report, those in `calls` with that callsign, the
/// flights of `live` are renewed and `rows` arrive.
fn sky(
    f: &mut Fixture,
    second: i64,
    calls: &[(u32, &str)],
    silent: &[u32],
    live: &[(u128, u32)],
    rows: &[(u128, u32, String)],
) {
    let base = u64::try_from(second).unwrap() * 100;
    let mut events: Vec<NormalizedEvent> = TRACKS
        .iter()
        .filter(|k| !silent.contains(k))
        .map(|k| {
            let mut e = report(&f.runtime, second * S, *k, base + u64::from(*k));
            if let EventKind::Position { track_callsign, .. } = &mut e.kind {
                *track_callsign = calls.iter().find(|(a, _)| a == k).map(|(_, c)| named(c));
            }
            e
        })
        .collect();
    let mut sequence = base + 20;
    for (gufi, k, body) in rows {
        sequence += 1;
        events.push(flight_row(second, sequence, *gufi, *k, body));
    }
    for (gufi, k) in live {
        sequence += 1;
        events.push(flight_row(second, sequence, *gufi, *k, "FLIGHT\tLIVE"));
    }
    regional_step(
        &mut f.runtime,
        &ReceiptBatch {
            route_text: oa_regional_input::test_texts::all(),
            receipt_ns: second * S,
            source_clock_regressions: 0,
            events,
        },
    )
    .expect("frame");
}

/// The two flights on their aircraft, matched by the session, and the first marked.
fn marked_flight() -> Fixture {
    let mut f = session();
    let calls = [(0, UAL.1), (2, DAL.1)];
    let mut rows = plan(UAL, 0);
    rows.extend(plan(DAL, 2));
    sky(&mut f, 1, &calls, &[], &[], &[]);
    sky(&mut f, 2, &calls, &[], &[], &rows);
    for second in 3..=5 {
        sky(&mut f, second, &calls, &[], &[(1, 0), (2, 2)], &[]);
    }
    enter(&mut f, 51, 5, mark_track(0x00ac_0000));
    sky(&mut f, 6, &calls, &[], &[(1, 0), (2, 2)], &[]);
    assert_eq!(shown(&f), (0x00ac_0000, 1, "UAL101".to_owned()));
    f
}

/// The only marked emergency of the last frame: the track it is on (0 none), its flight (0 none)
/// and its callsign. The alert that carries it is under the same key.
fn shown(f: &Fixture) -> (u32, u128, String) {
    let frame = f.runtime.presentation_frame().expect("a frame");
    let [record] = frame.emergencies.as_slice() else {
        panic!("one emergency: {:?}", frame.emergencies);
    };
    let alerts = emergency_alerts_of(&f.runtime);
    assert!(
        alerts.iter().any(|a| a.0 == record.alert_key),
        "no alert: {alerts:?}"
    );
    (
        record.key,
        u128::from_be_bytes(record.gufi),
        String::from_utf8_lossy(&record.callsign)
            .trim_end_matches([' ', '\0'])
            .to_owned(),
    )
}

fn track_entry(f: &mut Fixture, second: i64, op: crate::track_control::TrackOp, gufi: u128) {
    crate::runtime::regional_track_entry(
        &mut f.runtime,
        &crate::track_control::TrackCommand {
            principal: 1,
            time_ns: second * S,
            op,
            address: 0x00ac_0000,
            gufi,
        },
    )
    .expect("track entry is accepted");
}

const BOTH: [(u32, &str); 2] = [(0, "UAL101"), (2, "DAL202")];
const BOTH_LIVE: [(u128, u32); 2] = [(1, 0), (2, 2)];

// Derivation: a suspended data block changes nothing of whose emergency it is or where it is.
// REQ: OA-CA-097
#[test]
fn a_suspended_track_keeps_its_mark() {
    let mut f = marked_flight();
    track_entry(&mut f, 6, crate::track_control::TrackOp::Suspend, 1);
    for second in 7..=9 {
        sky(&mut f, second, &BOTH, &[], &BOTH_LIVE, &[]);
        assert_eq!(shown(&f), (0x00ac_0000, 1, "UAL101".to_owned()));
    }
}

// Derivation: the marked aircraft stops reporting. While its track coasts the mark is on it; when
// the track is dropped the mark stays listed with the flight and no track; the flight's aircraft
// reporting again with the flight's callsign has it back.
// REQ: OA-CA-097
#[test]
fn a_coasting_track_keeps_its_mark_and_a_dropped_one_leaves_it_listed() {
    let mut f = marked_flight();
    for second in 7..=10 {
        sky(&mut f, second, &BOTH, &[0], &BOTH_LIVE, &[]);
        assert_eq!(shown(&f), (0x00ac_0000, 1, "UAL101".to_owned()));
    }
    for second in 11..=90 {
        sky(&mut f, second, &BOTH, &[0], &BOTH_LIVE, &[]);
    }
    assert_eq!(shown(&f), (0, 1, "UAL101".to_owned()));
    for second in 91..=94 {
        sky(&mut f, second, &BOTH, &[], &BOTH_LIVE, &[]);
    }
    assert_eq!(shown(&f), (0x00ac_0000, 1, "UAL101".to_owned()));
}

/// The words of the status lines of `kind` in the last frame.
fn told(f: &Fixture, kind: u8) -> Vec<String> {
    f.runtime
        .presentation_frame()
        .expect("a frame")
        .statuses
        .iter()
        .filter(|s| s.kind == kind)
        .map(|s| s.text.as_str().to_owned())
        .collect()
}

fn checks(f: &Fixture) -> Vec<String> {
    told(f, oa_display_interface::STATUS_EMERGENCY_CHECK)
}

// Derivation: the flight is closed in each of the three ways. The mark stays on the aircraft that
// still reports, the controller is told that the flight is gone from it, and it stays listed with
// no track when that track is lost. Nothing is told once it is checked.
// REQ: OA-CA-097
#[test]
fn a_closed_flight_leaves_the_mark_on_its_aircraft_and_is_told() {
    for close in ["FLIGHT\tCOMPLETE", "FLIGHT\tCANCEL", "FLIGHT\tDROP"] {
        let mut f = marked_flight();
        let row = [(1, 0, close.to_owned())];
        sky(&mut f, 7, &BOTH, &[], &[(2, 2)], &row);
        sky(&mut f, 8, &BOTH, &[], &[(2, 2)], &[]);
        assert_eq!(shown(&f), (0x00ac_0000, 0, "UAL101".to_owned()), "{close}");
        assert_eq!(
            checks(&f),
            ["E1 NOW NO FLIGHT, WAS UAL101: CHECK AIRCRAFT"],
            "{close}"
        );
        sky(&mut f, 9, &BOTH, &[], &[(2, 2)], &[]);
        // The line came up with the frame of second 7: two seconds later it can have been read.
        let read = AlertControlRequest::EmergencyChecked { ids: vec![1] };
        enter(&mut f, 51, 9, read);
        sky(&mut f, 10, &BOTH, &[], &[(2, 2)], &[]);
        assert!(checks(&f).is_empty(), "{close}");
        for second in 11..=90 {
            sky(&mut f, second, &BOTH, &[0], &[(2, 2)], &[]);
        }
        assert_eq!(shown(&f), (0, 0, "UAL101".to_owned()), "{close}");
    }
}

// Derivation: the two aircraft broadcast each other's callsign, so the session ties neither
// flight. The mark stays on the aircraft it was on and the controller is told what that aircraft
// now calls itself.
// REQ: OA-CA-097
#[test]
fn a_swap_of_callsigns_leaves_the_mark_on_its_aircraft_and_is_told() {
    let mut f = marked_flight();
    let swapped = [(0, DAL.1), (2, UAL.1)];
    for second in 7..=10 {
        sky(&mut f, second, &swapped, &[], &BOTH_LIVE, &[]);
        // The session may take a report or two to untie the flight; the mark stays throughout.
        assert_eq!(shown(&f).0, 0x00ac_0000);
    }
    assert_eq!(shown(&f), (0x00ac_0000, 0, "DAL202".to_owned()));
    assert_eq!(checks(&f), ["E1 NOW DAL202, WAS UAL101: CHECK AIRCRAFT"]);
}

// Derivation: the flight data is corrected so that the two flights are on each other's aircraft,
// and the aircraft broadcast accordingly. The mark is on the aircraft: it does not follow the
// data, and the controller is told what the aircraft is now. A DROP of that aircraft's track then
// moves nothing either. The controller's move takes it to the other aircraft.
// REQ: OA-CA-097
#[test]
fn a_flight_that_moves_to_another_aircraft_leaves_the_mark() {
    let mut f = marked_flight();
    let swapped = [(0, DAL.1), (2, UAL.1)];
    let rows = [
        (1, 2, "FLIGHT\tADDRESS".to_owned()),
        (2, 0, "FLIGHT\tADDRESS".to_owned()),
    ];
    sky(&mut f, 7, &swapped, &[], &[], &rows);
    for second in 8..=10 {
        sky(&mut f, second, &swapped, &[], &[(1, 2), (2, 0)], &[]);
    }
    assert_eq!(shown(&f), (0x00ac_0000, 2, "DAL202".to_owned()));
    assert_eq!(checks(&f), ["E1 NOW DAL202, WAS UAL101: CHECK AIRCRAFT"]);
    track_entry(&mut f, 10, crate::track_control::TrackOp::Drop, 2);
    sky(&mut f, 11, &swapped, &[], &[(1, 2), (2, 0)], &[]);
    assert_eq!(shown(&f).0, 0x00ac_0000);
    let to = AlertControlRequest::EmergencyMove {
        id: 1,
        key: 0x00ac_0002,
    };
    enter(&mut f, 51, 11, to);
    sky(&mut f, 12, &swapped, &[], &[(1, 2), (2, 0)], &[]);
    assert_eq!(shown(&f), (0x00ac_0002, 1, "UAL101".to_owned()));
    assert!(checks(&f).is_empty());
}

// Derivation: the flight data puts the marked flight on another aircraft, which is not reported,
// and enters another flight on this one, which broadcasts that flight's callsign. The mark stays
// on the aircraft, now under the second flight, and the controller is told.
// REQ: OA-CA-097
#[test]
fn a_track_taken_by_another_flight_keeps_the_mark_and_is_told() {
    let mut f = marked_flight();
    let taken = [(0, SWA.1), (2, DAL.1)];
    let mut rows = vec![(1, 9, "FLIGHT\tADDRESS".to_owned())];
    rows.extend(plan(SWA, 0));
    sky(&mut f, 7, &taken, &[], &[(2, 2)], &rows);
    for second in 8..=10 {
        sky(&mut f, second, &taken, &[], &[(1, 9), (2, 2), (3, 0)], &[]);
    }
    assert_eq!(shown(&f), (0x00ac_0000, 3, "SWA303".to_owned()));
    assert_eq!(checks(&f), ["E1 NOW SWA303, WAS UAL101: CHECK AIRCRAFT"]);
}

// Derivation: the marked flight is closed and its aircraft's track is lost. Another flight is then
// entered on the same address, which reports again with that flight's callsign. It calls itself
// something else: the mark is not put on it and says one track was possible.
// REQ: OA-CA-097
#[test]
fn an_address_used_again_after_the_track_is_lost_does_not_take_the_mark() {
    let mut f = marked_flight();
    let row = [(1, 0, "FLIGHT\tCANCEL".to_owned())];
    sky(&mut f, 7, &BOTH, &[], &[(2, 2)], &row);
    for second in 8..=90 {
        sky(&mut f, second, &BOTH, &[0], &[(2, 2)], &[]);
    }
    let reused = [(0, SWA.1), (2, DAL.1)];
    sky(&mut f, 91, &reused, &[], &[(2, 2)], &plan(SWA, 0));
    for second in 92..=96 {
        sky(&mut f, second, &reused, &[], &[(2, 2), (3, 0)], &[]);
    }
    // Off a track, the key is of the one it may be.
    assert_eq!(shown(&f), (0x00ac_0000, 0, "UAL101".to_owned()));
    let record = f.runtime.presentation_frame().unwrap().emergencies[0];
    assert_eq!(record.flags & oa_display_interface::EMERGENCY_ON_TRACK, 0);
    assert_eq!(record.possible, 1);
}

// Derivation: a marked aircraft that then squawks radio failure: the mark does not take the
// failure's place. The frame lists both for the aircraft, the failure unacknowledged and sounding,
// the mark quiet; the code states an emergency under the general one, so it is among its sources. The same for a failure squawked before the mark.
// REQ: OA-CA-096
#[test]
fn a_radio_failure_keeps_its_own_alert_and_sound_beside_a_mark() {
    use oa_display_interface::{
        AURAL_START, EMERGENCY_SOURCE_CODE as CODE, EMERGENCY_SOURCE_CONTROLLER as CTL,
    };
    let a = 0x00ac_0000;
    for marked_first in [true, false] {
        let mut f = chained();
        let early: &[(u32, u16)] = if marked_first { &[] } else { &[(0, 0o7600)] };
        for second in 1..=5 {
            step_emergency(&mut f.runtime, second, early, &[]);
        }
        enter(&mut f, 51, 5, mark_track(a));
        step_emergency(&mut f.runtime, 6, &[(0, 0o7600)], &[]);
        assert_eq!(
            emergency_alerts_of(&f.runtime),
            [(a, 0o7700, CTL | CODE, 1), (a, 0o7600, CODE, 0)]
        );
        assert_eq!(
            emergency_words_of(&f.runtime),
            ["AC0000 EMERGENCY STATED P51", "AC0000 RADIO FAILURE 7600"]
        );
        let phase = if marked_first {
            AURAL_START
        } else {
            oa_display_interface::AURAL_CONTINUING
        };
        assert_eq!(emergency_sounds_of(&f.runtime), [(4, phase, 0)]);
    }
}

// Derivation: an aircraft with no flight is marked and the controller tags it to a flight: the
// mark takes its label. The track is dropped from the flight: the mark stays with the track.
// It is tagged to another flight: the mark goes with the track to that flight. After each entry
// the frame lists the emergency on that track under what the track now is.
// REQ: OA-CA-097
#[test]
fn a_tagged_dropped_and_retagged_track_keeps_its_mark_and_the_frame_says_so() {
    use crate::track_control::TrackOp;
    let mut f = session();
    let mut rows = plan(SWA, 9);
    rows.extend(plan(DAL, 8));
    let live = [(3, 9), (2, 8)];
    sky(&mut f, 1, &[], &[], &[], &[]);
    sky(&mut f, 2, &[], &[], &[], &rows);
    for second in 3..=5 {
        sky(&mut f, second, &[], &[], &live, &[]);
    }
    let a = 0x00ac_0000;
    enter(&mut f, 51, 5, mark_track(a));
    sky(&mut f, 6, &[], &[], &live, &[]);
    assert_eq!(shown(&f), (a, 0, String::new()));
    let tag = |callsign| TrackOp::Tag {
        callsign: named(callsign),
        key: a,
    };
    track_entry(&mut f, 6, tag(SWA.1), 0);
    sky(&mut f, 7, &[], &[], &live, &[]);
    assert_eq!(shown(&f), (a, 3, "SWA303".to_owned()));
    track_entry(&mut f, 7, TrackOp::Drop, 3);
    sky(&mut f, 8, &[], &[], &live, &[]);
    assert_eq!(shown(&f), (a, 0, String::new()));
    assert_eq!(checks(&f), ["E1 NOW NO FLIGHT, WAS SWA303: CHECK AIRCRAFT"]);
    track_entry(&mut f, 8, tag(DAL.1), 0);
    sky(&mut f, 9, &[], &[], &live, &[]);
    assert_eq!(shown(&f), (a, 2, "DAL202".to_owned()));
    assert_eq!(checks(&f), ["E1 NOW DAL202, WAS SWA303: CHECK AIRCRAFT"]);
}

// Derivation: the same, but the controller acknowledged the squawk by command before marking. The
// acknowledgment is the code's and outlives the mark: ending the mark makes no sound.
// REQ: OA-CA-096
#[test]
fn a_squawk_acknowledged_by_command_stays_quiet_when_the_mark_ends() {
    let mut f = chained();
    let a = 0x00ac_0000;
    for second in 1..=5 {
        step_emergency(&mut f.runtime, second, &[(0, 0o7700)], &[]);
    }
    let acknowledge = AlertControlRequest::EmergencyAcknowledge {
        addr: a,
        code: 0o7700,
    };
    enter(&mut f, 51, 5, acknowledge);
    step_emergency(&mut f.runtime, 6, &[(0, 0o7700)], &[]);
    enter(&mut f, 51, 6, mark_track(a));
    step_emergency(&mut f.runtime, 7, &[(0, 0o7700)], &[]);
    enter(&mut f, 51, 7, end_mark(1, Some(a), None));
    step_emergency(&mut f.runtime, 8, &[(0, 0o7700)], &[]);
    assert_eq!(
        emergency_alerts_of(&f.runtime),
        [(a, 0o7700, oa_display_interface::EMERGENCY_SOURCE_CODE, 1)]
    );
    assert!(emergency_sounds_of(&f.runtime).is_empty());
}

fn not_passed(f: &Fixture) -> Vec<String> {
    told(f, oa_display_interface::STATUS_EMERGENCY_NOT_PASSED)
}

// Derivation: the marked flight is offered to another facility and then taken by it, both on the
// session's flight table. The sending position is told from the offer, and still after the take,
// until it enters that it has passed the emergency by voice; another position cannot enter it. A
// handoff withdrawn takes the need away.
// REQ: OA-CA-099
#[test]
fn a_handoff_out_of_the_facility_is_told_until_the_sender_says_it_is_passed() {
    let offer = [(1, 0, "FLIGHT\tHO_OFFER\tZKC".to_owned())];
    let mut f = marked_flight();
    sky(&mut f, 7, &BOTH, &[], &BOTH_LIVE, &offer);
    let line = "EMERGENCY E1 UAL101 NOT SENT TO ZKC: SECTOR1 PASS IT BY VOICE";
    assert_eq!(not_passed(&f), [line]);
    sky(
        &mut f,
        8,
        &BOTH,
        &[],
        &BOTH_LIVE,
        &[(1, 0, "FLIGHT\tHO_ACCEPT\tZKC".to_owned())],
    );
    sky(
        &mut f,
        9,
        &BOTH,
        &[],
        &BOTH_LIVE,
        &[(1, 0, "FLIGHT\tHO_TAKE\tZKC".to_owned())],
    );
    sky(&mut f, 10, &BOTH, &[], &BOTH_LIVE, &[]);
    let frame = f.runtime.presentation_frame().unwrap();
    let owner = frame
        .flights
        .iter()
        .find(|x| x.key == 0x00ac_0000)
        .map(|x| x.owner);
    assert_eq!(owner, Some(named("ZKC")), "the take was taken");
    assert_eq!(not_passed(&f), [line]);
    let passed = AlertControlRequest::EmergencyPassed {
        id: 1,
        callsign: [0; 8],
    };
    let reason = enter_refused(&mut f, 51, 10, passed.clone());
    assert_eq!(reason, crate::emergency_marks::NOT_THE_SENDER);
    enter(&mut f, 1, 10, passed);
    sky(&mut f, 11, &BOTH, &[], &BOTH_LIVE, &[]);
    assert!(not_passed(&f).is_empty());

    let mut f = marked_flight();
    sky(&mut f, 7, &BOTH, &[], &BOTH_LIVE, &offer);
    assert_eq!(not_passed(&f).len(), 1);
    let retract = [(1, 0, "FLIGHT\tHO_RETRACT\tSECTOR1".to_owned())];
    sky(&mut f, 8, &BOTH, &[], &BOTH_LIVE, &retract);
    assert!(not_passed(&f).is_empty());

    // Offered and taken within one second: no frame ever shows the offer.
    let mut f = marked_flight();
    let rows = [
        (1, 0, "FLIGHT\tHO_OFFER\tZKC".to_owned()),
        (1, 0, "FLIGHT\tOWNER\tZKC".to_owned()),
    ];
    sky(&mut f, 7, &BOTH, &[], &BOTH_LIVE, &rows);
    sky(&mut f, 8, &BOTH, &[], &BOTH_LIVE, &[]);
    let frame = f.runtime.presentation_frame().unwrap();
    let held = frame.flights.iter().find(|x| x.key == 0x00ac_0000);
    assert_eq!(
        held.map(|x| (x.owner, x.handoff_state)),
        Some((named("ZKC"), 0)),
        "taken, with no handoff left to see"
    );
    assert_eq!(not_passed(&f), [line]);
}

// Derivation: what is passed by voice is of the details as they then are. A detail stated, changed or
// set back afterwards makes the flight due again while the other facility has the offer; the same
// value stated again does not, and a session under rules before 22 keeps the word as said. A marked
// flight's offer says nothing of the other flight, which has no mark.
// REQ: OA-CA-099
#[test]
fn a_detail_changed_after_it_was_passed_is_to_be_passed_again() {
    use crate::emergency_marks::{Detail, DetailField};
    let line = "EMERGENCY E1 UAL101 NOT SENT TO ZKC: SECTOR1 PASS IT BY VOICE";
    let offer = [
        (1, 0, "FLIGHT\tHO_OFFER\tZKC".to_owned()),
        (2, 2, "FLIGHT\tHO_OFFER\tZKC".to_owned()),
    ];
    let passed = || AlertControlRequest::EmergencyPassed {
        id: 1,
        callsign: [0; 8],
    };
    let persons = |count| AlertControlRequest::EmergencyDetail {
        id: 1,
        detail: Detail::Persons(count),
    };
    let clear = || AlertControlRequest::EmergencyClear {
        id: 1,
        field: DetailField::Persons,
    };
    for (rules, again) in [(None, vec![line]), (Some(21), vec![])] {
        let mut f = marked_flight();
        if let Some(number) = rules {
            crate::runtime::regional_set_rules(&mut f.runtime, number);
        }
        sky(&mut f, 7, &BOTH, &[], &BOTH_LIVE, &offer);
        assert_eq!(not_passed(&f), [line]);
        let steps = [
            (passed(), Vec::new()),
            (persons(3), again.clone()),
            (passed(), Vec::new()),
            (persons(3), Vec::new()),
            (persons(4), again.clone()),
            (passed(), Vec::new()),
            (clear(), again.clone()),
        ];
        for (second, (request, told)) in (8..).zip(steps) {
            // Where nothing is due there is nothing to say was passed.
            if matches!(request, AlertControlRequest::EmergencyPassed { .. })
                && not_passed(&f).is_empty()
            {
                continue;
            }
            enter(&mut f, 1, second - 1, request);
            sky(&mut f, second, &BOTH, &[], &BOTH_LIVE, &[]);
            assert_eq!(not_passed(&f), told, "rules {rules:?}, second {second}");
        }
    }
}

// Derivation: the type shown is the flight's while a controller has stated none, the controller's
// once stated, and the flight's again when that one is set back.
// REQ: OA-CA-098
#[test]
fn the_type_is_the_flights_until_a_controller_states_one() {
    use crate::emergency_marks::{Detail, DetailField, TypeName};
    let mut f = marked_flight();
    let rows = [(1, 0, "FLIGHT\tTYPE\tA320".to_owned())];
    sky(&mut f, 7, &BOTH, &[], &BOTH_LIVE, &rows);
    let held = |f: &Fixture| {
        let t = f.runtime.presentation_frame().unwrap().emergencies[0].aircraft_type;
        (t.text.as_str().to_owned(), t.at_ns != i64::MIN)
    };
    assert_eq!(held(&f), ("A320".to_owned(), false));
    let detail = Detail::Type(TypeName::new(b"B738").unwrap());
    let stated = AlertControlRequest::EmergencyDetail { id: 1, detail };
    enter(&mut f, 51, 7, stated);
    sky(&mut f, 8, &BOTH, &[], &BOTH_LIVE, &[]);
    assert_eq!(held(&f), ("B738".to_owned(), true));
    let field = DetailField::Type;
    enter(
        &mut f,
        51,
        8,
        AlertControlRequest::EmergencyClear { id: 1, field },
    );
    sky(&mut f, 9, &BOTH, &[], &BOTH_LIVE, &[]);
    assert_eq!(held(&f), ("A320".to_owned(), false));
}

// Derivation: the sector is told to pass it by voice however another facility came to have the
// flight: here it was offered and taken before the mark was made, and then the mark is moved onto
// such a flight's aircraft. Back with a sector of this facility, nothing is to be passed.
// REQ: OA-CA-099
#[test]
fn a_mark_made_or_moved_onto_a_flight_already_elsewhere_is_to_be_passed() {
    let taken = |f: &mut Fixture| {
        for (second, body) in [(6, "HO_OFFER"), (7, "HO_ACCEPT"), (8, "HO_TAKE")] {
            let row = [(1, 0, format!("FLIGHT\t{body}\tZKC"))];
            sky(f, second, &BOTH, &[], &BOTH_LIVE, &row);
        }
    };
    let line = "EMERGENCY E1 UAL101 NOT SENT TO ZKC: SECTOR1 PASS IT BY VOICE";
    let calls = BOTH;
    let mut rows = plan(UAL, 0);
    rows.extend(plan(DAL, 2));
    for moved in [false, true] {
        let mut f = session();
        sky(&mut f, 1, &calls, &[], &[], &[]);
        sky(&mut f, 2, &calls, &[], &[], &rows);
        for second in 3..=5 {
            sky(&mut f, second, &calls, &[], &BOTH_LIVE, &[]);
        }
        taken(&mut f);
        let key = if moved { 0x00ac_0002 } else { 0x00ac_0000 };
        enter(&mut f, 1, 8, mark_track(key));
        sky(&mut f, 9, &calls, &[], &BOTH_LIVE, &[]);
        if moved {
            assert!(not_passed(&f).is_empty());
            let request = AlertControlRequest::EmergencyMove {
                id: 1,
                key: 0x00ac_0000,
            };
            enter(&mut f, 1, 9, request);
            sky(&mut f, 10, &calls, &[], &BOTH_LIVE, &[]);
        }
        assert_eq!(not_passed(&f), [line], "moved {moved}");
        let back = [(1, 0, "FLIGHT\tOWNER\tSECTOR1".to_owned())];
        sky(&mut f, 11, &calls, &[], &BOTH_LIVE, &back);
        sky(&mut f, 12, &calls, &[], &BOTH_LIVE, &[]);
        let owner = f
            .runtime
            .presentation_frame()
            .unwrap()
            .flights
            .iter()
            .find(|x| x.key == 0x00ac_0000)
            .map(|x| x.owner);
        if owner == Some(named("SECTOR1")) {
            assert!(not_passed(&f).is_empty());
        }
    }
}

// Derivation: a flight that is on no track is marked by its callsign while surveillance is
// withheld, and so is a pilot whose name no flight has. Each is listed with no track and no
// position. When the flight's aircraft is seen and the flight tied to it, the mark goes on that
// track by itself and CHECK is up; the typed name stays off.
// REQ: OA-CA-095, OA-CA-097
#[test]
fn a_flight_on_no_track_is_marked_while_surveillance_is_withheld() {
    use crate::runtime::{regional_select_automation_mode, RegionalAutomationMode};
    let mut f = marked_flight();
    let live = [(1, 0), (2, 2), (3, 9)];
    sky(&mut f, 7, &BOTH, &[], &BOTH_LIVE, &plan(SWA, 9));
    regional_select_automation_mode(&mut f.runtime, RegionalAutomationMode::FlightDataOnly)
        .unwrap();
    sky(&mut f, 8, &BOTH, &[], &live, &[]);
    let request = |word: &str| AlertControlRequest::EmergencyFlight {
        plan: [0; 12],
        callsign: named(word),
    };
    enter(&mut f, 1, 8, request(SWA.1));
    enter(&mut f, 1, 8, request("ZZZ1"));
    sky(&mut f, 9, &BOTH, &[], &live, &[]);
    let record = f.runtime.presentation_frame().unwrap().emergencies[1];
    assert_eq!(record.id, 2);
    assert_eq!(
        record.flags
            & (oa_display_interface::EMERGENCY_ON_TRACK
                | oa_display_interface::EMERGENCY_HAS_POSITION),
        0
    );
    assert_eq!(u128::from_be_bytes(record.gufi), SWA.0);
    regional_select_automation_mode(&mut f.runtime, RegionalAutomationMode::Surveillance).unwrap();
    // The flight's aircraft is the one at 3, seen with the flight's callsign.
    let calls = [(0, UAL.1), (2, DAL.1), (3, SWA.1)];
    let refiled = [(3, 3, "FLIGHT\tADDRESS".to_owned())];
    let live = [(1, 0), (2, 2), (3, 3)];
    sky(&mut f, 10, &calls, &[], &live, &refiled);
    for second in 11..=14 {
        sky(&mut f, second, &calls, &[], &live, &[]);
    }
    let record = f.runtime.presentation_frame().unwrap().emergencies[1];
    assert_eq!(record.key, 0x00ac_0003);
    assert_ne!(record.flags & oa_display_interface::EMERGENCY_ON_TRACK, 0);
    assert!(
        checks(&f)
            .iter()
            .any(|c| c.starts_with("E2 SWA303 ON TRACK")),
        "{:?}",
        checks(&f)
    );
    assert_ne!(
        record.flags & oa_display_interface::EMERGENCY_FIRST_TRACK,
        0
    );
    let typed = f.runtime.presentation_frame().unwrap().emergencies[2];
    let flags = oa_display_interface::EMERGENCY_OF_FLIGHT
        | oa_display_interface::EMERGENCY_ON_TRACK
        | oa_display_interface::EMERGENCY_HAS_POSITION;
    assert_eq!((typed.id, typed.flags & flags, typed.key), (3, 0, 0));
}

// Derivation: the controller shows flight data only. A track the tracker holds is marked by its
// key, and the mark is on it; when the track dies, still unshown, the mark comes off and that is
// told until acknowledged.
// REQ: OA-CA-095, OA-CA-097
#[test]
fn a_held_track_is_marked_and_lost_while_the_picture_is_withheld() {
    use crate::runtime::{regional_select_automation_mode, RegionalAutomationMode};
    let mut f = marked_flight();
    regional_select_automation_mode(&mut f.runtime, RegionalAutomationMode::FlightDataOnly)
        .unwrap();
    sky(&mut f, 7, &BOTH, &[], &BOTH_LIVE, &[]);
    enter(&mut f, 51, 7, mark_track(0x00ac_0002));
    // Its flight and its handoff are known from the flight table, as they are with a picture.
    let offer = [(2, 2, "FLIGHT\tHO_OFFER\tZKC".to_owned())];
    sky(&mut f, 8, &BOTH, &[], &BOTH_LIVE, &offer);
    let record = f.runtime.presentation_frame().unwrap().emergencies[1];
    assert_eq!(record.key, 0x00ac_0002);
    assert_ne!(record.flags & oa_display_interface::EMERGENCY_ON_TRACK, 0);
    assert_eq!(
        (record.gufi, record.callsign, record.pass),
        (DAL.0.to_be_bytes(), named(DAL.1), named(DAL.1))
    );
    let lines = not_passed(&f);
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("EMERGENCY E2 DAL202 NOT SENT TO ZKC")),
        "{lines:?}"
    );
    // A callsign that reads as the other aircraft's key is a word no entry takes for either.
    assert_eq!(
        crate::runtime::regional_callsign_of_key_word(&f.runtime, 0x00ac_0002),
        None
    );
    let calls = [(0, UAL.1), (1, "AC0002"), (2, DAL.1)];
    sky(&mut f, 9, &calls, &[], &BOTH_LIVE, &[]);
    assert_eq!(
        crate::runtime::regional_callsign_of_key_word(&f.runtime, 0x00ac_0002).as_deref(),
        Some("AC0002")
    );
    for second in 10..=90 {
        sky(&mut f, second, &BOTH, &[2], &BOTH_LIVE, &[]);
    }
    let lines = checks(&f);
    assert!(
        lines.iter().any(|c| c.starts_with("E2 OFF TRACK ")),
        "{lines:?}"
    );
    enter(
        &mut f,
        1,
        90,
        AlertControlRequest::EmergencyChecked { ids: vec![2] },
    );
    sky(&mut f, 91, &BOTH, &[2], &BOTH_LIVE, &[]);
    assert!(checks(&f).is_empty(), "{:?}", checks(&f));
}

// Derivation: a marked aircraft squawks radio failure and its track is then lost. The mark stays
// listed, and the failure with it, as last known.
// REQ: OA-CA-096
#[test]
fn a_radio_failure_stays_on_a_mark_with_no_track() {
    let a = 0x00ac_0000;
    let mut f = chained();
    for second in 1..=5 {
        step_emergency(&mut f.runtime, second, &[], &[]);
    }
    enter(&mut f, 51, 5, mark_track(a));
    step_emergency(&mut f.runtime, 6, &[(0, 0o7600)], &[]);
    for second in 7..=90 {
        let other = report(&f.runtime, second * S, 1, second as u64 * 100);
        regional_step(
            &mut f.runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: second * S,
                source_clock_regressions: 0,
                events: vec![other],
            },
        )
        .expect("frame");
    }
    let key = oa_display_interface::EMERGENCY_UNATTACHED_KEY | 1;
    let codes: Vec<(u32, u32)> = emergency_alerts_of(&f.runtime)
        .iter()
        .map(|a| (a.0, a.1))
        .collect();
    assert_eq!(codes, [(key, 0o7700), (key, 0o7600)]);
}

/// The table after the frame of second 7, with the entry `request` before it.
fn after_entry(f: &mut Fixture, request: AlertControlRequest, name: &str) -> Vec<String> {
    let mut audit = AlertControlAudit {
        audit_log: f.audit.audit_log.with_extension(name),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_audit_core::parse_principal_registry(UNITS_REGISTRY).unwrap(),
    };
    regional_alert_control(&mut f.runtime, &mut audit, &command(51, 6, request)).expect("accepted");
    sky(f, 7, &BOTH, &[], &BOTH_LIVE, &[]);
    surveillance::surveillance_emergency_marks(&f.runtime.surveillance)
        .rows()
        .iter()
        .map(|row| format!("{:?} {row:?}", row.notice()))
        .collect()
}

// Derivation: a session restored from its checkpoint has made no frame yet, so nothing says which
// flight is on which track. A mark of an aircraft with a flight, one by a flight's name, a move and
// an end entered then leave after the next frame what they leave in the session that went on, and
// tell the controller nothing more.
// REQ: OA-CA-095, OA-CA-097
#[test]
fn an_entry_before_the_first_frame_after_a_restore_is_as_any_other() {
    let dal = 0x00ac_0002;
    let flight = AlertControlRequest::EmergencyFlight {
        callsign: named(DAL.1),
        plan: [0; 12],
    };
    for (at, request) in [
        mark_track(dal),
        flight,
        AlertControlRequest::EmergencyMove { id: 1, key: dal },
        end_mark(1, Some(0x00ac_0000), None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut f = marked_flight();
        let restored = crate::runtime::regional_checkpoint_clone(&f.runtime).expect("a checkpoint");
        let went_on = after_entry(&mut f, request.clone(), &format!("a{at}"));
        f.runtime = restored;
        let after = after_entry(&mut f, request.clone(), &format!("b{at}"));
        assert_eq!(after, went_on, "{request:?}");
    }
}

// Derivation: the picture is withheld when the session's checkpoint is taken. A track the tracker
// holds is pointed at in the session restored from it as in the one that went on, and a mark put on
// it before the next frame has the same flight and callsign in both at once.
// REQ: OA-CA-095, OA-CA-097
#[test]
fn a_restored_session_knows_that_its_last_frame_showed_no_tracks() {
    use crate::runtime::{
        regional_checkpoint_clone, regional_held_unshown, regional_select_automation_mode,
        RegionalAutomationMode,
    };
    let dal = 0x00ac_0002;
    let mut f = marked_flight();
    regional_select_automation_mode(&mut f.runtime, RegionalAutomationMode::FlightDataOnly)
        .unwrap();
    sky(&mut f, 7, &BOTH, &[], &BOTH_LIVE, &[]);
    let restored = regional_checkpoint_clone(&f.runtime).expect("a checkpoint");
    assert!(regional_held_unshown(&f.runtime, dal));
    assert!(regional_held_unshown(&restored, dal));
    let marked = |f: &mut Fixture, name: &str| {
        let mut audit = AlertControlAudit {
            audit_log: f.audit.audit_log.with_extension(name),
            checkpoint: oa_audit_core::genesis(),
            registry: oa_audit_core::parse_principal_registry(UNITS_REGISTRY).unwrap(),
        };
        regional_alert_control(&mut f.runtime, &mut audit, &command(51, 7, mark_track(dal)))
            .expect("accepted");
        surveillance::surveillance_emergency_marks(&f.runtime.surveillance)
            .rows()
            .to_vec()
    };
    let went_on = marked(&mut f, "a");
    f.runtime = restored;
    assert_eq!(marked(&mut f, "b"), went_on);
}

// Derivation: the label of a marked aircraft changes and is told, and then the clock of the reports
// is set back 40 s while the session's own goes on, so the tracker takes none of them for a time. A
// frame dated before the last is refused and changes nothing. The change is acknowledged two seconds
// after it was told, as with a clock that is right.
// REQ: OA-CA-097
#[test]
fn a_change_is_acknowledged_after_the_clock_of_the_reports_steps_back() {
    let mut f = marked_flight();
    for second in 7..=60 {
        sky(&mut f, second, &BOTH, &[], &BOTH_LIVE, &[]);
    }
    let gone = [(1, 0, "FLIGHT\tCANCEL".to_owned())];
    sky(&mut f, 61, &BOTH, &[], &[(2, 2)], &gone);
    sky(&mut f, 62, &BOTH, &[], &[(2, 2)], &[]);
    assert_eq!(checks(&f).len(), 1);
    let back = |f: &mut Fixture, second: i64| {
        let events = TRACKS
            .iter()
            .map(|k| {
                let sequence = 20_000 + u64::try_from(second).unwrap() * 100 + u64::from(*k);
                let mut event = report(&f.runtime, second * S, *k, sequence);
                event.source_ns = (second - 40) * S;
                event
            })
            .collect();
        regional_step(
            &mut f.runtime,
            &ReceiptBatch {
                route_text: oa_regional_input::test_texts::all(),
                receipt_ns: second * S,
                source_clock_regressions: 0,
                events,
            },
        )
        .map(|_| ())
    };
    assert!(back(&mut f, 55).is_err(), "a frame does not go back");
    for second in 63..=65 {
        back(&mut f, second).expect("frame");
    }
    let read = AlertControlRequest::EmergencyChecked { ids: vec![1] };
    enter(&mut f, 51, 65, read);
    back(&mut f, 66).expect("frame");
    assert!(checks(&f).is_empty(), "{:?}", checks(&f));
    assert_eq!(marks_of_runtime(&f.runtime), 1);
}

#[path = "emergency_adversary_tests.rs"]
mod adversary;

#[path = "emergency_deferred_tests.rs"]
mod deferred_entries;

/// A new session that has read the state of `f`.
fn read_from_a_state(f: &Fixture) -> Fixture {
    use crate::runtime::state::session::{decode, encode, Beside, Position};
    let bytes = encode(&f.runtime, &Beside::default(), Position::default()).expect("a state");
    let mut new = session();
    let mut side = crate::input_log::InputSide::none();
    decode(&bytes, &mut new.runtime, &mut side, &|_| true).expect("read");
    new
}

// Derivation: a mark of an aircraft with a flight and one by a flight's name, entered in a session
// that has read a state and made no frame. The record of the entry names the flight as in the session
// that went on, so the two chains are the same, and after the next frame so are the marks.
// REQ: OA-REG-156, OA-CA-097
#[test]
fn an_emergency_mark_before_the_first_cutoff_after_a_state_is_as_any_other() {
    let flight = AlertControlRequest::EmergencyFlight {
        callsign: named(DAL.1),
        plan: [0; 12],
    };
    let entered = |f: &mut Fixture, request: &AlertControlRequest, name: &str| {
        let mut audit = AlertControlAudit {
            audit_log: f.audit.audit_log.with_extension(name),
            checkpoint: oa_audit_core::genesis(),
            registry: oa_audit_core::parse_principal_registry(UNITS_REGISTRY).unwrap(),
        };
        let entry = command(51, 6, request.clone());
        regional_alert_control(&mut f.runtime, &mut audit, &entry).expect("accepted");
        sky(f, 7, &BOTH, &[], &BOTH_LIVE, &[]);
        let marks = surveillance::surveillance_emergency_marks(&f.runtime.surveillance);
        let rows = marks.rows().iter().map(|row| format!("{row:?}"));
        (audit.checkpoint, rows.collect::<Vec<_>>())
    };
    for (at, request) in [mark_track(0x00ac_0002), flight].iter().enumerate() {
        let mut went_on = marked_flight();
        let mut read = read_from_a_state(&went_on);
        let expected = entered(&mut went_on, request, &format!("a{at}"));
        let found = entered(&mut read, request, &format!("b{at}"));
        assert_eq!(found, expected, "{request:?}");
    }
}

// Derivation: the flight of the aircraft 2 is tagged onto the aircraft 0 before the first cutoff of a
// session that has read a state. The session that went on refuses it, the flight being tracked
// elsewhere, and so does this one, by the joins the state holds.
// REQ: OA-REG-156, OA-REG-154
#[test]
fn a_tag_entry_before_the_first_cutoff_after_a_state_is_as_any_other() {
    let entered = |f: &mut Fixture| {
        let command = crate::track_control::TrackCommand {
            principal: 1,
            time_ns: 6 * S,
            op: crate::track_control::TrackOp::Tag {
                callsign: named(DAL.1),
                key: 0x00ac_0000,
            },
            address: 0x00ac_0000,
            gufi: DAL.0,
        };
        crate::runtime::regional_track_entry(&mut f.runtime, &command)
            .map(drop)
            .map_err(|refusal| refusal.reason)
    };
    let mut went_on = marked_flight();
    let mut read = read_from_a_state(&went_on);
    // The chain as far as the state, as a standby has it.
    // seal-allow: the test copies its own temp chain
    std::fs::copy(&went_on.audit.audit_log, &read.audit.audit_log).expect("the chain");
    let expected = entered(&mut went_on);
    let elsewhere = |reason: &String| reason.starts_with(crate::track_control::TAG_ELSEWHERE);
    assert!(expected.as_ref().is_err_and(elsewhere), "{expected:?}");
    assert_eq!(entered(&mut read), expected);
}
