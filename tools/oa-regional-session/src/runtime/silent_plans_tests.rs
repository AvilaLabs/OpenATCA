//! A quiet plan gives its place in a full table (OA-FLT-092), through a running session.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use super::super::key_reclaim::tests::{event, keys, plan, session, step};
use super::super::{regional_enable_holds, regional_hold, regional_set_rules, RegionalRuntime};
use super::drop_quiet_plan;
use crate::flight;
use crate::holds::{HoldCommand, HoldFields, HoldRequest};
use crate::input::{FlightOperation, NormalizedEvent};
use crate::plan_join::{TrackJoin, NO_SLOT};
use crate::session_rules::PRESENT;
use crate::surveillance::surveillance_control_mut;
use crate::track_control::{Facts, TagFacts, TrackCommand, TrackOp};
use oa_flight::key_gufi;

/// The flight whose messages keep the feed heard.
const HEARD: u128 = 99;

/// The receipt time of the step `minute` minutes into the run, in seconds.
fn at(minute: i64) -> i64 {
    60 * minute + 1
}

fn filed(minute: i64, gufi: u128) -> NormalizedEvent {
    let sequence = u64::try_from(at(minute)).unwrap() * 1_000 + u64::try_from(gufi).unwrap();
    event(at(minute), sequence, gufi, plan(2))
}

/// One cutoff a minute from `from` to `to`, each with a message about [`HEARD`].
fn feed(runtime: &mut RegionalRuntime, from: i64, to: i64) {
    for minute in from..=to {
        step(runtime, at(minute), vec![filed(minute, HEARD)]);
    }
}

fn gufis(runtime: &RegionalRuntime) -> Vec<u128> {
    let mut gufis = keys(runtime);
    gufis.sort_unstable();
    gufis
}

/// A full table: plan 1 quiet since the start, plan 2 ours, and the heard flight, two hours on.
fn old_and_ours() -> RegionalRuntime {
    let mut runtime = session(3, None);
    let owner = FlightOperation::SetOwner { unit: *b"ZAU 0001" };
    let rows = vec![
        filed(0, 1),
        filed(0, 2),
        event(at(0), 7, 2, owner),
        filed(0, HEARD),
    ];
    step(&mut runtime, at(0), rows);
    feed(&mut runtime, 1, 121);
    runtime
}

// Derivation: the new plan 3 finds the table full. Under the rules before 11 it is refused; under
// the present ones plan 1 leaves, its key with it, and is listed with the flights not taken. Plan 4
// finds only ours and a plan just heard, and is refused.
// REQ: OA-FLT-092
#[test]
fn a_new_plan_takes_the_place_of_a_quiet_one_and_never_of_ours() {
    let mut runtime = old_and_ours();
    regional_set_rules(&mut runtime, 10);
    assert_eq!(step(&mut runtime, at(122), vec![filed(122, 3)]).len(), 1);
    assert_eq!(gufis(&runtime), [1, 2, HEARD]);
    regional_set_rules(&mut runtime, PRESENT);
    assert!(step(&mut runtime, at(123), vec![filed(123, 4)]).is_empty());
    assert_eq!(gufis(&runtime), [2, 4, HEARD]);
    assert!(runtime.flights_not_taken.holds(1));
    assert_eq!(step(&mut runtime, at(124), vec![filed(124, 5)]).len(), 1);
    assert_eq!(gufis(&runtime), [2, 4, HEARD]);
}

// Derivation: the feed stops for three hours while cutoffs go on. A new plan after it, and another
// a minute later, find no plan quiet for two hours of feed, so all three stay.
// REQ: OA-FLT-092
#[test]
fn a_silence_of_the_feed_loses_no_plan() {
    let mut runtime = session(3, None);
    step(
        &mut runtime,
        at(0),
        vec![filed(0, 1), filed(0, 2), filed(0, HEARD)],
    );
    step(&mut runtime, at(180), Vec::new());
    assert_eq!(step(&mut runtime, at(181), vec![filed(181, 3)]).len(), 1);
    assert_eq!(step(&mut runtime, at(182), vec![filed(182, 4)]).len(), 1);
    assert_eq!(gufis(&runtime), [1, 2, HEARD]);
}

// Derivation: a state is taken before the removal and read into a new session. Both take the same
// plans after it: the same plan leaves, and the states they then write are the same bytes, as a
// standby's are.
// REQ: OA-FLT-092
#[test]
fn a_session_started_from_a_state_removes_the_same_plan() {
    use crate::runtime::state::session::{decode, encode, Beside, Position};
    let written = |runtime: &RegionalRuntime| {
        encode(runtime, &Beside::default(), Position::default()).expect("a state")
    };
    let mut first = old_and_ours();
    let mut second = session(3, None);
    let mut side = crate::input_log::InputSide::none();
    decode(&written(&first), &mut second, &mut side, &|_| true).expect("read");
    for runtime in [&mut first, &mut second] {
        step(runtime, at(122), vec![filed(122, 3)]);
        assert_eq!(gufis(runtime), [2, 3, HEARD]);
    }
    assert_eq!(written(&first), written(&second));
}

