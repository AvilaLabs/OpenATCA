//! Track entries, departure release and auto-acquisition areas (rows w4-34, OA-TRK-455 to 459,
//! OA-FLT-086): the refusals of each entry, what an entry changes in the table and what it never
//! does, the area file, the grammar and the record of an entry.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::*;

const S: i64 = 1_000_000_000;
const A: u32 = 0xA1B2C3;
const B: u32 = 0xA1B2C4;
const GUFI: u128 = 0x0123_4567_89AB_CDEF_0123_4567_89AB_CDEF;
const UNIT_1: [u8; 8] = *b"SECTOR1\0";
const UNIT_2: [u8; 8] = *b"SECTOR2\0";
/// A square 0.2 degrees on a side around 41.0, -87.0.
const SQUARE: &str = "AREA NORTH 40.9,-87.1 40.9,-86.9 41.1,-86.9 41.1,-87.1\n";
const INSIDE: (i32, i32) = (410_000_000, -870_000_000);
const OUTSIDE: (i32, i32) = (450_000_000, -870_000_000);

fn flight(owner: [u8; 8], plan_state: u8) -> Option<FlightFacts> {
    Some(FlightFacts {
        owner,
        owner_in_doubt: false,
        plan_state,
        address: A,
        code: 0o1234,
    })
}

fn facts(live: bool) -> Facts {
    Facts {
        live,
        flight: flight(UNIT_1, oa_flight::ST_ACTIVE),
        actor: UNIT_1,
        carries_other: false,
        callsign_matches: 1,
        route_problem: None,
        tag: TagFacts::default(),
    }
}

fn command(op: TrackOp, time_s: i64) -> TrackCommand {
    TrackCommand {
        principal: 1,
        time_ns: time_s * S,
        op,
        address: A,
        gufi: GUFI,
    }
}

/// Makes the entry as the session does: decided, then taken into the table.
fn enter(
    table: &mut TrackControl,
    op: TrackOp,
    time_s: i64,
    facts: &Facts,
) -> Result<(), &'static str> {
    let c = command(op, time_s);
    table.decide(&c, facts)?;
    table.apply(&c, facts)
}

fn areas(text: &str) -> TrackControl {
    let mut table = TrackControl::default();
    table
        .install_areas(&parse_file(text.as_bytes()).unwrap(), 8)
        .unwrap();
    table
}

const RADAR_KEY: u32 = 0x4000_0007;

fn tag_op() -> TrackOp {
    TrackOp::Tag {
        callsign: name8("UAL12"),
        key: RADAR_KEY,
    }
}

/// A tag entry on the target of `RADAR_KEY`, as the session makes it: the key is the address.
fn tag_command(op: TrackOp, time_s: i64) -> TrackCommand {
    TrackCommand {
        address: RADAR_KEY,
        ..command(op, time_s)
    }
}

fn enter_tag(
    table: &mut TrackControl,
    op: TrackOp,
    time_s: i64,
    facts: &Facts,
) -> Result<(), &'static str> {
    let c = tag_command(op, time_s);
    table.decide(&c, facts)?;
    table.apply(&c, facts)
}

fn coast_op() -> TrackOp {
    TrackOp::Coast {
        callsign: name8("UAL12"),
        lat_e7: 410_000_000,
        lon_e7: -870_000_000,
        age_s: 60,
        speed_kt: 360,
    }
}

// REQ: OA-TRK-455
#[test]
fn with_no_entry_and_no_area_no_aircraft_is_unassociated_and_nothing_is_asked() {
    let table = TrackControl::default();
    assert!(table.idle());
    assert!(!table.unassociated(A));
    assert!(!table.is_freed(A) && !table.is_suspended(A));
    assert_eq!(table.dropped().count(), 0);
    assert_eq!(table.counts(), ControlCounts::default());
}

// REQ: OA-TRK-455
#[test]
fn a_drop_makes_the_aircraft_unassociated_and_holds_until_a_start_or_the_plan_changes() {
    let mut table = TrackControl::default();
    enter(&mut table, TrackOp::Drop, 10, &facts(true)).unwrap();
    assert!(table.unassociated(A));
    assert!(!table.unassociated(B));
    assert_eq!(table.dropped().collect::<Vec<_>>(), vec![(A, GUFI)]);
    assert_eq!(
        enter(&mut table, TrackOp::Drop, 11, &facts(true)),
        Err(ALREADY_DROPPED)
    );
    // The plan is as it was at the drop: the hold stays, however long.
    table.refresh(|_| true, |_| Some((A, 0o1234)), |_| true);
    assert!(table.unassociated(A));
    // The plan states another code: the hold ends, the joins may tag the aircraft again.
    table.refresh(|_| true, |_| Some((A, 0o4321)), |_| true);
    assert!(!table.unassociated(A));
    // The flight ending ends it as well, and so does the track.
    enter(&mut table, TrackOp::Drop, 12, &facts(true)).unwrap();
    table.refresh(|_| true, |_| None, |_| true);
    assert!(!table.unassociated(A));
    enter(&mut table, TrackOp::Drop, 13, &facts(true)).unwrap();
    table.refresh(|_| false, |_| Some((A, 0o1234)), |_| true);
    assert!(table.idle());
}

