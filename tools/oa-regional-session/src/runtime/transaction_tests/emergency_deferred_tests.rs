//! The entries on the marked emergencies in a session that defers its entry records, as a console
//! does (OA-REG-116): what adds to a mark or keeps it takes effect at once, what takes something
//! away waits for its record, and no other control's entry touches either.

use super::*;
use crate::emergency_marks::{Detail, DetailField, DetailText};

const UAL_KEY: u32 = 0x00ac_0000;
const FREE_KEY: u32 = 0x00ac_0001;
const LATER_FIRST: &str = "REFUSED: A LATER ENTRY TOOK EFFECT FIRST; ENTER IT AGAIN";
const LATER_CANCELLED: &str = "REFUSED: A LATER ENTRY CANCELLED IT; ENTER IT AGAIN IF STILL WANTED";

/// [`marked_flight`], its entries deferred from here on.
fn marked_deferred() -> Fixture {
    let mut f = marked_flight();
    crate::runtime::regional_defer_entries(&mut f.runtime).expect("defer");
    f
}

fn give(
    f: &mut Fixture,
    principal: u64,
    second: i64,
    request: AlertControlRequest,
) -> crate::runtime::CaTaken {
    crate::runtime::regional_ca_control_deferred(
        &mut f.runtime,
        &command(principal, second, request),
    )
}

/// An entry refused at its own input: why.
fn refused(taken: crate::runtime::CaTaken) -> String {
    match taken {
        crate::runtime::CaTaken::Done(Err(refusal)) => refusal.reason,
        crate::runtime::CaTaken::Done(Ok(receipt)) => panic!("accepted: {receipt:?}"),
        crate::runtime::CaTaken::Waiting(ticket) => panic!("waiting under ticket {ticket}"),
    }
}

fn mark_of(f: &Fixture, id: u32) -> Option<crate::emergency_marks::MarkedEmergency> {
    surveillance::surveillance_emergency_marks(&f.runtime.surveillance)
        .get(id)
        .copied()
}

fn told_later(f: &mut Fixture) -> Vec<(u64, String)> {
    crate::runtime::regional_take_display(&mut f.runtime)
}

/// Every row queued is on the chain, and the entry of `ticket` takes effect.
fn recorded(f: &mut Fixture, ticket: u64) -> String {
    let rows = queued(f).1;
    flush(f, rows, 0);
    crate::runtime::regional_apply_entry_result(&mut f.runtime, ticket).expect("apply")
}

fn fuel(minutes: u32) -> AlertControlRequest {
    AlertControlRequest::EmergencyDetail {
        id: 1,
        detail: Detail::FuelMinutes(minutes),
    }
}

fn clear(field: DetailField) -> AlertControlRequest {
    AlertControlRequest::EmergencyClear { id: 1, field }
}

fn by_name(callsign: &str, plan: &str) -> AlertControlRequest {
    let mut number = [0; 12];
    number[..plan.len()].copy_from_slice(plan.as_bytes());
    AlertControlRequest::EmergencyFlight {
        callsign: named(callsign),
        plan: number,
    }
}

const CHECK_E1: fn() -> AlertControlRequest =
    || AlertControlRequest::EmergencyChecked { ids: vec![1] };

