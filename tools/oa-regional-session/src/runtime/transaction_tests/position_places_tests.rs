//! The places that ask who holds a unit, with a sector config and a position numbered 3
//! (OA-FLT-094).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::alert_control_tests::{intruder_fixture, intruder_step, CONTROLLED, INTRUDER};
use crate::interfacility::{Facility, Interfacility};
use crate::operator::neighbour::own_facility;
use crate::operator::position_holds_a_flight;
use crate::runtime::state_part::entry_state::tests::{runtime, step};
use crate::runtime::*;
use crate::sectors::{parse_config, SectorCommand, SectorRequest};

/// Every sector is the third position's.
const CONFIG: &[u8] =
    b"sector ZAU25\nsector SECTOR1\nposition POSA\nposition POSB\nposition POSC\n\
    assign ZAU25 POSC\nassign SECTOR1 POSC\n";

fn with_sectors(runtime: &mut RegionalRuntime) {
    let config = parse_config(CONFIG).unwrap();
    regional_enable_sectors(runtime, &config).unwrap();
}

/// Gives the runtime a chain of its own for three positions; a sector move is recorded on it.
fn on_a_chain(runtime: &mut RegionalRuntime, tag: &str) -> std::path::PathBuf {
    let name = format!("oa-places-{tag}-{}", std::process::id());
    let log = std::env::temp_dir().join(name);
    let _ = std::fs::remove_file(&log);
    let chain = crate::alert_control::AlertControlAudit {
        audit_log: log.clone(),
        checkpoint: oa_audit_core::genesis(),
        registry: crate::entry_audit::unit_registry(3).unwrap(),
    };
    regional_set_entry_audit(runtime, chain);
    log
}

/// Moves `sector` to `to` on the runtime's own chain.
fn move_to(runtime: &mut RegionalRuntime, second: i64, sector: [u8; 8], to: [u8; 8]) {
    let version = runtime.sectors.as_deref().unwrap().version();
    let command = SectorCommand {
        principal: 1,
        time_ns: second * 1_000_000_000,
        request: SectorRequest::Move {
            sectors: vec![sector],
            to,
            version,
        },
    };
    regional_sector(runtime, &command).expect("move");
}

// Derivation: the controlled aircraft's flight is SECTOR1's and POSC, the third position, holds it,
// so position 3 may suppress the intruder alert and no other may; moved to POSB it is position 2.
// REQ: OA-CA-085, OA-FLT-094
#[test]
fn an_intruder_suppression_is_the_position_that_holds_the_owners_sector() {
    let mut f = intruder_fixture(5);
    with_sectors(&mut f.runtime);
    let log = on_a_chain(&mut f.runtime, "intruder");
    let frame = intruder_step(&mut f.runtime, 6);
    let held = |runtime: &RegionalRuntime, unit| {
        let positions = regional_positions(runtime);
        position_holds_a_flight(&frame, positions, unit, [CONTROLLED, INTRUDER])
    };
    let holders = |runtime: &RegionalRuntime| [1, 2, 3].map(|unit| held(runtime, unit));
    assert_eq!(holders(&f.runtime), [false, false, true]);
    move_to(&mut f.runtime, 6, *b"SECTOR1\0", *b"POSB\0\0\0\0");
    assert_eq!(holders(&f.runtime), [false, true, false]);
    let _ = std::fs::remove_file(&log);
}

// Derivation: the flight is ZAU25's, which position 3 holds: only position 3 offers it to a
// neighbor, another is told whom to ask, and after the sector moved to POSA position 1 does. The
// facility's codes are the config's, so a unit named `ZAU25` is ours.
// REQ: OA-IFC-035, OA-FLT-094
#[test]
fn a_neighbor_entry_is_the_holders_and_follows_the_sector() {
    let mut runtime = runtime();
    with_sectors(&mut runtime);
    let log = on_a_chain(&mut runtime, "neighbor");
    let flight = [
        "FLIGHT\tPLAN\tPLAN00000001\t2".to_owned(),
        "FLIGHT\tADDRESS".to_owned(),
        "FLIGHT\tOWNER\tZAU25".to_owned(),
    ];
    step(&mut runtime, 1, true, &flight);
    step(&mut runtime, 2, true, &[]);
    let key = runtime.known_flights[0].key;
    let record = flight::flight_record(&runtime.flights, &key).unwrap();
    let us = Facility::new(*b"KZAU", &["ZAU"]).unwrap();
    let sectors = runtime.sectors.as_deref().unwrap().sector_names();
    let own = own_facility(&us, "ZAU", sectors).unwrap();
    let bridge = Interfacility::new(own, 1, 1);
    let asked = |runtime: &RegionalRuntime, principal| {
        bridge.check_owner(&record, principal, regional_positions(runtime))
    };
    assert_eq!(asked(&runtime, 3), Ok(()));
    assert!(asked(&runtime, 1).is_err_and(|why| why.starts_with("position 3")));
    move_to(&mut runtime, 2, *b"ZAU25\0\0\0", *b"POSA\0\0\0\0");
    assert_eq!(asked(&runtime, 1), Ok(()));
    assert!(asked(&runtime, 3).is_err_and(|why| why.starts_with("position 1")));
    let _ = std::fs::remove_file(&log);
}
