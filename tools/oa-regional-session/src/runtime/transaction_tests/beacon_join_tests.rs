//! The join of plans to tracks by assigned beacon code, through a whole cutoff: the plan's code
//! comes in as a flight event, the track's code as the squawk of its reports, the join is the
//! one the runtime reads at the cutoff and the same events give it again on a second runtime
//! (OA-FLT-083).
use super::*;

const BASE: i64 = 1_800_000_000_000_000_000;
const SEC: i64 = surveillance::SECOND_NS;
const GUFI: u128 = 0x1000_0000_0000_0000_0000_0000_0000_0007;
const AIRCRAFT: u32 = 0x00ab_0001;

/// The flight events of the plan: active, with no address and the code 4123.
fn plan_batch() -> ReceiptBatch {
    let events = [
        format!("v1\t{BASE}\t{BASE}\t1\tFLIGHT\t{GUFI:032x}\t000000\tZAU\tFLIGHT\tPLAN\tPLAN00000007\t2"),
        format!("v1\t{BASE}\t{BASE}\t2\tFLIGHT\t{GUFI:032x}\t000000\tZAU\tFLIGHT\tBEACON\t4123"),
    ]
    .iter()
    .map(|line| parse_event_line(line).expect("plan line"))
    .collect();
    ReceiptBatch {
        route_text: Default::default(),
        receipt_ns: BASE,
        source_clock_regressions: 0,
        events,
    }
}

/// A cutoff `at_s` seconds on: two reports of the aircraft, carrying `squawk` when given.
fn batch(at_s: i64, squawk: Option<&str>, callsign: Option<&str>) -> ReceiptBatch {
    let receipt_ns = BASE + at_s * SEC;
    let squawk = squawk
        .map(|code| format!("\tSQUAWK\t{code}"))
        .unwrap_or_default();
    let callsign = callsign
        .map(|name| format!("\tCALLSIGN\t{name}"))
        .unwrap_or_default();
    let events = [receipt_ns - SEC, receipt_ns]
        .into_iter()
        .enumerate()
        .map(|(n, source_ns)| {
            let line = format!(
                "v1\t{receipt_ns}\t{source_ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\t{AIRCRAFT:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0{callsign}\tACCURACY\t10000\t2000\t0\tOK{squawk}",
                100 + at_s * 2 + i64::try_from(n).unwrap()
            );
            parse_event_line(&line).expect("position line")
        })
        .collect();
    ReceiptBatch {
        route_text: Default::default(),
        receipt_ns,
        source_clock_regressions: 0,
        events,
    }
}

/// The cutoffs of the scenario: the code appears, changes, returns, and goes stale (the aircraft
/// keeps reporting its position and no code).
fn scenario() -> Vec<ReceiptBatch> {
    vec![
        plan_batch(),
        batch(2, Some("4123"), None),
        batch(4, Some("5555"), None),
        batch(6, Some("4123"), None),
        batch(8, Some("4123"), None),
        batch(30, None, None),
        batch(50, None, None),
    ]
}

// Derivation: the plan states code 4123 and no address; the track at 0xAB0001 reports 4123 from the
// second cutoff. It is joined by code then (and the tally counts it); at the third cutoff the
// aircraft squawks 5555 and the join is gone and counted as the code changed; at the fourth it is
// back; at the sixth the code was last given 24 s before and is still current, at the seventh 44 s
// before, which is over the 36 s bound: the join ends as stale.
// REQ: OA-FLT-083
#[test]
fn a_plan_joins_the_track_that_reports_its_code_and_the_join_follows_the_code() {
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    regional_enable_association_tally(&mut runtime).unwrap();
    let mut joined = Vec::new();
    for cutoff in scenario() {
        let frame = regional_step(&mut runtime, &cutoff).expect("cutoff");
        let last = regional_join_last(&runtime).expect("a frame was made");
        joined.push((
            regional_plan_joined(&runtime, AIRCRAFT),
            last.by_code,
            last.ended_code_changed,
            last.ended_stale,
            frame.surveillance.tracks.len(),
        ));
    }
    assert_eq!(
        joined,
        vec![
            (false, 0, 0, 0, 0),
            (true, 1, 0, 0, 1),
            (false, 0, 1, 0, 1),
            (true, 1, 0, 0, 1),
            (true, 1, 0, 0, 1),
            (true, 1, 0, 0, 1),
            (false, 0, 0, 1, 1),
        ]
    );
    let tally = regional_association_tally(&runtime).unwrap().unwrap().join;
    assert_eq!(
        (
            tally.plans.len(),
            tally.by_code.len(),
            tally.by_address.len(),
            tally.code_joins_made,
            tally.ended_code_changed,
            tally.ended_stale
        ),
        (1, 1, 0, 2, 1, 1)
    );
}