// Derivation: the disk never answers. A mark of an aircraft, one of a pilot by his name, a detail
// and an acknowledgment of what was read each take effect at their own input all the same; the end
// of the mark, a detail set back, a move off the aircraft it is on and a pass said to be made
// change nothing. The record of each waiting one is then written and it takes effect.
// REQ: OA-REG-116, OA-CA-095
#[test]
fn what_adds_to_a_mark_takes_effect_at_once_and_what_takes_away_waits() {
    let mut f = marked_deferred();
    assert_eq!(took(give(&mut f, 51, 6, by_name("XYZ9", ""))).id, 2);
    assert_eq!(took(give(&mut f, 1, 6, mark_track(FREE_KEY))).id, 3);
    took(give(&mut f, 1, 6, fuel(30)));
    assert_eq!(marks_of_runtime(&f.runtime), 3);
    assert_eq!(mark_of(&f, 1).unwrap().fuel.unwrap().value, 30);
    // Its flight goes to another aircraft: the change is told, read and acknowledged.
    let gone = [(1, 0, "FLIGHT\tCANCEL".to_owned())];
    sky(&mut f, 7, &BOTH, &[], &[(2, 2)], &gone);
    for second in 8..=11 {
        sky(&mut f, second, &BOTH, &[], &[(2, 2)], &[]);
    }
    assert_eq!(checks(&f).len(), 1, "{:?}", checks(&f));
    took(give(&mut f, 1, 11, CHECK_E1()));
    sky(&mut f, 12, &BOTH, &[], &[(2, 2)], &[]);
    assert!(checks(&f).is_empty());

    for (request, done) in [
        (clear(DetailField::FuelMinutes), "FUEL"),
        (
            AlertControlRequest::EmergencyMove {
                id: 1,
                key: 0x00ac_0003,
            },
            "MOVE",
        ),
        (end_mark(1, None, Some("UAL101")), "END"),
    ] {
        let before = mark_of(&f, 1).unwrap();
        let ticket = waits(give(&mut f, 51, 12, request));
        assert_eq!(mark_of(&f, 1), Some(before), "{done} waits");
        let text = recorded(&mut f, ticket);
        let name = if done == "FUEL" { "UAL101" } else { "" };
        assert!(
            text.starts_with(format!("ACCEPTED EMERGENCY E1 {name}").trim_end()),
            "{done}: {text}"
        );
        assert_ne!(mark_of(&f, 1), Some(before), "{done} took effect");
        if done == "MOVE" {
            // The aircraft it is on now has no name: it is given back for the end by name.
            let back = AlertControlRequest::EmergencyMove {
                id: 1,
                key: UAL_KEY,
            };
            let ticket = waits(give(&mut f, 51, 12, back));
            recorded(&mut f, ticket);
        }
    }
    assert!(mark_of(&f, 1).is_none());
}

// Derivation: every command of the family, with the side it is on. A move's side is where the mark
// is: off its aircraft waits; on no track, or on the one named already, is at once.
// REQ: OA-REG-116
#[test]
fn every_alert_control_is_at_once_or_waits_as_the_rule_says() {
    use AlertControlRequest as Request;
    let moved = Request::EmergencyMove { id: 1, key: 7 };
    for (request, on, at_once) in [
        (pair_request(0, 60), None, false),
        (group_request(60), None, false),
        (area_request(60), None, false),
        (Request::TerrainVolume { volume: 1 }, None, false),
        (
            Request::TerrainAircraft {
                addr: 7,
                case: oa_safety::inhibit::TrackCase::Vfr,
            },
            None,
            false,
        ),
        (Request::TerrainAll, None, false),
        (
            Request::EmergencyAcknowledge {
                addr: 7,
                code: 0o7700,
            },
            None,
            false,
        ),
        (mark_track(7), None, true),
        (by_name("ABC1", ""), None, true),
        (fuel(1), Some(7), true),
        (CHECK_E1(), Some(7), true),
        (moved.clone(), None, true),
        (moved.clone(), Some(7), true),
        (moved, Some(8), false),
        (clear(DetailField::Nature), Some(7), false),
        (end_mark(1, None, None), Some(7), false),
        (
            Request::EmergencyPassed {
                id: 1,
                callsign: [0; 8],
            },
            Some(7),
            false,
        ),
        (
            Request::Remove {
                kind: AlertControlKind::Pair,
                id: 1,
            },
            None,
            true,
        ),
    ] {
        assert_eq!(request.at_once(on), at_once, "{request:?} on {on:?}");
    }
}