/// Puts a tag entry of flight `gufi` in the controller's table, as an accepted entry does.
fn entered_tag(runtime: &mut RegionalRuntime, op: TrackOp, gufi: u128) {
    let command = TrackCommand {
        principal: 1,
        time_ns: at(121) * 1_000_000_000,
        op,
        address: 0x00ab_0001,
        gufi: key_gufi(gufi).gufi,
    };
    let facts = Facts {
        live: true,
        flight: None,
        actor: [0; 8],
        carries_other: false,
        callsign_matches: 1,
        route_problem: None,
        tag: TagFacts::default(),
    };
    surveillance_control_mut(&mut runtime.surveillance)
        .apply(&command, &facts)
        .expect("taken");
}

/// Enters a hold of flight 6 on the session's own entry chain in `dir`.
fn entered_hold(runtime: &mut RegionalRuntime, dir: &std::path::Path) {
    let limits = oa_hold::Config {
        efc_warn_ns: 600_000_000_000,
        max_efc_ahead_ns: 7_200_000_000_000,
    };
    regional_enable_holds(runtime, limits).unwrap();
    let registry = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n";
    runtime.entry_audit = Some(crate::alert_control::AlertControlAudit {
        audit_log: dir.join("entry.audit"),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_audit_core::parse_principal_registry(registry).unwrap(),
    });
    let fields = HoldFields {
        fix: *b"KUBBS\0\0\0",
        course_deg: 90,
        turn: oa_hold::Turn::Right,
        leg: oa_hold::Leg::TimeS(60),
        altitude_ft: Some(9000),
        efc: oa_hold::Efc::At(at(200) * 1_000_000_000),
    };
    let command = HoldCommand {
        principal: 1,
        time_ns: at(121) * 1_000_000_000,
        request: HoldRequest::Enter {
            flight: key_gufi(6),
            fields,
        },
    };
    regional_hold(runtime, &command).unwrap();
}

// Derivation: seven plans are quiet for two hours. A track is joined to 1, 2 is tagged, 3 coasts,
// 4 waits for its target to be tagged, 5 is in an open point-out and 6 is on hold, so room is made
// from 7 alone; without any one of the clauses that plan would give its place too.
// REQ: OA-FLT-092
#[test]
fn what_holds_a_quiet_plan_keeps_its_place() {
    let mut runtime = session(9, None);
    let rows = (1..=7).map(|gufi| filed(0, gufi)).collect();
    step(&mut runtime, at(0), rows);
    feed(&mut runtime, 1, 121);
    let slot = (0..9)
        .find(|&slot| flight::plan_gufi(&runtime.flights, slot) == Some(key_gufi(1).gufi))
        .expect("held");
    let buffers = runtime.frame_buffers.as_mut().expect("a frame");
    buffers.join.rows_mut().push(TrackJoin {
        key: 0x00ab_0001,
        by_address: slot,
        by_code: NO_SLOT,
        address_claims: 1,
    });
    let callsign = *b"UAL12\0\0\0";
    let (lat_e7, lon_e7) = (410_000_000, -870_000_000);
    let tag = TrackOp::Tag {
        callsign,
        key: 0x4000_0007,
    };
    entered_tag(&mut runtime, tag, 2);
    let coast = TrackOp::Coast {
        callsign,
        lat_e7,
        lon_e7,
        age_s: 60,
        speed_kt: 360,
    };
    entered_tag(&mut runtime, coast, 3);
    let waiting = TrackOp::TagAt {
        callsign,
        lat_e7,
        lon_e7,
    };
    entered_tag(&mut runtime, waiting, 4);
    let mut book = flight::flight_pointouts(&runtime.flights).clone();
    let subject = oa_flight::PoSubject {
        gufi: key_gufi(5).gufi,
        address: 0,
        centre: *b"ZAU1",
        plan_id: *b"PLAN00000001",
    };
    let (from, to) = (*b"SECTOR1\0", *b"SECTOR2\0");
    oa_flight::po_request(&mut book, subject, from, to, at(121) * 1_000).unwrap();
    flight::flight_pointouts_set(&mut runtime.flights, book);
    let dir = std::env::temp_dir().join(format!("oa-quiet-held-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    entered_hold(&mut runtime, &dir);
    let now_ms = at(121) * 1_000;
    let gone = drop_quiet_plan(&mut runtime, now_ms).unwrap();
    assert_eq!(gone.map(|key| key.gufi), Some(key_gufi(7).gufi));
    assert_eq!(drop_quiet_plan(&mut runtime, now_ms).unwrap(), None);
    let _ = std::fs::remove_dir_all(&dir);
}