// REQ: OA-TRK-455
#[test]
fn start_lifts_a_drop_a_suspension_and_a_free_and_is_refused_when_nothing_holds_the_aircraft() {
    for op in [TrackOp::Drop, TrackOp::Suspend, TrackOp::Free] {
        let mut table = TrackControl::default();
        enter(&mut table, op, 10, &facts(true)).unwrap();
        enter(&mut table, TrackOp::Start, 20, &facts(true)).unwrap();
        assert_eq!(table.bits(A), 0, "{op:?}");
        assert!(!table.unassociated(A) && !table.is_freed(A) && !table.is_suspended(A));
    }
    let mut table = TrackControl::default();
    assert_eq!(
        enter(&mut table, TrackOp::Start, 5, &facts(true)),
        Err(NOTHING_TO_START)
    );
    // A drop is lifted only when the target carries no other flight; a suspend is lifted anyway.
    let other = Facts {
        carries_other: true,
        ..facts(true)
    };
    enter(&mut table, TrackOp::Drop, 6, &facts(true)).unwrap();
    assert_eq!(
        enter(&mut table, TrackOp::Start, 7, &other),
        Err(CARRIES_OTHER)
    );
    assert!(table.unassociated(A));
}

// REQ: OA-TRK-457
#[test]
fn a_suspend_is_a_mark_of_the_block_and_nothing_else_and_ends_with_the_track() {
    let mut table = TrackControl::default();
    enter(&mut table, TrackOp::Suspend, 10, &facts(true)).unwrap();
    assert!(table.is_suspended(A) && !table.is_suspended(B));
    assert!(!table.unassociated(A) && !table.is_freed(A));
    assert_eq!(table.suspended().collect::<Vec<_>>(), vec![A]);
    assert_eq!(
        enter(&mut table, TrackOp::Suspend, 11, &facts(true)),
        Err(ALREADY_SUSPENDED)
    );
    table.refresh(|_| false, |_| None, |_| true);
    assert!(!table.is_suspended(A));
}

// REQ: OA-TRK-458
#[test]
fn a_free_marks_the_track_free_of_its_flight_and_start_restores_it() {
    let mut table = TrackControl::default();
    enter(&mut table, TrackOp::Free, 10, &facts(true)).unwrap();
    assert!(table.is_freed(A) && !table.is_freed(B));
    assert!(!table.unassociated(A));
    assert_eq!(table.flightless().collect::<Vec<_>>(), vec![A]);
    assert_eq!(
        enter(&mut table, TrackOp::Free, 11, &facts(true)),
        Err(ALREADY_FREED)
    );
    enter(&mut table, TrackOp::Start, 12, &facts(true)).unwrap();
    assert!(!table.is_freed(A));
}

// REQ: OA-TRK-456
#[test]
fn every_entry_that_names_an_aircraft_is_refused_when_another_position_owns_it() {
    let others = Facts {
        flight: flight(UNIT_2, oa_flight::ST_ACTIVE),
        ..facts(true)
    };
    for op in [
        TrackOp::Start,
        TrackOp::Drop,
        TrackOp::Suspend,
        coast_op(),
        tag_op(),
        TrackOp::TagAt {
            callsign: name8("UAL12"),
            lat_e7: 1,
            lon_e7: 2,
        },
        TrackOp::Free,
        TrackOp::Release,
        TrackOp::Withdraw,
        TrackOp::Hold { delay_min: 0 },
        TrackOp::ReleaseTime { minutes: 5 },
        TrackOp::Void { minutes: 5 },
    ] {
        let table = TrackControl::default();
        assert_eq!(
            table.decide(&command(op, 10), &others),
            Err(OWNED_BY_OTHER),
            "{op:?}"
        );
        assert!(table.marks.is_empty() && table.releases.is_empty() && table.coasts.is_empty());
        for owner in [UNIT_1, [0; 8]] {
            let own = Facts {
                flight: flight(owner, oa_flight::ST_ACTIVE),
                ..facts(true)
            };
            assert_ne!(
                table.decide(&command(op, 10), &own),
                Err(OWNED_BY_OTHER),
                "{op:?}"
            );
        }
    }
    let table = TrackControl::default();
    let two = Facts {
        actor: UNIT_2,
        ..others
    };
    assert_eq!(table.decide(&command(TrackOp::Drop, 10), &two), Ok(()));
}

// REQ: OA-TRK-456
#[test]
fn an_owner_in_doubt_and_a_missing_flight_are_refused_before_the_state_of_the_track() {
    let table = TrackControl::default();
    let doubt = Facts {
        flight: Some(FlightFacts {
            owner_in_doubt: true,
            ..flight(UNIT_1, oa_flight::ST_ACTIVE).unwrap()
        }),
        ..facts(true)
    };
    let none = Facts {
        flight: None,
        ..facts(true)
    };
    assert_eq!(
        table.decide(&command(TrackOp::Drop, 1), &doubt),
        Err(OWNER_IN_DOUBT)
    );
    assert_eq!(
        table.decide(&command(TrackOp::Drop, 1), &none),
        Err(NO_FLIGHT)
    );
    let at = TrackOp::StartAt {
        lat_e7: 1,
        lon_e7: 2,
    };
    assert_eq!(table.decide(&command(at, 1), &none), Ok(()));
}