// Derivation: SECTOR1's end of a mark waits for its record. Another position removes a pair
// suppression, which takes effect at once and refuses the suppressions held before it, and marks
// another aircraft. Neither touches the end, which takes effect; nor does the mark touch a
// suppression that waits.
// REQ: OA-REG-116, OA-CA-095
#[test]
fn no_other_control_throws_out_an_entry_on_a_mark_that_waits() {
    let mut f = marked_deferred();
    let suppress = waits(give(&mut f, 51, 6, pair_request(0, 60)));
    recorded(&mut f, suppress);
    let end = waits(give(&mut f, 1, 6, end_mark(1, Some(UAL_KEY), None)));
    let area = waits(give(&mut f, 51, 6, area_request(60)));
    took(give(&mut f, 51, 6, mark_track(FREE_KEY)));
    assert!(told_later(&mut f).is_empty(), "nothing was refused");
    assert_eq!(queued(&f).0, 2);
    took(give(
        &mut f,
        51,
        6,
        AlertControlRequest::Remove {
            kind: AlertControlKind::Pair,
            id: 1,
        },
    ));
    assert_eq!(told_later(&mut f), [(area, LATER_FIRST.to_owned())]);
    let text = recorded(&mut f, end);
    assert!(
        text.starts_with("ACCEPTED EMERGENCY E1 UAL101 AUDIT "),
        "{text}"
    );
    assert!(mark_of(&f, 1).is_none() && mark_of(&f, 2).is_some());
}

// Derivation: an acknowledgment of one aircraft's emergency code waits. The removal of a pair
// suppression, of a terrain inhibit there is none of, and of another aircraft's acknowledgment
// each leave it; the removal of its own, by the position that entered it, does not.
// REQ: OA-REG-116
#[test]
fn an_acknowledgment_that_waits_is_refused_only_by_a_removal_that_is_about_it() {
    let mut f = deferred();
    let both = [(0, 0o7700), (1, 0o7700)];
    for second in 6..=8 {
        step_emergency(&mut f.runtime, second, &both, &[]);
    }
    let ack = |addr| AlertControlRequest::EmergencyAcknowledge { addr, code: 0o7700 };
    let remove = |kind, id| AlertControlRequest::Remove { kind, id };
    let first = waits(give(&mut f, 51, 8, ack(UAL_KEY)));
    recorded(&mut f, first);
    let suppress = waits(give(&mut f, 51, 8, pair_request(0, 60)));
    recorded(&mut f, suppress);
    let second = waits(give(&mut f, 51, 8, ack(FREE_KEY)));
    took(give(&mut f, 51, 8, remove(AlertControlKind::Pair, 2)));
    refused(give(
        &mut f,
        51,
        8,
        remove(AlertControlKind::TerrainAircraft, 9),
    ));
    took(give(&mut f, 51, 8, remove(AlertControlKind::Emergency, 1)));
    assert!(told_later(&mut f).is_empty(), "the acknowledgment stands");
    let text = recorded(&mut f, second);
    assert!(text.starts_with("ACCEPTED 3 AUDIT "), "{text}");
    let again = waits(give(&mut f, 51, 8, ack(UAL_KEY)));
    refused(give(&mut f, 51, 8, remove(AlertControlKind::Emergency, 9)));
    assert_eq!(told_later(&mut f), [(again, LATER_CANCELLED.to_owned())]);
}

// Derivation: the end of a mark waits, and another position marks the same aircraft again. It is
// refused, since the aircraft has a mark; had the end then taken effect, the aircraft would have
// none. The end is refused instead and the mark stays, by its track, its name and a move of
// another mark alike. An end entered after that is another matter.
// REQ: OA-REG-116, OA-CA-095
#[test]
fn a_mark_that_is_refused_since_one_is_held_keeps_that_one_from_ending() {
    let mut f = marked_deferred();
    took(give(&mut f, 1, 6, by_name("XYZ9", "")));
    let lost = AlertControlRequest::EmergencyMove {
        id: 2,
        key: UAL_KEY,
    };
    for again in [mark_track(UAL_KEY), by_name("UAL101", ""), lost] {
        let end = waits(give(&mut f, 51, 6, end_mark(1, Some(UAL_KEY), None)));
        let why = refused(give(&mut f, 1, 6, again));
        assert!(why.contains("E1"), "{why}");
        assert_eq!(told_later(&mut f), [(end, LATER_CANCELLED.to_owned())]);
        let rows = queued(&f).1;
        flush(&mut f, rows, 0);
        assert!(mark_of(&f, 1).is_some());
    }
    let end = waits(give(&mut f, 51, 6, end_mark(1, Some(UAL_KEY), None)));
    recorded(&mut f, end);
    assert!(mark_of(&f, 1).is_none());
}