// Derivation: the same cutoffs on a second runtime, and on a runtime restored from a checkpoint
// part way, give the same frames and the same joins at every cutoff.
// REQ: OA-FLT-083
#[test]
fn the_same_events_give_the_same_joins_and_frames_on_a_second_runtime() {
    let run = |checkpoint_at: Option<usize>| {
        let mut runtime = runtime_with_centre(*b"ZAU\0");
        let mut seen = Vec::new();
        for (n, cutoff) in scenario().iter().enumerate() {
            if checkpoint_at == Some(n) {
                runtime = runtime.checkpoint_clone().expect("checkpoint");
            }
            let frame = regional_step(&mut runtime, cutoff).expect("cutoff");
            seen.push((
                frame.surveillance.frame_sha256,
                regional_plan_joined(&runtime, AIRCRAFT),
            ));
        }
        seen
    };
    let first = run(None);
    assert_eq!(first, run(None));
    assert_eq!(first, run(Some(3)));
    assert!(first.iter().any(|(_, joined)| *joined));
}

const OTHER: u32 = 0x00ab_0002;

/// A cutoff `at_s` seconds on with the aircraft at `AIRCRAFT` and a second one, with no plan, at
/// the same place and level and squawking 1200: they are in conflict, so a pair of two aircraft
/// held untracked is counted. `squawk` is the code the first reports.
fn pair_batch(at_s: i64, squawk: &str) -> ReceiptBatch {
    let receipt_ns = BASE + at_s * SEC;
    let events = [AIRCRAFT, OTHER]
        .into_iter()
        .flat_map(|address| {
            let squawk = if address == AIRCRAFT { squawk } else { "1200" };
            [receipt_ns - SEC, receipt_ns].into_iter().map(move |source_ns| (address, squawk, source_ns))
        })
        .enumerate()
        .map(|(n, (address, squawk, source_ns))| {
            let line = format!(
                "v1\t{receipt_ns}\t{source_ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\t{address:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tACCURACY\t10000\t2000\t0\tOK\tSQUAWK\t{squawk}",
                100 + at_s * 4 + i64::try_from(n).unwrap()
            );
            parse_event_line(&line).expect("position line")
        })
        .collect();
    ReceiptBatch {
        route_text: Default::default(),
        receipt_ns,
        source_clock_regressions: 0,
        events,
    }
}