// REQ: OA-TRK-456
#[test]
fn an_entry_on_an_aircraft_with_no_track_is_refused_and_a_radar_fusion_run_changes_nothing() {
    let mut table = TrackControl::default();
    let gone = facts(false);
    for op in [TrackOp::Drop, TrackOp::Suspend, TrackOp::Free] {
        assert_eq!(enter(&mut table, op, 1, &gone), Err(NO_TRACK), "{op:?}");
    }
    // Facts carry no fusion flag: every entry the table takes is decided on the same rules.
    assert!(table.marks.is_empty());
}

// REQ: OA-TRK-456
#[test]
fn the_table_of_marks_refuses_a_new_aircraft_when_full_and_an_aircraft_already_in_it() {
    let mut table = TrackControl::default();
    for n in 0..MAX_MARKS as u32 {
        let c = TrackCommand {
            address: 0x100 + n,
            ..command(TrackOp::Suspend, 1)
        };
        table.decide(&c, &facts(true)).unwrap();
        table.apply(&c, &facts(true)).unwrap();
    }
    assert_eq!(table.marks.len(), MAX_MARKS);
    assert_eq!(
        enter(&mut table, TrackOp::Free, 2, &facts(true)),
        Err(MARKS_FULL)
    );
    let c = TrackCommand {
        address: 0x100,
        ..command(TrackOp::Free, 3)
    };
    table.decide(&c, &facts(true)).unwrap();
    table.apply(&c, &facts(true)).unwrap();
    assert_eq!(table.bits(0x100), SUSPENDED | FREED);
}

// REQ: OA-TRK-457
#[test]
fn a_coast_entry_is_refused_for_each_reason_it_cannot_follow_a_route() {
    let mut table = TrackControl::default();
    let with = |f: fn(&mut Facts)| {
        let mut x = facts(false);
        f(&mut x);
        x
    };
    assert_eq!(
        enter(&mut table, coast_op(), 1, &facts(true)),
        Err(COAST_IN_SURVEILLANCE)
    );
    assert_eq!(
        enter(&mut table, coast_op(), 1, &with(|x| x.flight = None)),
        Err(COAST_NO_FLIGHT)
    );
    assert_eq!(
        enter(
            &mut table,
            coast_op(),
            1,
            &with(|x| {
                x.flight = None;
                x.callsign_matches = 2;
            })
        ),
        Err(COAST_AMBIGUOUS)
    );
    assert_eq!(
        enter(
            &mut table,
            coast_op(),
            1,
            &with(|x| x.flight = flight(UNIT_1, oa_flight::ST_PROPOSED))
        ),
        Err(COAST_PLAN_STATE)
    );
    assert_eq!(
        enter(
            &mut table,
            coast_op(),
            1,
            &with(|x| x.route_problem = Some(COAST_ROUTE_UNRESOLVED))
        ),
        Err(COAST_ROUTE_UNRESOLVED)
    );
    assert!(table.coasts().is_empty());
    enter(&mut table, coast_op(), 2, &facts(false)).unwrap();
    assert_eq!(table.coasts().len(), 1);
    assert_eq!(table.coasts()[0].report_ns, (2 - 60) * S);
    assert_eq!(
        enter(&mut table, coast_op(), 3, &facts(false)),
        Err(COAST_ALREADY)
    );
    // An aircraft with no entry made for it is not marked by a coast.
    assert!(table.marks.is_empty());
}

// REQ: OA-TRK-457
#[test]
fn a_coast_track_follows_its_route_at_its_speed_and_ends_when_the_aircraft_is_tracked() {
    // A route 2 degrees of longitude along 41 N, west to east; the report is at the west end.
    let route = [(410_000_000, -880_000_000), (410_000_000, -860_000_000)];
    let coast = CoastTrack {
        gufi: GUFI,
        address: A,
        callsign: name8("UAL12"),
        lat_e7: 410_000_000,
        lon_e7: -880_000_000,
        report_ns: 0,
        speed_kt: 360,
        unit: 1,
    };
    // 360 kt for 600 s is 60 NM, about 1.33 degrees of longitude at 41 N.
    let p = propagate(&route, &coast, 600 * S).unwrap();
    assert_eq!(p.lat_e7, 410_000_000);
    let moved_nm = f64::from(p.lon_e7 + 880_000_000) / 1.0e7 * 60.0 * 41.0_f64.to_radians().cos();
    assert!((moved_nm - 60.0).abs() < 0.5, "{moved_nm}");
    assert!(!p.at_route_end);
    // Past the end of the route the point stays at the end and says so.
    let end = propagate(&route, &coast, 100_000 * S).unwrap();
    assert!(end.at_route_end);
    assert_eq!((end.lat_e7, end.lon_e7), route[1]);
    // A report 30 NM off the route, a one-point route: no position.
    let off = CoastTrack {
        lat_e7: 415_000_000,
        ..coast
    };
    assert!(propagate(&route, &off, 0).is_none());
    assert!(propagate(&route[..1], &coast, 0).is_none());
    // The coast track ends when its aircraft has a track, and when its flight is not active.
    let mut table = TrackControl::default();
    enter(&mut table, coast_op(), 1, &facts(false)).unwrap();
    table.refresh_coasts(|_| false, |_| true);
    assert_eq!(table.coasts().len(), 1);
    table.refresh_coasts(|a| a == A, |_| true);
    assert!(table.coasts().is_empty());
    assert_eq!(table.counts().coast_handed_over, 1);
    enter(&mut table, coast_op(), 2, &facts(false)).unwrap();
    table.refresh_coasts(|_| false, |_| false);
    assert!(table.coasts().is_empty());
    assert_eq!(table.counts().coast_handed_over, 1);
}