// Derivation: the fuel is set back to not obtained, which waits, and stated anew before that has
// its record: the later value stands. The nature set back is not about the fuel and takes effect,
// and what has been read or passed is not undone by a detail.
// REQ: OA-REG-116, OA-CA-095
#[test]
fn a_detail_said_again_is_not_cleared_by_an_entry_made_before_it() {
    let mut f = marked_deferred();
    took(give(&mut f, 1, 6, fuel(30)));
    let smoke = Detail::Nature(DetailText::new(b"SMOKE").unwrap());
    took(give(
        &mut f,
        1,
        6,
        AlertControlRequest::EmergencyDetail {
            id: 1,
            detail: smoke,
        },
    ));
    let nature = waits(give(&mut f, 1, 6, clear(DetailField::Nature)));
    let stale = waits(give(&mut f, 1, 6, clear(DetailField::FuelMinutes)));
    took(give(&mut f, 51, 6, fuel(20)));
    assert_eq!(told_later(&mut f), [(stale, LATER_FIRST.to_owned())]);
    recorded(&mut f, nature);
    let mark = mark_of(&f, 1).unwrap();
    assert_eq!((mark.fuel.unwrap().value, mark.nature), (20, None));
}

// Derivation: a mark took effect and the disk then lost its record: the controller is told, by the
// mark's number and its aircraft. With no room in the outbox its receipt says so at once and the
// loss is counted for the gap marker of the chain. The mark stands both times.
// REQ: OA-REG-116, OA-CA-095
#[test]
fn a_mark_whose_record_is_lost_stands_and_is_told_and_counted() {
    let mut f = marked_deferred();
    let receipt = took(give(&mut f, 51, 6, by_name("XYZ9", "")));
    assert_eq!(receipt.audit_sequence, crate::alert_control::AUDIT_QUEUED);
    flush(&mut f, 1, 1);
    let texts: Vec<String> = told_later(&mut f).into_iter().map(|(_, t)| t).collect();
    assert_eq!(
        texts,
        ["EMERGENCY E2 XYZ9 ENTRY TAKEN EFFECT, NOT RECORDED; REPORT TO TECHNICIAN"]
    );
    {
        let pending = crate::runtime::regional_pending_entries_mut(&mut f.runtime).unwrap();
        let event = audit_filler();
        for _ in 0..crate::entry_pending::MAX_OUTBOX {
            let row = crate::entry_pending::Queued::from_event(&event, None, None).unwrap();
            pending.queue_engine(row);
        }
    }
    let receipt = took(give(&mut f, 51, 6, mark_track(FREE_KEY)));
    assert_eq!(
        receipt.audit_sequence,
        crate::alert_control::AUDIT_NOT_RECORDED
    );
    let pending = crate::runtime::regional_pending_entries(&f.runtime).unwrap();
    assert!(pending.tally().is_some(), "counted for the gap marker");
    assert_eq!(marks_of_runtime(&f.runtime), 3);
}

/// The details of the last record on the chain.
fn last_details(f: &Fixture) -> String {
    details(chain_records(f).last().expect("a record"))
}