// Derivation: the plan holds 4123 and no address; the aircraft at `AIRCRAFT` squawks 4123 and a
// second, with no plan, 1200 at the same place. While the first is joined by code `track_has_plan`
// is true for it, though the flight table claims no address, and false for the second. When the
// first turns to 1200 at the fourth cutoff its join ends at that frame and the pair of two
// aircraft held untracked is counted at it, not before. The counts are of the cutoffs in conflict.
// REQ: OA-FLT-083
#[test]
fn a_code_joined_track_has_a_plan_and_is_untracked_again_when_its_code_becomes_1200() {
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    regional_step(&mut runtime, &plan_batch()).expect("plan");
    let mut seen = Vec::new();
    for (at, squawk) in [(2, "4123"), (4, "4123"), (6, "1200"), (8, "1200")] {
        let frame = regional_step(&mut runtime, &pair_batch(at, squawk)).expect("cutoff");
        let buffers = runtime.frame_buffers.as_ref().expect("buffers");
        seen.push((
            track_has_plan(
                &buffers.claimed,
                &buffers.join,
                &Default::default(),
                AIRCRAFT,
            ),
            track_has_plan(&buffers.claimed, &buffers.join, &Default::default(), OTHER),
            regional_join_last(&runtime)
                .expect("join")
                .ended_code_changed,
            frame.surveillance.ca_stats.untracked_pairs,
        ));
    }
    assert!(runtime
        .frame_buffers
        .as_ref()
        .expect("buffers")
        .claimed
        .is_empty());
    assert_eq!(
        seen,
        vec![
            (true, false, 0, 0),
            (true, false, 0, 0),
            (false, false, 1, 1),
            (false, false, 0, 1),
        ]
    );
}

// Derivation: the join and the claimed addresses are two answers to one question; a track has a
// plan when either says so, and the buffer of the join keeps its reserved capacity.
// REQ: OA-FLT-083, OA-REG-081
#[test]
fn a_track_has_a_plan_when_the_table_claims_its_address_or_a_code_joins_it() {
    let join = crate::plan_join::PlanJoin::new(4, 4);
    assert!(track_has_plan(&[3, 7], &join, &Default::default(), 7));
    assert!(!track_has_plan(&[3, 7], &join, &Default::default(), 5));
    assert!(!track_has_plan(&[], &join, &Default::default(), 7));
}

// The frame says how the plan is joined, and the code the track holds; both follow the cutoffs.
// REQ: OA-DIF-005
#[test]
fn the_presentation_frame_carries_the_join_kind_and_the_held_code() {
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    let mut seen = Vec::new();
    for cutoff in scenario() {
        regional_step(&mut runtime, &cutoff).expect("cutoff");
        let frame = runtime.presentation_frame().expect("a frame");
        let track = frame.tracks.iter().find(|t| t.key == AIRCRAFT);
        let flight = frame.flights.first();
        seen.push((
            track.map(|t| (t.beacon_code, t.beacon_state)),
            flight.map(|f| (f.join, f.key)),
        ));
    }
    let current = oa_display_interface::BEACON_CURRENT;
    // The plan joins by code from the second cutoff; whether the position check confirms it, the
    // join is a code join and is never stated as an address join.
    let (_, join) = seen.get(1).copied().unwrap();
    let (kind, key) = join.expect("the plan is in the frame");
    assert!(
        kind == oa_display_interface::JOIN_CODE_CONFIRMED
            || kind == oa_display_interface::JOIN_CODE_UNCONFIRMED,
        "{kind}"
    );
    assert_eq!(key, AIRCRAFT);
    assert_eq!(seen.get(1).unwrap().0, Some((0o4123, current)));
    // The aircraft squawks another code at the third cutoff: the join and the key are gone.
    let (_, join) = seen.get(2).copied().unwrap();
    assert_eq!(join.map(|j| j.0), Some(oa_display_interface::JOIN_NONE));
    assert_eq!(seen.get(2).unwrap().0, Some((0o5555, current)));
    // Over the stale bound the code is held but says it is old.
    let stale = seen.last().unwrap().0.unwrap();
    assert_eq!(stale.0, 0o4123);
    assert_eq!(stale.1, oa_display_interface::BEACON_STALE);
}

/// The flight events of a plan at the aircraft's address: its status (1 proposed, 2 active), and
/// its callsign when one is given.
fn addressed(gufi: u128, status: u8, callsign: Option<&str>) -> Vec<String> {
    let line = |n: u128, operation: String| {
        format!(
            "v1\t{BASE}\t{BASE}\t{}\tFLIGHT\t{gufi:032x}\t{AIRCRAFT:06x}\tZAU\tFLIGHT\t{operation}",
            gufi * 10 + n
        )
    };
    let mut lines = vec![
        line(0, format!("PLAN\tPLAN{gufi:08}\t{status}")),
        line(1, "ADDRESS".to_string()),
    ];
    lines.extend(callsign.map(|name| line(2, format!("IDENTITY\t{name}\tKORD\tKLGA"))));
    lines
}