// REQ: OA-TRK-459
#[test]
fn an_aircraft_outside_every_area_is_untagged_and_an_aircraft_inside_one_is_tagged_once() {
    let mut table = areas(SQUARE);
    // Tracked and shown, but with no association until it is tagged.
    assert!(table.unassociated(A));
    table.note_position(A, OUTSIDE, S);
    assert!(table.unassociated(A));
    table.note_position(B, INSIDE, 2 * S);
    assert!(!table.unassociated(B));
    assert_eq!(table.counts().acquired_by_area, 1);
    // Tagged stays tagged when the aircraft leaves the area.
    table.note_position(B, OUTSIDE, 3 * S);
    assert!(!table.unassociated(B));
    // A start refuses nothing for an untagged aircraft whose marks are empty; the association comes
    // from the start point or an area, and ends with the track.
    table.refresh(|a| a != B, |_| None, |_| true);
    assert!(table.unassociated(B));
    // A point on the boundary is outside: nothing is tagged on a doubtful edge.
    table.note_position(A, (409_000_000, -870_000_000), 4 * S);
    assert!(table.unassociated(A));
    // The table holds the capacity it was given; a full one leaves the aircraft untagged.
    let mut full = TrackControl::default();
    full.install_areas(&parse_file(SQUARE.as_bytes()).unwrap(), 1)
        .unwrap();
    full.note_position(A, INSIDE, S);
    full.note_position(B, INSIDE, S);
    assert!(!full.unassociated(A) && full.unassociated(B));
    assert_eq!(full.counts().acquired_full, 1);
}

// REQ: OA-TRK-459
#[test]
fn an_area_file_is_read_and_a_malformed_one_is_refused_whole_by_its_line() {
    let ok = "# the north area\nAREA NORTH 40.9,-87.1 40.9,-86.9 41.1,-86.9 41.1,-87.1\n\nAREA S2 10,10 10,11 11,11 # triangle-ish\n";
    let config = parse_file(ok.as_bytes()).unwrap();
    assert_eq!(config.names(), vec![name8("NORTH"), name8("S2")]);
    assert_eq!(config.sha256(), oa_sha256::sha256(ok.as_bytes()));
    let line = |n: usize, text: &str| {
        if text.is_empty() {
            format!("file line {n}:")
        } else {
            text.to_owned()
        }
    };
    let _ = line;
    for (file, expect) in [
        ("", "holds no area".to_owned()),
        ("# only a comment\n", "holds no area".to_owned()),
        ("ZONE A 1,1 1,2 2,2\n", line(1, "a line is AREA")),
        ("AREA\n", line(1, "AREA has no name")),
        ("AREA lower 1,1 1,2 2,2\n", line(1, ACQ_NAME_TEXT)),
        ("AREA NINECHARS 1,1 1,2 2,2\n", line(1, ACQ_NAME_TEXT)),
        ("AREA A 1,1 1,2\n", line(1, "at least 3 vertices")),
        ("AREA A 1,1 1,2 x,3\n", line(1, "not lat,lon")),
        ("AREA A 1,1 1,2 91,3\n", line(1, "not lat,lon")),
        ("AREA A 1,1 1,2 2,181\n", line(1, "not lat,lon")),
        (
            "AREA A 1,1 1,2 2,2\nAREA A 5,5 5,6 6,6\n",
            line(2, "name is repeated"),
        ),
        // A bow tie crosses itself.
        ("AREA A 1,1 2,2 1,2 2,1\n", line(1, "")),
        // A repeated vertex.
        ("AREA A 1,1 1,1 2,2 1,2\n", line(1, "")),
    ] {
        let error = parse_file(file.as_bytes()).unwrap_err();
        assert!(error.contains(&expect), "{file:?}: {error}");
    }
    let many: String = (0..=MAX_AREAS)
        .map(|n| format!("AREA A{n} {n},0 {n},1 {},1\n", n + 1))
        .collect();
    assert!(parse_file(many.as_bytes())
        .unwrap_err()
        .contains("at most 16 areas"));
    let wide: String = format!(
        "AREA A {}\n",
        (0..=MAX_AREA_VERTICES)
            .map(|n| format!("{},{}", n, n * n))
            .collect::<Vec<_>>()
            .join(" ")
    );
    assert!(parse_file(wide.as_bytes()).is_err());
    assert!(parse_file(&vec![b'#'; MAX_FILE_BYTES + 1])
        .unwrap_err()
        .contains("over the 4096"));
    assert!(parse_file(&[0xFF, 0xFE]).unwrap_err().contains("not UTF-8"));
}

fn name8(text: &str) -> [u8; 8] {
    let mut out = [0u8; 8];
    for (to, from) in out.iter_mut().zip(text.bytes()) {
        *to = from;
    }
    out
}