// Derivation: the record of a pass says which flight was passed and to whom, that of a mark by a
// name the plan entered and the one it is tied to, and that of an end the aircraft whose mark it
// was, in a session that appends its records and in one that defers them.
// REQ: OA-CA-095, OA-CA-099, OA-REG-116
#[test]
fn the_record_says_the_flight_passed_the_plan_tied_and_the_aircraft_ended() {
    for deferral in [false, true] {
        let mut f = if deferral {
            marked_deferred()
        } else {
            marked_flight()
        };
        let enters = |f: &mut Fixture, principal, request: AlertControlRequest| {
            if !deferral {
                enter(f, principal, 7, request);
            } else {
                match give(f, principal, 7, request) {
                    crate::runtime::CaTaken::Waiting(ticket) => {
                        let text = recorded(f, ticket);
                        assert!(text.starts_with("ACCEPTED EMERGENCY E"), "{text}");
                    }
                    taken => {
                        took(taken);
                        let rows = queued(f).1;
                        flush(f, rows, 0);
                    }
                }
            }
            last_details(f)
        };
        let offer = [(1, 0, "FLIGHT\tHO_OFFER\tZKC".to_owned())];
        sky(&mut f, 7, &BOTH, &[], &BOTH_LIVE, &offer);
        let passed = AlertControlRequest::EmergencyPassed {
            id: 1,
            callsign: [0; 8],
        };
        let text = enters(&mut f, 1, passed);
        let line = format!("passed\tflight UAL101 gufi {:032x} to ZKC\n", 1);
        assert!(text.contains(&line), "{text}");
        let text = enters(&mut f, 1, by_name("DAL202", "PLAN00000002"));
        for line in [
            "plan_entered\tPLAN00000002\n".to_owned(),
            format!("plan\tPLAN00000002\ngufi\t{:032x}\n", 2),
        ] {
            assert!(text.contains(&line), "{text}");
        }
        let text = enters(&mut f, 1, end_mark(1, Some(UAL_KEY), None));
        assert!(text.contains("\nof\tUAL101\n"), "{text}");
    }
}

// Derivation: the end of the mark E2, which is on no track, waits. A move of E2 is refused since no
// track has the key: that says nothing of who holds what, so another position's end stands and takes
// effect, and only the end by the position that moved it is cancelled. Moved to the track that has
// E1, it is refused since that one is held: any position's end of E1 is cancelled, and another
// position's end of E2 stands.
// REQ: OA-REG-116, OA-CA-095
#[test]
fn a_refused_move_cancels_another_positions_end_only_of_the_mark_that_is_held() {
    let nowhere = 0x00ac_0099;
    for (ends, by, to, cancelled) in [
        (2, 51, nowhere, false),
        (2, 1, nowhere, true),
        (2, 51, UAL_KEY, false),
        (2, 1, UAL_KEY, true),
        (1, 51, UAL_KEY, true),
        (1, 51, nowhere, false),
    ] {
        let what = format!("E{ends} ended by {by}, moved to {to:08X}");
        let mut f = marked_deferred();
        took(give(&mut f, 1, 6, by_name("XYZ9", "")));
        let rows = queued(&f).1;
        flush(&mut f, rows, 0);
        let name = if ends == 1 { "UAL101" } else { "XYZ9" };
        let end = waits(give(&mut f, by, 6, end_mark(ends, None, Some(name))));
        let moved = AlertControlRequest::EmergencyMove { id: 2, key: to };
        let why = refused(give(&mut f, 1, 6, moved));
        assert_eq!(why.contains("E1"), to == UAL_KEY, "{what}: {why}");
        if cancelled {
            let told = [(end, LATER_CANCELLED.to_owned())];
            assert_eq!(told_later(&mut f), told, "{what}");
            assert!(mark_of(&f, ends).is_some(), "{what}");
        } else {
            assert!(told_later(&mut f).is_empty(), "{what}");
            recorded(&mut f, end);
            assert!(mark_of(&f, ends).is_none(), "{what}");
        }
    }
}