/// The runtime after the flight lines and two cutoffs of the aircraft, which broadcasts
/// `callsign` and squawks 4123, with its tally on.
fn flown(lines: &[String], callsign: &str) -> RegionalRuntime {
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    let plans = ReceiptBatch {
        events: lines
            .iter()
            .map(|line| parse_event_line(line).expect("plan line"))
            .collect(),
        ..plan_batch()
    };
    regional_enable_association_tally(&mut runtime).unwrap();
    regional_step(&mut runtime, &plans).expect("plans");
    for at in [2, 4] {
        regional_step(&mut runtime, &batch(at, Some("4123"), Some(callsign))).expect("cutoff");
    }
    runtime
}

/// The join the frame of [`flown`] gives for the flight of `gufi`.
fn join_given(lines: &[String], callsign: &str, gufi: u128) -> (u8, u32) {
    let runtime = flown(lines, callsign);
    let frame = runtime.presentation_frame().expect("a frame");
    let flight = frame
        .flights
        .iter()
        .find(|f| f.gufi == gufi.to_be_bytes())
        .expect("the flight is in the frame");
    (flight.join, flight.key)
}

// Derivation: an active plan states the aircraft's address. Under the plan's callsign it is the
// aircraft's; under another one the block does not draw it, and the frame says unconfirmed.
// REQ: OA-FLT-090, OA-DIF-005
#[test]
fn a_plan_whose_aircraft_broadcasts_another_name_is_not_given_as_joined() {
    let lines = addressed(1, 2, Some("AAL1"));
    let joined = (oa_display_interface::JOIN_ADDRESS, AIRCRAFT);
    let unconfirmed = (oa_display_interface::JOIN_ADDRESS_UNCONFIRMED, AIRCRAFT);
    assert_eq!(join_given(&lines, "AAL1", 1), joined);
    assert_eq!(join_given(&lines, "UAL2", 1), unconfirmed);
}

// Derivation: the aircraft broadcasts its callsign at 2 s and reports without one at 4 and 6 s.
// The track holds the name, so the block still has the flight of the plan at its address. A log
// of rules 9 is told that the rule has changed; one of the present rules, or a session with no
// name and no flight, is told nothing. A measuring run's record has the plan drawn, and once the
// aircraft says another callsign twice, not drawn for the other name.
// REQ: OA-REG-085, OA-REG-136, OA-MEAS-007
#[test]
fn a_report_without_a_callsign_leaves_the_flight_on_its_block() {
    use crate::session_rules::{apply, changes_since, NAMES_HELD_CHANGED, PRESENT};
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    let plans = ReceiptBatch {
        events: addressed(1, 2, Some("AAL1"))
            .iter()
            .map(|line| parse_event_line(line).expect("plan line"))
            .collect(),
        ..plan_batch()
    };
    let told = |runtime: &mut RegionalRuntime, rules| {
        apply(runtime, rules);
        changes_since(runtime).contains(&Some(NAMES_HELD_CHANGED))
    };
    assert!(!told(&mut runtime, 9), "nothing held yet");
    regional_enable_association_tally(&mut runtime).unwrap();
    regional_step(&mut runtime, &plans).expect("plans");
    for (at, name) in [(2, Some("AAL1")), (4, None), (6, None)] {
        regional_step(&mut runtime, &batch(at, None, name)).expect("cutoff");
        let frame = runtime.presentation_frame().expect("a frame");
        let flight = frame.flights.iter().find(|f| f.gufi == 1u128.to_be_bytes());
        assert_eq!(
            flight.map(|f| f.join),
            Some(oa_display_interface::JOIN_ADDRESS),
            "at {at} s"
        );
    }
    assert!(told(&mut runtime, 9));
    assert!(!told(&mut runtime, PRESENT));
    regional_step(&mut runtime, &batch(8, None, Some("UAL2"))).expect("cutoff");
    let tally = regional_association_tally(&runtime).unwrap().unwrap().join;
    let seen = tally.stated_spans.map(|spans| !spans.0.is_empty());
    assert_eq!(seen, [true, false, true, false, false, false, false]);
}