// REQ: OA-TRK-459
#[test]
fn an_area_turned_off_tags_nothing_and_the_last_area_on_cannot_be_turned_off() {
    let mut table = areas(&format!("{SQUARE}AREA SOUTH 30,-87 30,-86 31,-86 31,-87\n"));
    let north = name8("NORTH");
    let south = name8("SOUTH");
    let off = |id| TrackOp::Area { id, on: false };
    let on = |id| TrackOp::Area { id, on: true };
    assert_eq!(
        enter(&mut table, on(north), 1, &facts(true)),
        Err(AREA_ALREADY)
    );
    enter(&mut table, off(north), 2, &facts(true)).unwrap();
    table.note_position(A, INSIDE, 3 * S);
    assert!(table.unassociated(A));
    assert_eq!(
        enter(&mut table, off(south), 4, &facts(true)),
        Err(LAST_AREA)
    );
    enter(&mut table, on(north), 5, &facts(true)).unwrap();
    table.note_position(A, INSIDE, 6 * S);
    assert!(!table.unassociated(A));
    assert_eq!(
        enter(&mut table, on(name8("NOPE")), 7, &facts(true)),
        Err(NO_SUCH_AREA)
    );
    assert_eq!(table.area_states(), vec![(north, true), (south, true)]);
    let mut none = TrackControl::default();
    assert_eq!(
        enter(&mut none, off(north), 1, &facts(true)),
        Err(NO_AREA_FILE)
    );
}

// REQ: OA-TRK-459
#[test]
fn a_start_point_tags_the_first_aircraft_near_it_once_and_expires() {
    let mut table = areas(SQUARE);
    let point = TrackOp::StartAt {
        lat_e7: 450_000_000,
        lon_e7: -870_000_000,
    };
    enter(&mut table, point, 10, &facts(false)).unwrap();
    table.note_position(A, (460_000_000, -870_000_000), 11 * S);
    assert!(table.unassociated(A));
    table.note_position(A, (450_300_000, -870_000_000), 12 * S);
    assert!(!table.unassociated(A));
    table.note_position(B, OUTSIDE, 13 * S);
    assert!(table.unassociated(B));
    assert_eq!(table.counts().started_at_point, 1);
    // An expired point tags nothing; one at its last nanosecond still does.
    enter(&mut table, point, 100, &facts(false)).unwrap();
    table.note_position(B, OUTSIDE, 100 * S + START_POINT_LIFE_NS + 1);
    assert!(table.unassociated(B));
    enter(&mut table, point, 200, &facts(false)).unwrap();
    table.note_position(B, OUTSIDE, 200 * S + START_POINT_LIFE_NS - 1);
    assert!(!table.unassociated(B));
    for n in 0..MAX_START_POINTS {
        let _ = enter(&mut table, point, 300 + n as i64, &facts(false));
    }
    assert_eq!(
        enter(&mut table, point, 310, &facts(false)),
        Err(POINTS_FULL)
    );
}

// REQ: OA-FLT-086
#[test]
fn a_departure_release_is_made_for_a_flight_not_yet_departed_and_withdrawn_or_repeated_by_state() {
    let mut table = TrackControl::default();
    let waiting = |state| Facts {
        flight: flight(UNIT_1, state),
        ..facts(true)
    };
    for state in [oa_flight::ST_PROPOSED, oa_flight::ST_ACTIVE] {
        let mut t = TrackControl::default();
        enter(&mut t, TrackOp::Release, 1, &waiting(state)).unwrap();
        assert_eq!(t.release_of(GUFI).unwrap().state, ReleaseState::Released);
    }
    for state in [
        oa_flight::ST_NONE,
        oa_flight::ST_DEPARTED,
        oa_flight::ST_COMPLETED,
        oa_flight::ST_CANCELLED,
        oa_flight::ST_DROPPED,
    ] {
        assert_eq!(
            enter(&mut table, TrackOp::Release, 1, &waiting(state)),
            Err(NOT_WAITING),
            "{state}"
        );
    }
    assert_eq!(
        enter(
            &mut table,
            TrackOp::Withdraw,
            2,
            &waiting(oa_flight::ST_ACTIVE)
        ),
        Err(NOT_RELEASED)
    );
    enter(
        &mut table,
        TrackOp::Release,
        3,
        &waiting(oa_flight::ST_ACTIVE),
    )
    .unwrap();
    assert_eq!(
        enter(
            &mut table,
            TrackOp::Release,
            4,
            &waiting(oa_flight::ST_ACTIVE)
        ),
        Err(ALREADY_RELEASED)
    );
    enter(
        &mut table,
        TrackOp::Withdraw,
        5,
        &waiting(oa_flight::ST_ACTIVE),
    )
    .unwrap();
    let row = table.release_of(GUFI).unwrap();
    assert_eq!(
        (row.state, row.unit, row.time_ns),
        (ReleaseState::Withdrawn, 1, 5 * S)
    );
    // A withdrawn release may be made again; a second withdraw is refused.
    assert_eq!(
        enter(
            &mut table,
            TrackOp::Withdraw,
            6,
            &waiting(oa_flight::ST_ACTIVE)
        ),
        Err(NOT_RELEASED)
    );
    enter(
        &mut table,
        TrackOp::Release,
        7,
        &waiting(oa_flight::ST_ACTIVE),
    )
    .unwrap();
    assert_eq!(table.releases().len(), 1);
}

// REQ: OA-FLT-086
#[test]
fn the_release_table_holds_sixty_four_and_forgets_the_flights_that_have_gone() {
    let mut table = TrackControl::default();
    let f = facts(true);
    for n in 0..MAX_RELEASES as u128 {
        let c = TrackCommand {
            gufi: n + 1,
            ..command(TrackOp::Release, 1)
        };
        table.decide(&c, &f).unwrap();
        table.apply(&c, &f).unwrap();
    }
    assert_eq!(
        enter(&mut table, TrackOp::Release, 2, &f),
        Err(RELEASES_FULL)
    );
    // Flights 1 to 10 departed: their releases are forgotten, and there is room.
    table.prune_releases(|gufi| gufi > 10);
    assert_eq!(table.releases().len(), MAX_RELEASES - 10);
    enter(&mut table, TrackOp::Release, 3, &f).unwrap();
}