// Derivation: an end of the mark, by its aircraft selected or by its callsign, a detail set back and
// a pass said to be made wait for their records, and the aircraft and its flight are then called
// UAL909. Each is refused, and the words say what the callsign was and what it is, not that some
// table changed or that the name entered is wrong. The mark is as it was, and the entry made again
// is taken.
// REQ: OA-REG-116, OA-CA-095
#[test]
fn an_entry_that_waits_is_refused_with_the_callsign_its_aircraft_has_now() {
    let now = [(0, "UAL909"), (2, "DAL202")];
    let passed = AlertControlRequest::EmergencyPassed {
        id: 1,
        callsign: [0; 8],
    };
    for request in [
        end_mark(1, Some(UAL_KEY), None),
        end_mark(1, None, Some("UAL101")),
        clear(DetailField::FuelMinutes),
        passed,
    ] {
        let mut f = marked_deferred();
        took(give(&mut f, 1, 6, fuel(30)));
        let offer = [(1, 0, "FLIGHT\tHO_OFFER\tZKC".to_owned())];
        sky(&mut f, 7, &BOTH, &[], &BOTH_LIVE, &offer);
        let ticket = waits(give(&mut f, 1, 7, request.clone()));
        let named = [(1, 0, "FLIGHT\tIDENTITY_PARTIAL\tUAL909\t-\t-".to_owned())];
        sky(&mut f, 8, &now, &[], &BOTH_LIVE, &named);
        for second in 9..=10 {
            sky(&mut f, second, &now, &[], &BOTH_LIVE, &[]);
        }
        let mark = mark_of(&f, 1).unwrap();
        assert_eq!(mark.name(), "UAL909");
        assert_eq!(
            recorded(&mut f, ticket),
            "REFUSED: THE CALLSIGN OF E1 CHANGED FROM UAL101 TO UAL909 WHILE THE COMMAND WAS RECORDING; ENTER IT AGAIN",
            "{request:?}"
        );
        assert_eq!(mark_of(&f, 1), Some(mark), "{request:?}");
        let rows = queued(&f).1;
        flush(&mut f, rows, 0);
        let text = last_details(&f);
        assert!(text.contains("changed from UAL101 to UAL909"), "{text}");
        let again = match request {
            AlertControlRequest::EmergencyEnd { named: Some(_), .. } => {
                end_mark(1, None, Some("UAL909"))
            }
            other => other,
        };
        let ticket = waits(give(&mut f, 1, 10, again));
        let text = recorded(&mut f, ticket);
        assert!(text.starts_with("ACCEPTED EMERGENCY E1 UAL909"), "{text}");
    }
}

// Derivation: an end of the mark waits with its record queued and a detail set back is held behind
// it with none. A detail stated anew takes effect first and refuses both; another end is refused at
// its time limit, and one more since the disk lost its record. The refusal record of each names the
// aircraft, as the record of the entry does.
// REQ: OA-REG-116, OA-CA-095
#[test]
fn the_refusal_record_of_an_entry_that_waited_names_the_aircraft() {
    let mut f = marked_deferred();
    let end = || end_mark(1, Some(UAL_KEY), None);
    let refusals = |f: &mut Fixture| -> Vec<String> {
        let rows = queued(f).1;
        flush(f, rows, 0);
        chain_records(f)
            .iter()
            .map(details)
            .filter(|text| text.contains("result\trefused\n"))
            .collect()
    };
    waits(give(&mut f, 51, 6, end()));
    waits(give(&mut f, 51, 6, clear(DetailField::FuelMinutes)));
    took(give(&mut f, 1, 6, fuel(20)));
    assert_eq!(told_later(&mut f).len(), 2);
    assert_eq!(refusals(&mut f).len(), 2);
    let late = waits(give(&mut f, 51, 6, end()));
    crate::runtime::regional_refuse_entry_result(&mut f.runtime, late, "too late").expect("held");
    assert_eq!(refusals(&mut f).len(), 3);
    waits(give(&mut f, 51, 6, end()));
    flush(&mut f, 1, 1);
    let all = refusals(&mut f);
    assert_eq!(all.len(), 4);
    for text in all {
        assert_eq!(text.matches("\nof\tUAL101\n").count(), 1, "{text}");
    }
    assert!(mark_of(&f, 1).is_some());
}

