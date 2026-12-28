//! A session with a hold and a sector move, read back and taken further until the hold's EFC has
//! passed (OA-REG-152).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::holds::{HoldCommand, HoldFields, HoldRequest};
use crate::runtime::state_part::entry_state::tests::{read, runtime, settle, step, written};
use crate::runtime::{
    regional_enable_holds, regional_enable_sectors, regional_hold_deferred, regional_hold_list,
    regional_sector, regional_sector_deferred, regional_sector_list, Admitted, RegionalFrame,
};
use crate::sectors::{SectorCommand, SectorRequest};

const S: i64 = 1_000_000_000;
const POSA: [u8; 8] = *b"POSA\0\0\0\0";
const SECTORS: &[u8] = b"sector SECTOR1\nposition POSA\nposition POSB\nassign SECTOR1 POSA\n";

fn planned() -> RegionalRuntime {
    let mut runtime = runtime();
    let limits = oa_hold::Config {
        efc_warn_ns: 30 * S,
        max_efc_ahead_ns: 7200 * S,
    };
    regional_enable_holds(&mut runtime, limits).unwrap();
    let config = crate::sectors::parse_config(SECTORS).unwrap();
    regional_enable_sectors(&mut runtime, &config).unwrap();
    runtime
}

fn hold(runtime: &mut RegionalRuntime, second: i64, request: HoldRequest) {
    let command = HoldCommand {
        principal: 1,
        time_ns: second * S,
        request,
    };
    let admitted = regional_hold_deferred(runtime, &command);
    assert!(matches!(admitted, Admitted::Waiting(_)));
}

fn sector(runtime: &mut RegionalRuntime, second: i64, request: SectorRequest) {
    let command = SectorCommand {
        principal: 1,
        time_ns: second * S,
        request,
    };
    let admitted = regional_sector_deferred(runtime, &command);
    assert!(!matches!(admitted, Admitted::Done(Err(_))));
}

/// A flight holding with an EFC at 60 s, its sector moved to the second position, this console at
/// the first.
fn original() -> RegionalRuntime {
    let mut runtime = planned();
    let flight = [
        "FLIGHT\tPLAN\tPLAN00000001\t2".to_owned(),
        "FLIGHT\tADDRESS".to_owned(),
        "FLIGHT\tOWNER\tSECTOR1".to_owned(),
    ];
    step(&mut runtime, 1, true, &flight);
    let identity = ["FLIGHT\tIDENTITY_PARTIAL\tN123AB\t-\t-".to_owned()];
    step(&mut runtime, 2, true, &identity);
    let fields = HoldFields {
        fix: *b"FIXA\0\0\0\0",
        course_deg: 90,
        turn: oa_hold::Turn::Right,
        leg: oa_hold::Leg::TimeS(60),
        altitude_ft: Some(10_000),
        efc: oa_hold::Efc::At(60 * S),
    };
    let key = runtime.known_flights[0].key;
    hold(
        &mut runtime,
        2,
        HoldRequest::Enter {
            flight: key,
            fields,
        },
    );
    settle(&mut runtime);
    let version = runtime.sectors.as_deref().unwrap().version();
    let to = *b"POSB\0\0\0\0";
    let moved = SectorRequest::Move {
        sectors: vec![*b"SECTOR1\0"],
        to,
        version,
    };
    sector(&mut runtime, 2, moved);
    settle(&mut runtime);
    let scope = SectorCommand {
        principal: 1,
        time_ns: 2 * S,
        request: SectorRequest::Scope {
            position: Some(POSA),
        },
    };
    regional_sector(&mut runtime, &scope).unwrap();
    assert_eq!(runtime.holds.as_deref().unwrap().len(), 1);
    assert!(runtime.sectors.as_deref().unwrap().version() > version);
    runtime
}

fn said(runtime: &RegionalRuntime, second: i64, frame: &RegionalFrame) -> String {
    let holds = regional_hold_list(runtime, second * S)
        .unwrap()
        .map(|list| (list.holds, list.passed, list.due, list.lines));
    format!(
        "{:?}\n{:?}\n{holds:?}\n{:?}",
        frame.flight_operations,
        frame.flights,
        regional_sector_list(runtime),
    )
}