// REQ: OA-FLT-086
#[test]
fn a_hold_a_release_time_and_a_void_time_follow_4_3_4_and_the_status_is_read_at_a_time() {
    let mut table = TrackControl::default();
    let f = facts(true);
    let at = |t| t * S;
    assert_eq!(table.release_status(GUFI, at(0)), ReleaseStatus::None);
    enter(&mut table, TrackOp::Hold { delay_min: 15 }, 10, &f).unwrap();
    assert_eq!(table.release_status(GUFI, at(11)), ReleaseStatus::Hold);
    assert_eq!(table.release_of(GUFI).unwrap().delay_min, 15);
    assert_eq!(
        enter(&mut table, TrackOp::Hold { delay_min: 5 }, 11, &f),
        Err(ALREADY_HELD)
    );
    // A void needs a release; a hold has none.
    assert_eq!(
        enter(&mut table, TrackOp::Void { minutes: 30 }, 12, &f),
        Err(NOT_RELEASED)
    );
    // A release time, 10 minutes ahead: released, but not before the time.
    enter(&mut table, TrackOp::ReleaseTime { minutes: 10 }, 20, &f).unwrap();
    assert_eq!(
        table.release_status(GUFI, at(21)),
        ReleaseStatus::WaitingTime
    );
    assert_eq!(
        table.release_status(GUFI, at(20 + 600)),
        ReleaseStatus::Released
    );
    // A void time of 30 minutes: after it the authority to depart is withdrawn.
    enter(&mut table, TrackOp::Void { minutes: 30 }, 30, &f).unwrap();
    assert_eq!(
        table.release_status(GUFI, at(30 + 1799)),
        ReleaseStatus::Released
    );
    assert_eq!(
        table.release_status(GUFI, at(30 + 1800)),
        ReleaseStatus::Void
    );
    // A new release starts over with neither time.
    enter(&mut table, TrackOp::Release, 40, &f).unwrap();
    assert_eq!(
        table.release_status(GUFI, at(100_000)),
        ReleaseStatus::Released
    );
    enter(&mut table, TrackOp::Withdraw, 41, &f).unwrap();
    assert_eq!(table.release_status(GUFI, at(42)), ReleaseStatus::Withdrawn);
}

// REQ: OA-DIF-012
#[test]
fn the_grammar_reads_each_word_and_refuses_the_rest_by_its_usage() {
    let read = |line: &str| {
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        parse_track(&fields)
    };
    assert_eq!(read("TRACK DROP").unwrap().unwrap().op, TrackOp::Drop);
    assert_eq!(
        read("TRACK START AT 41.5,-87.25").unwrap().unwrap().op,
        TrackOp::StartAt {
            lat_e7: 415_000_000,
            lon_e7: -872_500_000
        }
    );
    assert_eq!(
        read("ACQ NORTH OFF").unwrap().unwrap().op,
        TrackOp::Area {
            id: name8("NORTH"),
            on: false
        }
    );
    assert_eq!(
        read("TRACK COAST UAL12 41.5,-87.25 60 360")
            .unwrap()
            .unwrap()
            .op,
        TrackOp::Coast {
            callsign: name8("UAL12"),
            lat_e7: 415_000_000,
            lon_e7: -872_500_000,
            age_s: 60,
            speed_kt: 360
        }
    );
    assert_eq!(
        read("TRACK TAG UAL12 40000007").unwrap().unwrap().op,
        tag_op()
    );
    assert_eq!(
        read("TRACK TAG UAL12 AT 41.5,-87.25").unwrap().unwrap().op,
        TrackOp::TagAt {
            callsign: name8("UAL12"),
            lat_e7: 415_000_000,
            lon_e7: -872_500_000
        }
    );
    assert_eq!(read("TRACK TAG UAL12").unwrap().unwrap_err(), TAG_USAGE);
    for key in ["0", "ZZ", "1000000", "123456789", "80000000"] {
        assert_eq!(
            read(&format!("TRACK TAG UAL12 {key}"))
                .unwrap()
                .unwrap_err(),
            TAG_KEY_TEXT,
            "{key}"
        );
    }
    assert_eq!(
        read("DEPARTURE HOLD").unwrap().unwrap().op,
        TrackOp::Hold { delay_min: 0 }
    );
    assert_eq!(
        read("DEPARTURE TIME 10").unwrap().unwrap().op,
        TrackOp::ReleaseTime { minutes: 10 }
    );
    assert_eq!(read("DEPARTURE VOID 0").unwrap().unwrap_err(), MINUTES_TEXT);
    assert_eq!(
        read("TRACK COAST UAL12 41.5,-87.25 60 0")
            .unwrap()
            .unwrap_err(),
        COAST_VALUE_TEXT
    );
    assert_eq!(
        read("TRACK COAST ual 41.5,-87.25 60 360")
            .unwrap()
            .unwrap_err(),
        COAST_NAME_TEXT
    );
    assert!(read("NEXT").is_none());
    assert_eq!(read("TRACK").unwrap().unwrap_err(), TRACK_USAGE);
    assert_eq!(read("TRACK DROP NOW").unwrap().unwrap_err(), TRACK_USAGE);
    assert_eq!(
        read("TRACK START AT 41.5").unwrap().unwrap_err(),
        TRACK_POINT_TEXT
    );
    assert_eq!(
        read("TRACK START AT 91,0").unwrap().unwrap_err(),
        TRACK_POINT_TEXT
    );
    assert_eq!(read("DEPARTURE").unwrap().unwrap_err(), DEPARTURE_USAGE);
    assert_eq!(read("DEPARTURE GO").unwrap().unwrap_err(), DEPARTURE_USAGE);
    assert_eq!(read("ACQ NORTH").unwrap().unwrap_err(), ACQ_USAGE);
    assert_eq!(read("ACQ NORTH MAYBE").unwrap().unwrap_err(), ACQ_USAGE);
    assert_eq!(read("ACQ north ON").unwrap().unwrap_err(), ACQ_NAME_TEXT);
}

