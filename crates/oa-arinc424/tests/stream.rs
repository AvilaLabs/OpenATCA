//! Reading a file without keeping it (OA-424-001, OA-424-004): the records handed to the sink are
//! those the whole-file parse keeps, in the same order, and what the file says about itself (header,
//! counts, errors, fatal problems) is the same.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::{fixture, with_header};
use oa_arinc424::{
    parse_bytes, parse_reader_with, Cifp, ErrorKind, Item, Procedure, ProcedureKind, Waypoint,
    WaypointKind,
};

const ALL: [&str; 15] = [
    "airports.txt",
    "runways.txt",
    "localizers.txt",
    "vhf.txt",
    "ndb.txt",
    "terminal_ndb.txt",
    "enroute_waypoints.txt",
    "terminal_waypoints.txt",
    "airways.txt",
    "sid.txt",
    "star.txt",
    "approach.txt",
    "uc.txt",
    "ur.txt",
    "mora.txt",
];

fn body_of(names: &[&str]) -> String {
    names.iter().map(|n| fixture(n)).collect()
}

fn streamed(text: &str) -> (Result<Cifp, oa_arinc424::Error>, Vec<Item>) {
    let mut items = Vec::new();
    let got = parse_reader_with(text.as_bytes(), "test.cifp", &mut |i| items.push(i));
    (got, items)
}

// REQ: OA-424-001
#[test]
fn the_streamed_records_are_the_kept_records_in_the_same_order() {
    let text = with_header(&body_of(&ALL));
    let kept = parse_bytes(text.as_bytes(), "test.cifp").unwrap();
    let (got, items) = streamed(&text);
    let got = got.unwrap();
    let mut airports = Vec::new();
    let mut runways = Vec::new();
    let mut vhf = Vec::new();
    let mut ndbs = Vec::new();
    let mut terminal_ndbs = Vec::new();
    let mut enroute: Vec<Waypoint> = Vec::new();
    let mut terminal: Vec<Waypoint> = Vec::new();
    let mut procedures: Vec<Procedure> = Vec::new();
    for item in items {
        match item {
            Item::Airport(x) => airports.push(x),
            Item::Runway(x) => runways.push(x),
            Item::VhfNavaid(x) => vhf.push(x),
            Item::Ndb(x) => ndbs.push(x),
            Item::TerminalNdb(x) => terminal_ndbs.push(x),
            Item::Waypoint(x) if x.kind == WaypointKind::Enroute => enroute.push(x),
            Item::Waypoint(x) => terminal.push(x),
            Item::Procedure(x) => procedures.push(x),
        }
    }
    assert!(!airports.is_empty() && !runways.is_empty() && !procedures.is_empty());
    assert_eq!(airports, kept.airports);
    assert_eq!(runways, kept.runways);
    assert_eq!(vhf, kept.vhf_navaids);
    assert_eq!(ndbs, kept.ndbs);
    assert_eq!(terminal_ndbs, kept.terminal_ndbs);
    assert_eq!(enroute, kept.enroute_waypoints);
    assert_eq!(terminal, kept.terminal_waypoints);
    assert_eq!(procedures, kept.procedures);
    // Every kind of procedure comes through, STARs too.
    for kind in [
        ProcedureKind::Sid,
        ProcedureKind::Star,
        ProcedureKind::Approach,
    ] {
        assert!(procedures.iter().any(|p| p.kind == kind));
    }
    // What the file says about itself is the same, and nothing else is kept.
    assert_eq!(got.header, kept.header);
    assert_eq!(got.counts, kept.counts);
    assert_eq!(got.cycle_counts, kept.cycle_counts);
    assert_eq!(got.errors, kept.errors);
    assert_eq!(got.errors_dropped, kept.errors_dropped);
    assert!(got.airports.is_empty() && got.runways.is_empty() && got.procedures.is_empty());
    assert!(got.airways.is_empty() && got.localizers.is_empty() && got.mora.is_empty());
    assert!(got.controlled_airspace.is_empty() && got.special_use_airspace.is_empty());
    assert!(got.vhf_navaids.is_empty() && got.ndbs.is_empty() && got.terminal_ndbs.is_empty());
    assert!(got.enroute_waypoints.is_empty() && got.terminal_waypoints.is_empty());
}

// REQ: OA-424-004
#[test]
fn a_procedure_is_handed_over_whole_with_its_continuations_when_the_next_begins() {
    let text = with_header(&body_of(&["approach.txt"]));
    let kept = parse_bytes(text.as_bytes(), "test.cifp").unwrap();
    let (got, items) = streamed(&text);
    got.unwrap();
    let procs: Vec<&Procedure> = items
        .iter()
        .map(|i| match i {
            Item::Procedure(p) => p,
            other => panic!("only procedures in this file: {other:?}"),
        })
        .collect();
    assert_eq!(procs.len(), kept.procedures.len());
    assert!(kept.procedures.len() > 1);
    let legs = |ps: &[&Procedure]| -> usize {
        ps.iter()
            .flat_map(|p| p.routes.iter())
            .map(|r| r.legs.len())
            .sum()
    };
    let kept_refs: Vec<&Procedure> = kept.procedures.iter().collect();
    assert_eq!(legs(&procs), legs(&kept_refs));
    let continuations = |ps: &[&Procedure]| -> usize {
        ps.iter()
            .flat_map(|p| p.routes.iter())
            .flat_map(|r| r.legs.iter())
            .map(|l| l.continuations.len())
            .sum()
    };
    assert_eq!(continuations(&procs), continuations(&kept_refs));
}

// REQ: OA-424-001
#[test]
fn a_record_that_fails_to_decode_and_a_wrong_count_are_reported_as_in_a_whole_file() {
    let mut body = body_of(&["airports.txt", "runways.txt"]);
    // A damaged runway record: one more line the parser refuses, counted and left out.
    let damaged = body.lines().nth(4).unwrap().replacen("S", "X", 1);
    body.push_str(&damaged);
    body.push('\n');
    let text = with_header(&body);
    let kept = parse_bytes(text.as_bytes(), "test.cifp").unwrap();
    let (got, items) = streamed(&text);
    let got = got.unwrap();
    assert_eq!(got.errors, kept.errors);
    assert_eq!(got.errors_dropped, kept.errors_dropped);
    assert!(!got.errors.is_empty());
    assert_eq!(
        items.len(),
        kept.airports.len() + kept.runways.len(),
        "a refused record is not handed over"
    );
    // A file with fewer lines than its header declares is fatal, as for a whole file.
    let short = text
        .lines()
        .take(text.lines().count() - 1)
        .collect::<Vec<_>>()
        .join("\n");
    let err = streamed(&short).0.unwrap_err();
    assert!(matches!(err.kind, ErrorKind::RecordCountMismatch { .. }));
}