/// The entries made before the cutoff numbered `n`, and what they came to.
fn entry_at(runtime: &mut RegionalRuntime, n: i64, second: i64) -> Vec<String> {
    let version = runtime.sectors.as_deref().unwrap().version();
    match n {
        5 => sector(runtime, second, SectorRequest::Undo { version }),
        25 => {
            let flight = runtime.known_flights[0].key;
            let version = runtime.holds.as_deref().unwrap().version_of(&flight);
            hold(runtime, second, HoldRequest::Cancel { flight, version });
        }
        _ => return Vec::new(),
    }
    settle(runtime)
}

// REQ: OA-REG-152
#[test]
fn a_session_with_a_hold_and_a_sector_move_read_back_says_the_same_until_both_are_undone() {
    let mut live = original();
    let bytes = written(&live);
    let mut back = planned();
    read(&mut back, &bytes).unwrap();
    assert_eq!(written(&back), bytes);
    // The chain's position is the state file's to carry.
    back.entry_audit.as_mut().unwrap().checkpoint = live.entry_audit.as_ref().unwrap().checkpoint;
    for n in 0..40 {
        let second = 10 + 3 * n;
        let done = entry_at(&mut live, n, second);
        assert_eq!(entry_at(&mut back, n, second), done, "entries at {n}");
        let frame = step(&mut live, second, false, &[]);
        let expected = said(&live, second, &frame);
        let frame = step(&mut back, second, false, &[]);
        assert_eq!(said(&back, second, &frame), expected, "cutoff {n}");
        if n == 20 {
            let list = regional_hold_list(&back, second * S).unwrap().unwrap();
            assert_eq!(list.passed, 1);
        }
    }
    assert!(live.holds.as_deref().unwrap().is_empty());
    // Read from the surveillance by the last cutoff, as in the entries' test.
    back.last_automation = live.last_automation;
    assert_eq!(written(&back), written(&live));
}

/// The altitude entry of position `unit` on the holding flight, and what it came to.
fn assign(runtime: &mut RegionalRuntime, second: i64, unit: u32) -> Vec<String> {
    // A runtime just read has a track only from its second report on.
    step(runtime, second, true, &[]);
    let frame = step(runtime, second + 1, true, &[]);
    let target = frame.controller_views.first().unwrap();
    let command = format!(
        "COMMAND\tPLAN00000001\t{}\t{}\t{unit}\tASSIGNED\t31000",
        target.generation, frame.sequence
    );
    step(runtime, second + 2, true, &[command]);
    settle(runtime)
}

// The state carries who holds each sector: read back, as a restart and a standby read it, the
// position the sector was moved to still has the authority and the one it left has none.
// REQ: OA-FLT-094, OA-REG-152
#[test]
fn a_session_read_back_keeps_the_authority_of_the_position_that_holds_the_sector() {
    let mut live = original();
    let bytes = written(&live);
    let mut back = planned();
    read(&mut back, &bytes).unwrap();
    back.entry_audit.as_mut().unwrap().checkpoint = live.entry_audit.as_ref().unwrap().checkpoint;
    for runtime in [&mut live, &mut back] {
        let refused = assign(runtime, 3, 1);
        assert!(!refused.iter().any(|r| r == "ACCEPTED"), "{refused:?}");
        let taken = assign(runtime, 6, 2);
        assert!(taken.iter().any(|r| r == "ACCEPTED"), "{taken:?}");
    }
}

// REQ: OA-REG-152
#[test]
fn bytes_of_plans_that_do_not_fit_the_session_are_refused_by_field() {
    let bytes = written(&original());
    let refused = |change: fn(&mut RegionalRuntime)| {
        let mut into = planned();
        change(&mut into);
        read(&mut into, &bytes).unwrap_err()
    };
    let field = CodecError::BadValue;
    assert_eq!(refused(|r| r.holds = None), field("holds"));
    assert_eq!(refused(|r| r.sectors = None), field("sectors"));
    assert_eq!(
        refused(|r| {
            r.holds = None;
            let limits = oa_hold::Config {
                efc_warn_ns: 1,
                max_efc_ahead_ns: 7200 * S,
            };
            regional_enable_holds(r, limits).unwrap();
        }),
        field("holds.config")
    );
    assert_eq!(
        refused(|r| {
            r.sectors = None;
            let other = crate::sectors::parse_config(
                b"sector SECTOR1\nposition POSA\nassign SECTOR1 POSA\n",
            )
            .unwrap();
            regional_enable_sectors(r, &other).unwrap();
        }),
        field("sectors.config")
    );
}