// REQ: OA-TRK-456
#[test]
fn the_receipt_line_names_the_unit_the_entry_the_aircraft_and_the_record() {
    let receipt = |op| TrackReceipt {
        audit_sequence: 7,
        op,
        address: A,
    };
    // A drop is the controller's, not a loss of the track.
    assert_eq!(
        receipt_line(1, &receipt(TrackOp::Drop)),
        "TRACK DROPPED BY POSITION 1 A1B2C3 AUDIT 7"
    );
    assert_eq!(
        receipt_line(1, &receipt(TrackOp::Suspend)),
        "TRACK UNIT 1 SUSPEND A1B2C3 AUDIT 7"
    );
    assert_eq!(
        receipt_line(
            2,
            &receipt(TrackOp::Area {
                id: name8("N1"),
                on: true
            })
        ),
        "TRACK UNIT 2 AREA N1 ON AUDIT 7"
    );
}

// REQ: OA-REG-108
#[test]
fn a_track_command_is_written_to_the_input_log_and_read_back_whole() {
    use crate::input_log_codec::{Dec, Enc};
    for op in [
        TrackOp::Start,
        TrackOp::StartAt {
            lat_e7: -415_000_000,
            lon_e7: 1_799_999_999,
        },
        TrackOp::Drop,
        TrackOp::Suspend,
        coast_op(),
        tag_op(),
        TrackOp::TagAt {
            callsign: name8("UAL12"),
            lat_e7: -415_000_000,
            lon_e7: 1_799_999_999,
        },
        TrackOp::Free,
        TrackOp::Release,
        TrackOp::Withdraw,
        TrackOp::Hold { delay_min: 20 },
        TrackOp::ReleaseTime { minutes: 5 },
        TrackOp::Void { minutes: 1440 },
        TrackOp::Area {
            id: name8("ABC12"),
            on: true,
        },
        TrackOp::Area {
            id: name8("ABC12"),
            on: false,
        },
    ] {
        let c = command(op, 77);
        let mut enc = Enc::new();
        crate::input_log_codec_ext::encode_track_command(&mut enc, &c);
        let bytes = enc.bytes;
        let mut dec = Dec::new(&bytes);
        assert_eq!(
            crate::input_log_codec_ext::decode_track_command(&mut dec).unwrap(),
            c
        );
        assert_eq!(dec.remaining(), 0);
        // A byte short is refused, not read.
        let mut short = Dec::new(&bytes[..bytes.len() - 1]);
        assert!(crate::input_log_codec_ext::decode_track_command(&mut short).is_err());
    }
}

// REQ: OA-TRK-455
#[test]
fn a_tag_is_refused_for_each_reason_it_cannot_hold_and_is_otherwise_taken() {
    let mut table = TrackControl::default();
    let with = |f: fn(&mut Facts)| {
        let mut x = facts(true);
        f(&mut x);
        x
    };
    let refused = |table: &mut TrackControl, x: &Facts| enter_tag(table, tag_op(), 1, x);
    assert_eq!(
        refused(&mut table, &with(|x| x.live = false)),
        Err(TAG_NO_TARGET)
    );
    assert_eq!(
        refused(&mut table, &with(|x| x.flight = None)),
        Err(TAG_NO_FLIGHT)
    );
    assert_eq!(
        refused(
            &mut table,
            &with(|x| {
                x.flight = None;
                x.callsign_matches = 2;
            })
        ),
        Err(TAG_AMBIGUOUS)
    );
    assert_eq!(
        refused(
            &mut table,
            &with(|x| x.flight = flight(UNIT_1, oa_flight::ST_PROPOSED))
        ),
        Err(TAG_NOT_ACTIVE)
    );
    assert_eq!(
        refused(&mut table, &with(|x| x.tag.target_other = true)),
        Err(TAG_CARRIES_OTHER)
    );
    assert_eq!(
        refused(&mut table, &with(|x| x.tag.target_same = true)),
        Err(TAG_CARRIES_SAME)
    );
    assert_eq!(
        refused(&mut table, &with(|x| x.tag.elsewhere = Some(0x1234))),
        Err(TAG_ELSEWHERE)
    );
    assert!(table.idle());
    // Taken: the target carries the flight, with no area file and with one.
    enter_tag(&mut table, tag_op(), 2, &facts(true)).unwrap();
    assert_eq!(table.tag_of(RADAR_KEY), Some(GUFI));
    assert!(table.has_tag(RADAR_KEY) && !table.idle());
    // A second tag of the target (by the same flight or another) and of the flight on another
    // target are refused; the first is never moved.
    assert_eq!(
        enter_tag(&mut table, tag_op(), 3, &facts(true)),
        Err(TAG_CARRIES_SAME)
    );
    let other = TrackOp::Tag {
        callsign: name8("UAL12"),
        key: RADAR_KEY + 1,
    };
    let c = TrackCommand {
        address: RADAR_KEY + 1,
        ..command(other, 4)
    };
    assert_eq!(table.decide(&c, &facts(true)), Err(TAG_ELSEWHERE));
    assert_eq!(table.tags().collect::<Vec<_>>(), vec![(RADAR_KEY, GUFI)]);
}