// Derivation: the active plan holds 4123 and states no address; its next leg is proposed at the
// aircraft's address. The frame gives the active one by its code and the next leg as unconfirmed.
// REQ: OA-FLT-090, OA-DIF-005
#[test]
fn a_next_leg_is_not_given_as_the_aircraft_that_flies_the_leg_before_it() {
    let gufi = 2;
    let mut lines = vec![
        format!("v1\t{BASE}\t{BASE}\t1\tFLIGHT\t{GUFI:032x}\t000000\tZAU\tFLIGHT\tPLAN\tPLAN00000007\t2"),
        format!("v1\t{BASE}\t{BASE}\t2\tFLIGHT\t{GUFI:032x}\t000000\tZAU\tFLIGHT\tBEACON\t4123"),
    ];
    lines.extend(addressed(gufi, 1, None));
    let (join, key) = join_given(&lines, "AAL1", GUFI);
    assert!(
        join == oa_display_interface::JOIN_CODE_CONFIRMED
            || join == oa_display_interface::JOIN_CODE_UNCONFIRMED,
        "{join}"
    );
    assert_eq!(key, AIRCRAFT);
    assert_eq!(
        join_given(&lines, "AAL1", gufi),
        (oa_display_interface::JOIN_ADDRESS_UNCONFIRMED, AIRCRAFT)
    );
}

/// The lines of the plan of [`plan_batch`]: active, holding 4123, with no address.
fn coded() -> Vec<String> {
    vec![
        format!("v1\t{BASE}\t{BASE}\t1\tFLIGHT\t{GUFI:032x}\t000000\tZAU\tFLIGHT\tPLAN\tPLAN00000007\t2"),
        format!("v1\t{BASE}\t{BASE}\t2\tFLIGHT\t{GUFI:032x}\t000000\tZAU\tFLIGHT\tBEACON\t4123"),
    ]
}

// Derivation: a log of rules 9 is told the rules changed when a plan under way was drawn beside a
// proposed one at its address, not for a plan alone. Beside the plan under way the proposed one is
// no other flight for a tag.
// REQ: OA-REG-136, OA-FLT-090
#[test]
fn a_proposed_plan_beside_one_drawn_is_told_of_and_is_no_other_flight_for_a_tag() {
    use crate::session_rules::{apply, changes_since, NAMES_HELD_CHANGED};
    let told = |lines: &[String]| {
        let mut runtime = flown(lines, "AAL1");
        apply(&mut runtime, 9);
        changes_since(&runtime).contains(&Some(NAMES_HELD_CHANGED))
    };
    let flying = addressed(1, 2, Some("AAL1"));
    let beside: Vec<String> = flying
        .iter()
        .cloned()
        .chain(addressed(2, 1, None))
        .collect();
    assert!(!told(&flying));
    assert!(told(&beside));
    let runtime = flown(&beside, "AAL1");
    assert!(!tag_facts(&runtime, AIRCRAFT, 1).target_other);
}