// Derivation: a mark and a detail took effect at once and their records are still queued when the
// session's checkpoint is taken. The session restored from it holds the mark, the detail and the two
// records: when the disk loses both it tells the controller the same two lines and holds the same
// table after the next frame as the session that went on, and when the disk writes them they are on
// the chain. A record lost before the checkpoint is still counted for the gap marker after it.
// REQ: OA-REG-116, OA-CA-095
#[test]
fn a_restored_session_keeps_a_mark_whose_record_was_queued_or_lost() {
    let mut f = marked_deferred();
    took(give(&mut f, 51, 6, by_name("XYZ9", "")));
    took(give(&mut f, 1, 6, fuel(30)));
    assert_eq!(queued(&f).1, 2);
    let copy =
        |f: &Fixture| crate::runtime::regional_checkpoint_clone(&f.runtime).expect("a checkpoint");
    let (lost, written) = (copy(&f), copy(&f));
    let after = |f: &mut Fixture| {
        flush(f, 2, 0b11);
        let told = told_later(f);
        sky(f, 7, &BOTH, &[], &BOTH_LIVE, &[]);
        (told, mark_of(f, 1), mark_of(f, 2))
    };
    let went_on = after(&mut f);
    f.runtime = lost;
    let restored = after(&mut f);
    assert_eq!(restored, went_on);
    let (told, first, second) = restored;
    let told: Vec<String> = told.into_iter().map(|(_, text)| text).collect();
    let line = |who: &str| {
        format!("EMERGENCY {who} ENTRY TAKEN EFFECT, NOT RECORDED; REPORT TO TECHNICIAN")
    };
    assert_eq!(told, [line("E2 XYZ9"), line("E1 UAL101")]);
    assert_eq!(first.unwrap().fuel.unwrap().value, 30);
    assert!(second.is_some());

    f.runtime = written;
    flush(&mut f, 2, 0);
    assert!(told_later(&mut f).is_empty());
    assert_eq!(marks_of_runtime(&f.runtime), 2);
    let text = last_details(&f);
    assert!(text.contains("fuel_minutes\t30\n"), "{text}");

    let pending = crate::runtime::regional_pending_entries_mut(&mut f.runtime).unwrap();
    let event = audit_filler();
    for _ in 0..crate::entry_pending::MAX_OUTBOX {
        let row = crate::entry_pending::Queued::from_event(&event, None, None).unwrap();
        pending.queue_engine(row);
    }
    took(give(&mut f, 51, 6, mark_track(FREE_KEY)));
    f.runtime = copy(&f);
    let pending = crate::runtime::regional_pending_entries(&f.runtime).unwrap();
    assert_eq!(pending.tally().map(|t| t.lost), Some(1));
    assert_eq!(marks_of_runtime(&f.runtime), 3);
}

// Derivation: 32 marks are held, all with three digits, as after a hundred others, and one of them
// has a change to acknowledge. One entry names all 32, and the record on the chain holds every
// number with its aircraft, however many bytes that is.
// REQ: OA-CA-095, OA-CA-097
#[test]
fn thirty_two_emergencies_of_three_digits_are_checked_by_one_entry() {
    let mut f = marked_flight();
    for id in 2..=131_u32 {
        enter(&mut f, 51, 6, by_name(&format!("T{id}"), ""));
        if id <= 100 {
            enter(&mut f, 51, 6, end_mark(id, None, Some(&format!("T{id}"))));
        }
        if id == 100 {
            enter(&mut f, 51, 6, end_mark(1, Some(UAL_KEY), None));
        }
    }
    enter(&mut f, 51, 6, mark_track(UAL_KEY));
    let ids: Vec<u32> = (101..=132).collect();
    assert_eq!(marks_of_runtime(&f.runtime), ids.len());
    let gone = [(1, 0, "FLIGHT\tCANCEL".to_owned())];
    sky(&mut f, 7, &BOTH, &[], &[(2, 2)], &gone);
    for second in 8..=11 {
        sky(&mut f, second, &BOTH, &[], &[(2, 2)], &[]);
    }
    enter(
        &mut f,
        51,
        11,
        AlertControlRequest::EmergencyChecked { ids: ids.clone() },
    );
    let log = chain_records(&f);
    let record = log.last().unwrap();
    assert_eq!(target(record), "EMERGENCY-CHECKED n=32 first=101");
    let named: Vec<String> = ids
        .iter()
        .map(|id| match id {
            132 => format!("{id} UAL101"),
            _ => format!("{id} T{id}"),
        })
        .collect();
    let text = details(record);
    assert!(
        text.contains(&format!("\nemergencies\t{}\n", named.join(","))),
        "{text}"
    );
    assert!(text.contains("result\taccepted\n"), "{text}");
    sky(&mut f, 12, &BOTH, &[], &[(2, 2)], &[]);
    assert!(checks(&f).is_empty());
}