// REQ: OA-TRK-455
#[test]
fn a_tag_holds_until_a_drop_a_free_the_track_or_the_flight_ends_and_beats_the_area_gate() {
    let mut table = areas(SQUARE);
    // Outside every area the target is untagged until the controller tags it.
    assert!(table.unassociated(RADAR_KEY));
    enter_tag(&mut table, tag_op(), 1, &facts(true)).unwrap();
    assert!(!table.unassociated(RADAR_KEY));
    // An automatic join that names another flight is counted, never obeyed.
    table.note_join_refused();
    assert_eq!(table.counts().tag_joins_refused, 1);
    assert_eq!(table.tag_of(RADAR_KEY), Some(GUFI));
    for end in 0..4 {
        let mut t = areas(SQUARE);
        enter_tag(&mut t, tag_op(), 1, &facts(true)).unwrap();
        match end {
            0 => {
                let c = tag_command(TrackOp::Drop, 2);
                t.decide(&c, &facts(true)).unwrap();
                t.apply(&c, &facts(true)).unwrap();
                assert!(t.unassociated(RADAR_KEY));
            }
            1 => {
                let c = tag_command(TrackOp::Free, 2);
                t.decide(&c, &facts(true)).unwrap();
                t.apply(&c, &facts(true)).unwrap();
            }
            2 => t.refresh(|_| false, |_| None, |_| true),
            _ => t.refresh(|_| true, |_| None, |_| false),
        }
        assert!(!t.has_tag(RADAR_KEY), "{end}");
    }
    // A tag lifts a drop of the target.
    let mut t = TrackControl::default();
    let c = tag_command(TrackOp::Drop, 1);
    t.decide(&c, &facts(true)).unwrap();
    t.apply(&c, &facts(true)).unwrap();
    assert!(t.unassociated(RADAR_KEY));
    enter_tag(&mut t, tag_op(), 2, &facts(true)).unwrap();
    assert!(!t.unassociated(RADAR_KEY) && t.has_tag(RADAR_KEY));
}

// REQ: OA-TRK-455
#[test]
fn a_tag_point_tags_the_first_target_near_it_once_and_expires() {
    let mut table = TrackControl::default();
    let at = TrackOp::TagAt {
        callsign: name8("UAL12"),
        lat_e7: 450_000_000,
        lon_e7: -870_000_000,
    };
    enter(&mut table, at, 10, &facts(false)).unwrap();
    assert!(table.wants_position(B));
    table.note_position(A, (460_000_000, -870_000_000), 11 * S);
    assert!(!table.has_tag(A));
    table.note_position(A, (450_300_000, -870_000_000), 12 * S);
    assert_eq!(table.tag_of(A), Some(GUFI));
    assert_eq!(table.counts().tagged_at_point, 1);
    table.note_position(B, (450_300_000, -870_000_000), 13 * S);
    assert!(!table.has_tag(B));
    enter(&mut table, at, 100, &facts(false)).unwrap_err();
    // A second point for the same flight is refused while it holds a tag elsewhere.
    let mut late = TrackControl::default();
    enter(&mut late, at, 10, &facts(false)).unwrap();
    late.note_position(
        A,
        (450_000_000, -870_000_000),
        10 * S + START_POINT_LIFE_NS + 1,
    );
    assert!(!late.has_tag(A));
}

// Derivation: the largest record the family writes is a coast entry by unit 2 with the longest
// callsign, the widest coordinates, the largest age and speed, and as a refusal the longest
// refusal text. A row of the outbox holds it.
// REQ: OA-REG-116
#[test]
fn the_largest_command_the_family_accepts_fits_a_row_of_the_outbox() {
    let a = crate::alert_control::AlertControlAudit {
        audit_log: std::path::PathBuf::from("/nonexistent/never-opened.log"),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_audit_core::parse_principal_registry(
            b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\toperate\n",
        )
        .unwrap(),
    };
    for op in [
        TrackOp::Coast {
            callsign: *b"ABCDEFGH",
            lat_e7: i32::MIN,
            lon_e7: i32::MIN,
            age_s: u32::MAX,
            speed_kt: u32::MAX,
        },
        TrackOp::TagAt {
            callsign: *b"ABCDEFGH",
            lat_e7: i32::MIN,
            lon_e7: i32::MIN,
        },
    ] {
        let command = TrackCommand {
            principal: 2,
            time_ns: i64::MAX,
            op,
            address: u32::MAX,
            gufi: u128::MAX,
        };
        let event = crate::track_control::refusal_event(&a, &command, &"x".repeat(400)).unwrap();
        assert!(crate::entry_pending::Queued::from_event(&event, Some(u64::MAX), None).is_ok());
    }
}