// Derivation: the plan under way has its full block at its center. A log of rules 9 is told that
// the rules have changed at any center but ZAU, which alone gave one then.
// REQ: OA-REG-136, OA-DSP-116
#[test]
fn a_full_block_at_a_centre_other_than_zau_is_told_of() {
    use crate::session_rules::{apply, changes_since, NAMES_HELD_CHANGED};
    for (centre, bytes, told) in [("ZME", *b"ZME\0", true), ("ZAU", *b"ZAU\0", false)] {
        let mut runtime = runtime_with_centre(bytes);
        let at_centre = |line: &str| line.replace("\tZAU\t", &format!("\t{centre}\t"));
        let plans = ReceiptBatch {
            events: addressed(1, 2, Some("AAL1"))
                .iter()
                .map(|line| parse_event_line(&at_centre(line)).expect("plan line"))
                .collect(),
            ..plan_batch()
        };
        regional_step(&mut runtime, &plans).expect("plans");
        for at in [2, 4] {
            regional_step(&mut runtime, &batch(at, None, Some("AAL1"))).expect("cutoff");
        }
        apply(&mut runtime, 9);
        assert_eq!(
            changes_since(&runtime).contains(&Some(NAMES_HELD_CHANGED)),
            told,
            "{centre}"
        );
    }
}

// Derivation: a completed or cancelled plan at the address is not one the frame holds unconfirmed.
// REQ: OA-DIF-005, OA-FLT-090
#[test]
fn a_plan_that_has_ended_is_not_given_as_an_unconfirmed_address_join() {
    for ended in ["COMPLETE", "CANCEL"] {
        let mut runtime = flown(&addressed(1, 2, Some("AAL1")), "AAL1");
        let at = BASE + 6 * SEC;
        let line = format!(
            "v1\t{at}\t{at}\t19\tFLIGHT\t{:032x}\t{AIRCRAFT:06x}\tZAU\tFLIGHT\t{ended}",
            1
        );
        let mut cutoff = batch(6, Some("4123"), Some("AAL1"));
        cutoff
            .events
            .push(parse_event_line(&line).expect("status line"));
        regional_step(&mut runtime, &cutoff).expect("cutoff");
        let frame = runtime.presentation_frame().expect("a frame");
        let flight = frame.flights.iter().find(|f| f.gufi == 1u128.to_be_bytes());
        assert_eq!(
            flight.map(|f| (f.join, f.key)),
            Some((oa_display_interface::JOIN_NONE, 0)),
            "{ended}"
        );
    }
}

// Derivation: flight 1, of sector 12 of the session's center, is at the aircraft's address: it has
// no block before there is a track, then its full block, tallied among the center's own, and once
// the aircraft says another name twice a limited one. Flight 3, of the same sector, states an
// address no track has. A code join
// the position check has not confirmed is tallied apart from what is given as joined.
// REQ: OA-MEAS-007
#[test]
fn a_tally_says_what_block_each_flight_had_and_which_code_joins_are_unconfirmed() {
    let owner = |gufi: u128| {
        format!(
            "v1\t{BASE}\t{BASE}\t{}\tFLIGHT\t{gufi:032x}\t000000\tZAU\tFLIGHT\tOWNER\tZAU12",
            gufi * 10 + 5
        )
    };
    let mut lines = addressed(1, 2, Some("AAL1"));
    lines.push(owner(1));
    for line in addressed(3, 2, Some("AAL3")) {
        lines.push(line.replace(&format!("\t{AIRCRAFT:06x}\t"), "\tab0009\t"));
    }
    lines.push(owner(3));
    let mut runtime = flown(&lines, "AAL1");
    for at in [6, 8] {
        regional_step(&mut runtime, &batch(at, None, Some("UAL2"))).expect("cutoff");
    }
    let tally = regional_association_tally(&runtime).unwrap().unwrap().join;
    let had = tally
        .block_spans
        .map(|spans| spans.0.keys().map(|&(gufi, _)| gufi).collect::<Vec<_>>());
    assert_eq!(had, [vec![1], vec![1], vec![1, 3], vec![], vec![], vec![]]);

    let tally = regional_association_tally(&flown(&coded(), "AAL1"))
        .unwrap()
        .unwrap()
        .join;
    assert!(tally.unconfirmed_spans.0.contains_key(&(GUFI, AIRCRAFT)));
    assert!(tally.published_spans.0.is_empty());
}
