//! The table of marked emergencies (OA-CA-094, 097, 098).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::emergency_alerts::{alert_sources, standing, state_of, stated_position, unheard};
use oa_track_core::emergency::Emergency;
use std::collections::{BTreeMap, BTreeSet};

const BY: [u8; 8] = *b"SECTOR1\0";
const OTHER: [u8; 8] = *b"SECTOR2\0";
const CALL: [u8; 8] = *b"ABC101\0\0";
const SECOND: i64 = 1_000_000_000;

fn name(text: &str) -> [u8; 8] {
    let mut out = [0; 8];
    out[..text.len()].copy_from_slice(text.as_bytes());
    out
}

/// A place: `degrees` north, at `second`.
fn place(degrees: i32, second: i64) -> Position {
    Position {
        lat_e7: degrees * 10_000_000,
        lon_e7: 2,
        alt_ft: 12_000,
        r95_mm: 50_000,
        at_ns: second * SECOND,
    }
}

/// The session as the table reads it: the live tracks, the flight of each, the controller's track
/// entries and the flights that are over.
#[derive(Clone, Default)]
struct World {
    tracks: BTreeMap<u32, LiveTrack>,
    links: Vec<Link>,
    control: BTreeMap<u32, (bool, Option<u128>)>,
    closed: BTreeSet<u128>,
    failed: bool,
}

impl World {
    fn track_at(&mut self, key: u32, degrees: i32, second: i64, callsign: [u8; 8]) {
        self.tracks.insert(
            key,
            LiveTrack {
                position: place(degrees, second),
                callsign,
                unheard: 0,
                unread: false,
            },
        );
    }

    fn track(&mut self, key: u32, second: i64) {
        self.track_at(key, 1, second, [0; 8]);
    }

    fn lose(&mut self, key: u32) {
        self.tracks.remove(&key);
        self.links.retain(|l| l.key != key);
    }

    fn link_as(&mut self, key: u32, gufi: u128, callsign: [u8; 8]) {
        self.links.retain(|l| l.key != key);
        self.links.push(Link {
            key,
            gufi,
            callsign,
        });
    }

    fn link(&mut self, key: u32, gufi: u128) {
        self.link_as(key, gufi, CALL);
    }

    fn read<R>(&self, run: impl FnOnce(&Facts<'_>) -> R) -> R {
        run(&Facts {
            links: &self.links,
            track: &|key| self.tracks.get(&key).copied(),
            control: &|key| self.control.get(&key).copied().unwrap_or((false, None)),
            closed: &|gufi| self.closed.contains(&gufi),
            called: Called::default(),
            failed: self.failed,
        })
    }
}

fn mark(table: &mut EmergencyTable, w: &World, key: u32) -> Result<u32, String> {
    w.read(|facts| table.mark(key, BY, 100, facts))
}

fn follow_at(table: &mut EmergencyTable, w: &World, second: i64) {
    w.read(|facts| table.follow(second * SECOND, facts));
}

fn row(table: &EmergencyTable, id: u32) -> MarkedEmergency {
    *table.get(id).expect("held")
}

/// The mark `id` acknowledged once its line has been read: long after the last frame.
fn check(table: &mut EmergencyTable, id: u32) -> Result<(), String> {
    table.checked(&[id], 1_000_000 * SECOND)
}

fn hand(table: &mut EmergencyTable, of: impl Fn(u128, [u8; 8]) -> Handoff) {
    table.handoffs(&of, &|flight| match flight {
        9 => name("UAL101"),
        20 => name("DAL202"),
        _ => [0; 8],
    });
}

/// The passes still due of the mark `id`: flight and facility.
fn due(table: &EmergencyTable, id: u32) -> Vec<(u128, [u8; 8])> {
    table
        .due()
        .filter(|p| p.mark == id)
        .map(|p| (p.flight, p.to))
        .collect()
}

fn brief(table: &EmergencyTable, id: u32) -> String {
    brief_line(table, &row(table, id), &|_| None)
}

fn passed(table: &mut EmergencyTable, id: u32, by: [u8; 8]) -> Result<(), String> {
    table.passed(id, [0; 8], by)
}

fn one_flight(gufi: u128) -> Called {
    Called {
        flight: Some(gufi),
        ..Called::default()
    }
}

// Derivation: a mark needs no flight and no detail; a track the session ties to a flight takes its
// label; a key with no track is refused; a second mark of the same aircraft is refused with the
// first's number and changes nothing.
// REQ: OA-CA-094, OA-CA-095
#[test]
fn a_mark_needs_nothing_but_the_aircraft_and_one_aircraft_has_one() {
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    assert_eq!(mark(&mut table, &w, 7), Err(NO_SUCH_TRACK.to_owned()));
    w.track(7, 5);
    let id = mark(&mut table, &w, 7).unwrap();
    assert_eq!(id, 1);
    let held = row(&table, id);
    assert_eq!(
        (held.on, held.flight, held.address),
        (Some(7), None, Some(7))
    );
    assert_eq!((held.marked_by, held.marked_ns), (BY, 100));
    assert_eq!(held.position, place(1, 5));
    assert_eq!(
        (held.nature, held.wishes, held.fuel, held.persons),
        (None, None, None, None)
    );
    let before = table.clone();
    assert_eq!(mark(&mut table, &w, 7), Err(format!("{ALREADY_MARKED} E1")));
    assert_eq!(table, before);
    w.track(8, 5);
    w.link(8, 11);
    let linked = mark(&mut table, &w, 8).unwrap();
    assert_eq!(
        (row(&table, linked).flight, row(&table, linked).callsign),
        (Some(11), CALL)
    );
    // A radar handle has no address.
    w.track(RADAR_KEY_BASE + 3, 5);
    let radar = mark(&mut table, &w, RADAR_KEY_BASE + 3).unwrap();
    assert_eq!(row(&table, radar).address, None);
}

// Derivation: 32 marks are held; the 33rd is refused by name and every older one is as it was; one
// ended makes room, and its number is not given again.
// REQ: OA-CA-095
#[test]
fn a_full_table_refuses_the_next_mark_and_drops_none() {
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    let max = u32::try_from(MAX_EMERGENCIES).unwrap();
    for key in 1..=max + 1 {
        w.track(key, 1);
    }
    for key in 1..=max {
        assert_eq!(mark(&mut table, &w, key), Ok(key));
    }
    let before = table.clone();
    assert_eq!(mark(&mut table, &w, max + 1), Err(FULL.to_owned()));
    assert_eq!(table, before);
    table.end(3, Some(3), None).unwrap();
    assert_eq!(mark(&mut table, &w, max + 1), Ok(max + 1));
    assert_eq!(table.rows().len(), MAX_EMERGENCIES);
}

// Derivation: each detail is stated alone, in any order, with its time and position; a new value
// replaces the old and leaves the others; each can be set back to not obtained; a value out of
// range or a text outside the set changes nothing.
// REQ: OA-CA-098
#[test]
fn details_are_stated_one_at_a_time_replaced_and_set_back() {
    let mut w = World::default();
    w.track(7, 5);
    let mut table = EmergencyTable::default();
    let id = mark(&mut table, &w, 7).unwrap();
    let text = |t: &str| DetailText::new(t.as_bytes()).unwrap();
    table.state(id, Detail::Persons(3), BY, 200).unwrap();
    table
        .state(id, Detail::Nature(text("ENGINE FIRE")), OTHER, 300)
        .unwrap();
    table.state(id, Detail::FuelMinutes(45), BY, 400).unwrap();
    table
        .state(id, Detail::Wishes(text("LAND ORD RWY 4L/22R.")), BY, 500)
        .unwrap();
    table
        .state(id, Detail::Type(TypeName::new(b"B738").unwrap()), BY, 550)
        .unwrap();
    table
        .state(id, Detail::FuelMinutes(30), OTHER, 600)
        .unwrap();
    let held = row(&table, id);
    assert_eq!(
        held.fuel,
        Some(Stated {
            value: 30,
            at_ns: 600,
            by: OTHER
        })
    );
    assert_eq!(
        held.persons,
        Some(Stated {
            value: 3,
            at_ns: 200,
            by: BY
        })
    );
    assert_eq!(held.nature.map(|n| n.value.as_str().len()), Some(11));
    assert_eq!(held.wishes.map(|n| n.at_ns), Some(500));
    assert_eq!(
        held.aircraft_type.map(|t| t.value.as_str().to_owned()),
        Some("B738".to_owned())
    );
    for (detail, refusal) in [
        (Detail::FuelMinutes(MAX_FUEL_MINUTES + 1), BAD_FUEL),
        (Detail::Persons(MAX_PERSONS + 1), BAD_PERSONS),
    ] {
        assert_eq!(table.state(id, detail, BY, 700), Err(refusal));
    }
    assert_eq!(
        table.state(id + 1, Detail::Persons(1), BY, 700),
        Err(NO_SUCH_EMERGENCY)
    );
    assert_eq!(row(&table, id), held);
    for bad in ["", "fire", "A\tB", "A!", &"A".repeat(DETAIL_TEXT_MAX + 1)] {
        assert_eq!(DetailText::new(bad.as_bytes()), None, "{bad:?}");
    }
    for bad in ["", "B", "b738", "B7389", "B 7"] {
        assert_eq!(TypeName::new(bad.as_bytes()), None, "{bad:?}");
    }
    assert!(DetailText::new(&[b'A'; DETAIL_TEXT_MAX]).is_some());
    for field in DetailField::ALL {
        table.clear(id, field).unwrap();
    }
    let cleared = row(&table, id);
    assert_eq!(
        (
            cleared.nature,
            cleared.wishes,
            cleared.fuel,
            cleared.persons,
            cleared.aircraft_type
        ),
        (None, None, None, None, None)
    );
}

// Derivation: the data block of a marked aircraft changes its flight, loses it to a drop, to
// another track or to the flight's end, or is only late. The mark stays on the aircraft through
// each; a change or a drop is told until checked, with the label the aircraft had; a late message
// says nothing.
// REQ: OA-CA-097
#[test]
fn a_changed_or_dropped_label_is_told_and_the_mark_stays_on_the_aircraft() {
    let mut w = World::default();
    w.track(1, 1);
    w.track(2, 1);
    let mut table = EmergencyTable::default();
    let id = mark(&mut table, &w, 1).unwrap();
    // A track with no flight gains one: nothing was labelled, nothing is told.
    w.link(1, 9);
    follow_at(&mut table, &w, 2);
    assert_eq!(
        (row(&table, id).flight, row(&table, id).was),
        (Some(9), None)
    );
    // The flight message is late: the label stands.
    w.links.clear();
    follow_at(&mut table, &w, 3);
    assert_eq!(row(&table, id).flight, Some(9));
    assert_eq!(row(&table, id).notice(), None);
    assert_eq!(check(&mut table, id), Err(NOTHING_TO_CHECK.to_owned()));
    // The same callsign refiled says nothing.
    w.link(1, 19);
    follow_at(&mut table, &w, 4);
    assert_eq!(
        (row(&table, id).flight, row(&table, id).was),
        (Some(19), None)
    );
    // Another flight's data on the aircraft.
    w.link_as(1, 20, name("DAL202"));
    follow_at(&mut table, &w, 5);
    assert_eq!(row(&table, id).on, Some(1));
    assert_eq!(
        row(&table, id).notice().as_deref(),
        Some("E1 NOW DAL202, WAS ABC101: CHECK AIRCRAFT")
    );
    check(&mut table, id).unwrap();
    assert_eq!(row(&table, id).notice(), None);
    // Each way of losing the flight.
    type Lose = fn(&mut World);
    let ways: [Lose; 4] = [
        |w| {
            w.control.insert(1, (true, None));
        },
        |w| {
            w.control.insert(1, (false, Some(77)));
        },
        |w| w.link_as(2, 20, name("DAL202")),
        |w| {
            w.closed.insert(20);
        },
    ];
    for lose in ways {
        let (mut w, mut table) = (w.clone(), table.clone());
        w.links.clear();
        lose(&mut w);
        follow_at(&mut table, &w, 6);
        let held = row(&table, id);
        assert_eq!((held.on, held.flight), (Some(1), None));
        assert_eq!(
            held.notice().as_deref(),
            Some("E1 NOW NO FLIGHT, WAS DAL202: CHECK AIRCRAFT")
        );
        // Another plan of the same callsign: never a name against itself.
        w.control.clear();
        w.links.clear();
        w.link_as(1, 21, name("DAL202"));
        follow_at(&mut table, &w, 7);
        assert_eq!(
            row(&table, id).notice().as_deref(),
            Some("E1 NOW DAL202 AGAIN: CHECK AIRCRAFT")
        );
    }
}

// Derivation: a label that changes and changes back before it is checked. The flight is the first
// again and the controller is told it against the one in between, never that there is none.
// REQ: OA-CA-097
#[test]
fn a_label_that_changes_back_is_told_against_the_one_in_between() {
    let (mut w, mut table) = (World::default(), EmergencyTable::default());
    w.track_at(1, 1, 1, name("UAL101"));
    w.link_as(1, 10, name("UAL101"));
    let id = mark(&mut table, &w, 1).unwrap();
    for (second, gufi, callsign, told) in [
        (2, 20, "DAL202", "E1 NOW DAL202, WAS UAL101: CHECK AIRCRAFT"),
        (3, 10, "UAL101", "E1 NOW UAL101, WAS DAL202: CHECK AIRCRAFT"),
    ] {
        w.link_as(1, gufi, name(callsign));
        follow_at(&mut table, &w, second);
        assert_eq!(row(&table, id).notice().as_deref(), Some(told));
    }
}

// Derivation: a track dies. The mark keeps its place with no track, and goes back by itself only
// to the one live track that has its address or its flight, within reach of where it was, calling
// itself nothing else: not a key used again far away, not one of two that fit, not an address and
// a flight on two tracks. It says when.
// REQ: OA-CA-097
#[test]
fn a_mark_with_no_track_goes_back_only_to_the_one_track_that_fits() {
    let mut w = World::default();
    w.track_at(7, 1, 1, CALL);
    w.link(7, 9);
    let mut table = EmergencyTable::default();
    let id = mark(&mut table, &w, 7).unwrap();
    w.lose(7);
    follow_at(&mut table, &w, 2);
    let lost = row(&table, id);
    assert_eq!((lost.on, lost.possible), (None, 0));
    assert_eq!(lost.position, place(1, 1));
    // The key again, too far to be it.
    w.track_at(7, 3, 3, [0; 8]);
    follow_at(&mut table, &w, 3);
    assert_eq!((row(&table, id).on, row(&table, id).possible), (None, 1));
    // Within reach but calling itself another.
    w.track_at(7, 1, 4, name("XYZ1"));
    follow_at(&mut table, &w, 4);
    assert_eq!((row(&table, id).on, row(&table, id).possible), (None, 1));
    // The address on one track and the flight on another: neither.
    w.track_at(7, 1, 5, [0; 8]);
    w.track_at(8, 1, 5, [0; 8]);
    w.link(8, 9);
    follow_at(&mut table, &w, 5);
    assert_eq!((row(&table, id).on, row(&table, id).possible), (None, 2));
    // The flight's track alone, which says the aircraft's callsign.
    w.lose(7);
    w.track_at(8, 1, 6, CALL);
    follow_at(&mut table, &w, 6);
    let found = row(&table, id);
    assert_eq!(
        (found.on, found.address, found.found_ns, found.possible),
        (Some(8), Some(8), Some(6 * SECOND), 0)
    );
    check(&mut table, id).unwrap();
    // The address alone, near where it was.
    w.lose(8);
    w.track_at(8, 1, 7, [0; 8]);
    follow_at(&mut table, &w, 7);
    assert_eq!(row(&table, id).on, Some(8), "the same frame: still live");
    w.lose(8);
    follow_at(&mut table, &w, 8);
    w.track_at(8, 1, 9, CALL);
    follow_at(&mut table, &w, 9);
    assert_eq!(
        (row(&table, id).on, row(&table, id).found_ns),
        (Some(8), Some(9 * SECOND))
    );
}

// Derivation: the aircraft said ABC101 and its track is lost. A track of its address that says
// nothing is not said to be it: the mark is on none, the list says which it may be and that it
// waits, and it does so until the aircraft was last seen five minutes ago. A controller moves it at
// once. ABC101 said in that time takes it on, after it no more, and another callsign never does.
// REQ: OA-CA-097
#[test]
fn a_silent_track_does_not_take_a_mark_whose_aircraft_had_said_its_callsign() {
    let limit = FOUND_WITHIN_NS / SECOND;
    for (then, at, goes) in [
        (CALL, 40, true),
        (CALL, limit, true),
        (CALL, limit + 1, false),
        (name("XYZ1"), 40, false),
    ] {
        let mut w = World::default();
        let mut table = EmergencyTable::default();
        w.track_at(7, 1, 1, CALL);
        w.link(7, 9);
        let id = mark(&mut table, &w, 7).unwrap();
        w.lose(7);
        follow_at(&mut table, &w, 2);
        for second in 3..at {
            w.track(7, second);
            w.link(7, 9);
            follow_at(&mut table, &w, second);
            let held = row(&table, id);
            assert_eq!((held.on, held.may_be), (None, Some(7)), "at {second}");
            assert!(held.waits, "at {second}");
        }
        assert!(list_page(table.rows(), 1).contains(" E1 ABC101 NO TRACK, WAITS FOR REPORT;"));
        assert!(brief(&table, id).contains("; MAY BE 000007, WAITS FOR REPORT"));
        let mut by_hand = table.clone();
        w.read(|facts| by_hand.move_to(id, 7, facts)).unwrap();
        assert_eq!(
            (row(&by_hand, id).on, row(&by_hand, id).waits),
            (Some(7), false)
        );
        w.track_at(7, 1, at, then);
        follow_at(&mut table, &w, at);
        let held = row(&table, id);
        assert_eq!(held.on, goes.then_some(7), "{then:?} at {at}");
        assert_eq!((held.may_be, held.waits), ((!goes).then_some(7), false));
    }
}

// Derivation: an aircraft that never said a callsign. Its flight's callsign, said by the track
// that comes back, is what tells; until one says it the mark waits. With no flight nothing tells:
// the mark is never on the track by itself and does not say it waits, whatever the track says. A
// mark of a flight that never had a track is where a controller tags the flight, though the
// aircraft there says nothing; one that has lost its track is not, and a tie made by the flight
// data alone is no tag.
// REQ: OA-CA-097
#[test]
fn an_aircraft_that_never_said_a_callsign_is_found_by_its_flights_or_not_at_all() {
    let quiet = [0; 8];
    for (had_track, flight, tagged, says, (goes, waits)) in [
        (true, true, false, CALL, (true, false)),
        (true, true, false, quiet, (false, true)),
        (true, true, false, name("XYZ1"), (false, false)),
        (true, true, true, quiet, (false, true)),
        (true, false, false, quiet, (false, false)),
        (true, false, false, CALL, (false, false)),
        (false, true, true, quiet, (true, false)),
        (false, true, true, name("XYZ1"), (false, false)),
        (false, true, false, quiet, (false, true)),
        (false, true, false, CALL, (true, false)),
    ] {
        let what = format!("{had_track} {flight} {tagged} {says:?}");
        let mut w = World::default();
        let mut table = EmergencyTable::default();
        let id = if had_track {
            w.track(7, 1);
            if flight {
                w.link(7, 9);
            }
            let id = mark(&mut table, &w, 7).unwrap();
            w.lose(7);
            id
        } else {
            of(&w, &mut table, CALL, one_flight(9)).unwrap()
        };
        follow_at(&mut table, &w, 2);
        w.track_at(7, 1, 3, says);
        if flight {
            w.link(7, 9);
        }
        if tagged {
            w.control.insert(7, (false, Some(9)));
        }
        follow_at(&mut table, &w, 3);
        let held = row(&table, id);
        assert_eq!((held.on, held.waits), (goes.then_some(7), waits), "{what}");
        assert_eq!(held.may_be, (!goes).then_some(7), "{what}");
    }
}

// Derivation: the mark's flight is tied to a track whose newest report the clock gate held, so what
// it calls itself is not known. The mark stays where it is and the list and the briefing say what
// it waits for. The next report is read: another callsign keeps it off, its own takes it on. A
// track too far away is not waited for, and a controller puts the mark on it without waiting.
// REQ: OA-CA-097
#[test]
fn a_mark_waits_for_the_next_report_of_a_track_whose_last_was_not_read() {
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    let id = of(&w, &mut table, CALL, one_flight(9)).unwrap();
    let unread = |w: &mut World, second: i64, unread: bool, callsign: [u8; 8]| {
        w.track_at(7, 1, second, callsign);
        w.tracks.get_mut(&7).unwrap().unread = unread;
    };
    unread(&mut w, 2, true, [0; 8]);
    w.link(7, 9);
    for second in 2..4 {
        follow_at(&mut table, &w, second);
        let held = row(&table, id);
        assert_eq!((held.on, held.may_be, held.waits), (None, Some(7), true));
        assert_eq!(held.notice(), None);
        assert!(list_page(table.rows(), 1).contains(" E1 ABC101 NO TRACK, WAITS FOR REPORT;"));
        assert!(brief(&table, id).contains("; MAY BE 000007, WAITS FOR REPORT"));
    }
    let mut by_hand = table.clone();
    unread(&mut w, 4, false, name("XYZ1"));
    follow_at(&mut table, &w, 4);
    let held = row(&table, id);
    assert_eq!((held.on, held.may_be, held.waits), (None, Some(7), false));
    assert!(!brief(&table, id).contains("WAITS"));
    unread(&mut w, 5, false, CALL);
    follow_at(&mut table, &w, 5);
    let held = row(&table, id);
    assert_eq!((held.on, held.waits), (Some(7), false));

    unread(&mut w, 6, true, [0; 8]);
    w.read(|facts| by_hand.move_to(id, 7, facts)).unwrap();
    assert!(!row(&by_hand, id).waits);
    follow_at(&mut by_hand, &w, 6);
    let held = row(&by_hand, id);
    assert_eq!((held.on, held.waits, held.found_ns), (Some(7), false, None));
    // Lost, and the key is used again 10 degrees away: no report of it will take the mark.
    w.lose(7);
    follow_at(&mut by_hand, &w, 7);
    w.track_at(7, 11, 8, [0; 8]);
    w.tracks.get_mut(&7).unwrap().unread = true;
    follow_at(&mut by_hand, &w, 8);
    let held = row(&by_hand, id);
    assert_eq!((held.on, held.may_be, held.waits), (None, Some(7), false));
}

// Derivation: a track whose reports are never read. The list says WAITS FOR REPORT for five
// minutes from the first frame of it, then only which track it may be; the mark is not on it
// before or after. A report read in between begins the time again.
// REQ: OA-CA-097
#[test]
fn a_mark_is_said_to_wait_no_longer_than_five_minutes() {
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    let id = of(&w, &mut table, CALL, one_flight(9)).unwrap();
    w.link(7, 9);
    for second in 10..=700 {
        let read = second == 350;
        w.track_at(7, 1, second, if read { name("XYZ1") } else { [0; 8] });
        w.tracks.get_mut(&7).unwrap().unread = !read;
        follow_at(&mut table, &w, second);
        let held = row(&table, id);
        let waits = second < 310 || (351..651).contains(&second);
        assert_eq!((held.on, held.may_be), (None, Some(7)), "{second}");
        assert_eq!(held.waits, waits, "{second}");
        assert!(brief(&table, id).contains("; MAY BE "), "{second}");
        // Marked on no track, it came off none: the status says the wait only of one that did.
        assert_eq!(held.notice(), None, "{second}");
    }
}

// Derivation: two marks with no track that one track would fit take it neither; a track that has
// a mark is taken by no other.
// REQ: OA-CA-097
#[test]
fn one_track_is_found_by_no_two_marks() {
    let mut w = World::default();
    w.track_at(1, 1, 1, CALL);
    w.track_at(2, 1, 1, CALL);
    w.link(1, 9);
    w.link(2, 9);
    let mut table = EmergencyTable::default();
    let a = mark(&mut table, &w, 1).unwrap();
    let b = mark(&mut table, &w, 2).unwrap();
    w.lose(1);
    w.lose(2);
    follow_at(&mut table, &w, 2);
    w.track_at(3, 1, 3, CALL);
    w.link(3, 9);
    follow_at(&mut table, &w, 3);
    assert_eq!((row(&table, a).on, row(&table, b).on), (None, None));
    let c = mark(&mut table, &w, 3).unwrap();
    follow_at(&mut table, &w, 4);
    assert_eq!(table.on(3).map(|r| r.id), Some(c));
}

// Derivation: a held track with no flight tied to it, as when the picture is withheld or raw,
// gives the mark its place and the code it states and changes nothing of its label.
// REQ: OA-CA-097
#[test]
fn a_held_track_with_no_flight_gives_the_mark_its_place_and_keeps_its_label() {
    let mut w = World::default();
    w.track_at(7, 1, 1, CALL);
    w.link(7, 9);
    let mut table = EmergencyTable::default();
    let id = mark(&mut table, &w, 7).unwrap();
    w.links.clear();
    w.tracks.insert(
        7,
        LiveTrack {
            position: place(2, 5),
            callsign: [0; 8],
            unheard: 0o7600,
            unread: false,
        },
    );
    follow_at(&mut table, &w, 5);
    let held = row(&table, id);
    assert_eq!(
        (held.on, held.position, held.unheard),
        (Some(7), place(2, 5), 0o7600)
    );
    assert_eq!(
        (held.callsign, held.flight, held.was, held.off_ns),
        (CALL, Some(9), None, None)
    );
}

// Derivation: a mark is on a track only while the tracker holds it, whatever its key: an address,
// an anonymous one or a radar handle. Coming off is told until it is acknowledged or the mark is on
// a track again; several that came off are told in one line with their count, and an entry
// acknowledges those it names. What it may be is worked out each frame and gone when no track is held.
// REQ: OA-CA-097
#[test]
fn a_mark_comes_off_a_track_the_tracker_lets_go_and_that_is_told() {
    let keys = [7, (1 << 24) | 8, RADAR_KEY_BASE + 9];
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    for key in keys {
        w.track(key, 1);
        mark(&mut table, &w, key).unwrap();
    }
    // The first says its callsign.
    w.track_at(keys[0], 1, 1, CALL);
    follow_at(&mut table, &w, 1);
    let mut line = String::new();
    w.tracks.remove(&keys[0]);
    follow_at(&mut table, &w, 2);
    assert_eq!(
        table.write_off_tracks(&mut line),
        None,
        "one has its own line"
    );
    let clock = crate::relief_brief::clock(2 * SECOND);
    assert_eq!(
        row(&table, 1).notice(),
        Some(format!("E1 OFF TRACK {clock}: FIND AIRCRAFT"))
    );
    w.tracks.clear();
    follow_at(&mut table, &w, 3);
    assert!(table.rows().iter().all(|r| r.on.is_none()));
    assert_eq!(table.write_off_tracks(&mut line), Some(1));
    assert_eq!(line, "3 OFF TRACK E1 E2 E3: FIND AIRCRAFT");
    // One is back: it is told as found, the other two still as off.
    w.track_at(keys[0], 1, 4, CALL);
    follow_at(&mut table, &w, 4);
    assert_eq!((row(&table, 1).on, row(&table, 1).off_ns), (Some(7), None));
    assert_eq!(
        row(&table, 1).notice().as_deref(),
        Some("E1 ABC101 FOUND AGAIN: CHECK AIRCRAFT")
    );
    // A track that may be the second one: named while it is held and no longer.
    w.track(keys[1], 5);
    follow_at(&mut table, &w, 5);
    assert_eq!(
        (row(&table, 2).may_be, row(&table, 2).possible),
        (Some(keys[1]), 1)
    );
    w.tracks.remove(&keys[1]);
    follow_at(&mut table, &w, 6);
    assert_eq!((row(&table, 2).may_be, row(&table, 2).possible), (None, 0));
    check(&mut table, 3).unwrap();
    // The one named, and no other.
    assert_eq!(
        table
            .rows()
            .iter()
            .map(|r| r.off_ns.is_some())
            .collect::<Vec<_>>(),
        [false, true, false]
    );
    assert_eq!(check(&mut table, 3), Err(NOTHING_TO_CHECK.to_owned()));
}

// Derivation: a mark goes back by itself under five minutes after it was last seen and not at
// five; never by an anonymous address or a radar handle, though the track says the aircraft's
// callsign: the list then names it as what it may be; and it is told until checked.
// REQ: OA-CA-097
#[test]
fn a_mark_goes_back_by_itself_only_in_time_and_by_an_icao_address_or_its_flight() {
    let limit = FOUND_WITHIN_NS / SECOND;
    for (key, later, found) in [
        (7, limit, true),
        (7, limit + 1, false),
        ((1 << 24) | 7, 2, false),
        (RADAR_KEY_BASE + 7, 2, false),
    ] {
        let mut w = World::default();
        w.track_at(key, 1, 1, CALL);
        let mut table = EmergencyTable::default();
        let id = mark(&mut table, &w, key).unwrap();
        w.lose(key);
        follow_at(&mut table, &w, 2);
        w.track_at(key, 1, later, CALL);
        follow_at(&mut table, &w, later);
        let held = row(&table, id);
        assert_eq!(held.on, found.then_some(key), "{key:#x} {later}");
        assert_eq!(held.may_be, (!found).then_some(key));
        if !found {
            assert!(brief(&table, id).contains(&format!("; MAY BE {key:06X}")));
            let named = brief_line(&table, &held, &|_| Some(name("DAL202")));
            assert!(named.contains("; MAY BE DAL202"), "{named}");
        }
        assert_eq!(
            (held.found_ns.is_some(), held.off_ns.is_some()),
            (found, !found)
        );
        if found {
            assert!(held
                .notice()
                .unwrap()
                .ends_with("FOUND AGAIN: CHECK AIRCRAFT"));
            check(&mut table, id).unwrap();
            assert_eq!(row(&table, id).notice(), None);
        }
    }
}

// Derivation: a pilot is marked by the name he gives. With one flight of the name the mark is
// that flight's; with none it holds the name, says there is no flight plan, and no track takes it
// by itself. A flight's mark goes on the first track the flight is tied to that says its callsign,
// however far and however late, and says ON TRACK; while that says nothing the mark waits.
// REQ: OA-CA-095, OA-CA-097
#[test]
fn a_pilot_on_no_track_is_marked_by_his_name_with_a_flight_plan_or_none() {
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    let id = of(&w, &mut table, CALL, one_flight(9)).unwrap();
    assert_eq!(
        of(&w, &mut table, CALL, one_flight(9)),
        Err(format!("{ALREADY_MARKED} E{id}"))
    );
    let typed = of(&w, &mut table, name("N42X"), Called::default()).unwrap();
    assert_eq!(
        of(&w, &mut table, name("N42X"), Called::default()),
        Err(NAME_MARKED_NO_PLAN.replace("{id}", "2"))
    );
    assert!(brief(&table, typed).contains("NO FLIGHT PLAN; NO TRACK, POSITION NOT KNOWN"));
    assert!(list_page(table.rows(), 1).contains(" E2 N42X NO FLIGHT PLAN, NO TRACK;"));
    let held = row(&table, id);
    assert_eq!((held.on, held.key, held.position.known()), (None, 0, false));
    assert!(brief(&table, id).contains("NO TRACK, POSITION NOT KNOWN"));
    w.track_at(8, 1, 2, name("N42X"));
    follow_at(&mut table, &w, 2);
    assert_eq!((row(&table, id).on, row(&table, typed).on), (None, None));
    w.track_at(7, 60, 4_000, [0; 8]);
    w.link(7, 9);
    follow_at(&mut table, &w, 4_000);
    let silent = row(&table, id);
    assert_eq!(
        (silent.on, silent.may_be, silent.waits),
        (None, Some(7), true)
    );
    w.track_at(7, 60, 4_001, CALL);
    follow_at(&mut table, &w, 4_001);
    let found = row(&table, id);
    assert_eq!((found.on, found.found_ns), (Some(7), Some(4_001 * SECOND)));
    assert_eq!(
        found.notice().as_deref(),
        Some("E1 ABC101 ON TRACK: CHECK AIRCRAFT")
    );
    // The controller puts the typed name on a track that says nothing: the name stands.
    w.track_at(9, 1, 4_001, [0; 8]);
    w.read(|facts| table.move_to(typed, 9, facts)).unwrap();
    assert_eq!(
        (row(&table, typed).on, row(&table, typed).callsign),
        (Some(9), name("N42X"))
    );
}

fn of(w: &World, table: &mut EmergencyTable, name: [u8; 8], called: Called) -> Result<u32, String> {
    w.read(|facts| {
        let facts = Facts { called, ..*facts };
        table.mark_flight(name, BY, 100, &facts)
    })
}

// Derivation: two flights of one name are told apart by their plan numbers. Without one, or with
// one that fits none, the emergency is marked all the same, tied to neither and saying so; the
// entry again with a plan number ties that mark and makes no second.
// REQ: OA-CA-095
#[test]
fn two_flights_of_one_name_are_told_apart_by_their_plan_numbers() {
    let plan = |text: &str| {
        let mut out = [0; 12];
        out[..text.len()].copy_from_slice(text.as_bytes());
        out
    };
    let two = [(8, plan("B2")), (9, plan("A1"))];
    let none = plan("");
    let said = |gufi, number| Called {
        plan: plan(number),
        ..one_flight(gufi)
    };
    let unsaid = |plans| Called {
        plans,
        ..Called::default()
    };
    assert_eq!(flight_called(&none, &[]), unsaid(0));
    assert_eq!(flight_called(&none, &two[..1]), said(8, "B2"));
    assert_eq!(flight_called(&plan("a1"), &two), said(9, "A1"));
    assert_eq!(flight_called(&none, &two), unsaid(2));
    assert_eq!(flight_called(&plan("C3"), &two), unsaid(2));
    assert_eq!(flight_called(&plan("C3"), &two[..1]), unsaid(1));
    let alike = [(8, plan("A1")), (9, plan("A1"))];
    assert_eq!(flight_called(&plan("A1"), &alike), unsaid(2));

    let w = World::default();
    let mut table = EmergencyTable::default();
    let id = of(&w, &mut table, CALL, unsaid(2)).unwrap();
    assert_eq!(
        row(&table, id).notice(),
        Some(format!("E{id} ABC101 2 FLIGHT PLANS: WHICH?"))
    );
    assert!(brief(&table, id).contains("; 2 FLIGHT PLANS: WHICH?; NO TRACK"));
    assert!(list_page(table.rows(), 1).contains(" E1 ABC101 2 FLIGHT PLANS: WHICH? NO TRACK;"));
    assert_eq!(of(&w, &mut table, CALL, one_flight(9)), Ok(id));
    assert_eq!(table.rows().len(), 1);
    assert_eq!(
        (row(&table, id).flight, row(&table, id).plans),
        (Some(9), 0)
    );
    // The other pilot of the name, without a plan number: a mark of its own.
    let other = of(&w, &mut table, CALL, unsaid(2)).unwrap();
    assert_eq!(
        row(&table, other).notice(),
        Some(format!("E{other} SAME NAME AS E{id}: CHECK AIRCRAFT"))
    );
}

// Derivation: two pilots of one name declare, and neither entry has a plan number. The second is told
// which mark has the name and the two ways to mark him, and both ways do: his track by its key, or
// the first mark tied by its plan number and the name again. A name of no flight has the first way
// alone. A repeat that says which flight it is stays the refusal of a second mark of one aircraft.
// REQ: OA-CA-095
#[test]
fn a_second_pilot_of_one_name_is_told_how_he_is_marked() {
    let two = Called {
        plans: 2,
        ..Called::default()
    };
    let mut w = World::default();
    w.track_at(7, 1, 1, CALL);
    let mut table = EmergencyTable::default();
    assert_eq!(of(&w, &mut table, CALL, two), Ok(1));
    let told = of(&w, &mut table, CALL, two).unwrap_err();
    assert_eq!(
        told,
        "EMERGENCY refused: E1 has that name; SELECT the other and enter EMERGENCY, \
         or add E1's plan number first"
    );
    assert_eq!(table.rows().len(), 1);
    let mut by_key = table.clone();
    assert_eq!(mark(&mut by_key, &w, 7), Ok(2));
    assert_eq!((row(&by_key, 1).on, row(&by_key, 2).on), (None, Some(7)));
    assert_eq!(of(&w, &mut table, CALL, one_flight(9)), Ok(1));
    assert_eq!(of(&w, &mut table, CALL, two), Ok(2));
    assert_eq!(
        (row(&table, 1).flight, row(&table, 2).flight),
        (Some(9), None)
    );
    assert_eq!(
        of(&w, &mut table, CALL, one_flight(9)),
        Err(format!("{ALREADY_MARKED} E1"))
    );

    let other = name("N42X");
    assert_eq!(of(&w, &mut table, other, Called::default()), Ok(3));
    assert_eq!(
        of(&w, &mut table, other, Called::default()).unwrap_err(),
        "EMERGENCY refused: E3 has that name and no flight plan; for another aircraft \
         SELECT it and enter EMERGENCY"
    );
    w.track_at(8, 1, 1, other);
    assert_eq!(mark(&mut table, &w, 8), Ok(4));
}

// Derivation: one emergency is marked twice, the flight first and then its track, before the two
// are known to be one. Once the flight is tied there, both say so; neither is merged or removed.
// REQ: OA-CA-097
#[test]
fn one_aircraft_marked_as_a_flight_and_as_a_track_says_so_on_both() {
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    let a = w
        .read(|facts| {
            let facts = Facts {
                called: one_flight(9),
                ..*facts
            };
            table.mark_flight(CALL, BY, 100, &facts)
        })
        .unwrap();
    w.track(7, 1);
    let b = mark(&mut table, &w, 7).unwrap();
    assert_eq!(row(&table, a).shares, None);
    w.link(7, 9);
    follow_at(&mut table, &w, 2);
    assert_eq!(table.rows().len(), 2);
    for (id, other) in [(a, b), (b, a)] {
        assert_eq!(
            row(&table, id).notice(),
            Some(format!("E{id} SAME AS E{other}: CHECK AIRCRAFT"))
        );
    }
    assert_eq!((row(&table, a).on, row(&table, b).on), (None, Some(7)));
}

// Derivation: an entry about a key the tracker does not hold is refused as no track, or, with the
// tracker failed, with what to enter instead.
// REQ: OA-CA-095
#[test]
fn a_key_the_tracker_does_not_hold_is_refused_with_what_is_true() {
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    assert_eq!(mark(&mut table, &w, 7), Err(NO_SUCH_TRACK.to_owned()));
    w.failed = true;
    assert_eq!(mark(&mut table, &w, 7), Err(TRACKER_FAILED.to_owned()));
    w.track(7, 1);
    assert_eq!(mark(&mut table, &w, 7), Ok(1), "held, so marked");
    assert_eq!(
        w.read(|facts| table.move_to(1, 8, facts)),
        Err(TRACKER_FAILED.to_owned())
    );
}

// Derivation: the flight is handed to another facility and the mark is then retagged, or moved, to
// a second flight handed to another. The first pass stays due under its own flight's name, the
// second gets its own, and each is said by the callsign where both are due.
// REQ: OA-CA-099
#[test]
fn a_retag_takes_away_no_pass_that_is_still_due() {
    let (zkc, zid) = (name("ZKC"), name("ZID"));
    let of = move |flight, _| {
        let to = if flight == 9 { zkc } else { zid };
        Handoff::Away { to, sender: BY }
    };
    for moved in [false, true] {
        let mut w = World::default();
        w.track(1, 1);
        w.link_as(1, 9, name("UAL101"));
        w.track_at(2, 2, 1, name("DAL202"));
        let mut table = EmergencyTable::default();
        let id = mark(&mut table, &w, 1).unwrap();
        hand(&mut table, of);
        if moved {
            w.link_as(2, 20, name("DAL202"));
            w.read(|facts| table.move_to(id, 2, facts)).unwrap();
        } else {
            w.link_as(1, 20, name("DAL202"));
        }
        follow_at(&mut table, &w, 2);
        hand(&mut table, of);
        assert_eq!(due(&table, id), [(9, zkc), (20, zid)], "moved {moved}");
        assert!(brief(&table, id).contains("; UAL101 NOT PASSED TO ZKC"));
        assert!(brief(&table, id).contains("; DAL202 NOT PASSED TO ZID"));
        assert_eq!(
            passed(&mut table, id, BY),
            Err(format!(
                "EMERGENCY_PASSED refused: more than one flight of E{id} is to be passed; add the callsign: UAL101 or DAL202"
            ))
        );
        table.passed(id, name("UAL101"), BY).unwrap();
        hand(&mut table, of);
        assert_eq!(due(&table, id), [(20, zid)]);
        passed(&mut table, id, BY).unwrap();
        hand(&mut table, of);
        assert_eq!(due(&table, id), []);
    }
}

// Derivation: with every place for a voice pass taken by one still due, another is told and said
// to be unlisted, and takes a place once one is passed.
// REQ: OA-CA-099
#[test]
fn a_pass_the_full_table_cannot_hold_is_still_told() {
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    for key in 1..=u32::try_from(MAX_PASSES).unwrap() {
        w.track(key, 1);
        w.link(key, u128::from(key) + 100);
        mark(&mut table, &w, key).unwrap();
    }
    let away = |_, _| Handoff::Away {
        to: name("ZKC"),
        sender: BY,
    };
    hand(&mut table, away);
    assert_eq!(table.due().count(), MAX_PASSES);
    w.link(1, 500);
    follow_at(&mut table, &w, 2);
    hand(&mut table, away);
    let last = *table.due().last().unwrap();
    assert_eq!((table.due().count(), last.flight), (MAX_PASSES + 1, 500));
    assert!(table.is_unheld(&last));
    table.passed(2, [0; 8], BY).unwrap();
    hand(&mut table, away);
    // What was said of the second mark's flight is kept, and takes no place.
    let last = *table.due().last().unwrap();
    assert_eq!((table.due().count(), last.flight), (MAX_PASSES, 500));
    assert!(!table.is_unheld(&last));
}

// Derivation: an acknowledgement clears only what could have been read: the marks it names, and
// none where a line of one came up under two seconds before. A mark that comes off with a change
// of label still up says both in one line.
// REQ: OA-CA-097
#[test]
fn an_acknowledgement_clears_only_what_could_have_been_read() {
    let mut w = World::default();
    w.track(1, 1);
    w.track(2, 1);
    w.link_as(1, 9, name("UAL101"));
    let mut table = EmergencyTable::default();
    let a = mark(&mut table, &w, 1).unwrap();
    let b = mark(&mut table, &w, 2).unwrap();
    w.link_as(1, 20, name("DAL202"));
    follow_at(&mut table, &w, 10);
    let soon = 12 * SECOND - 1;
    let read_again = |id| Err(format!("E{id} CHANGED JUST NOW: READ IT AGAIN"));
    assert_eq!(table.checked(&[a], soon), read_again(a));
    // Off its track after ten more seconds: both are said, and both are new together.
    w.lose(1);
    w.lose(2);
    follow_at(&mut table, &w, 20);
    let clock = crate::relief_brief::clock(20 * SECOND);
    assert_eq!(
        row(&table, a).notice(),
        Some(format!(
            "E{a} OFF TRACK {clock}, NOW DAL202 WAS UAL101: FIND AIRCRAFT"
        ))
    );
    assert_eq!(table.checked(&[a, b], 21 * SECOND), read_again(a));
    table.checked(&[b], 22 * SECOND).unwrap();
    assert!(row(&table, a).off_ns.is_some() && row(&table, a).was.is_some());
    table.checked(&[a, b], 22 * SECOND).unwrap();
    assert_eq!((row(&table, a).off_ns, row(&table, a).was), (None, None));
}

// Derivation: every number of a full table fits the one line of the marks off their tracks, or
// the line says how many more the list has.
// REQ: OA-CA-098
#[test]
fn the_line_of_the_marks_off_names_every_number_it_holds() {
    for first in [0, 100_000] {
        let mut w = World::default();
        let mut table = EmergencyTable {
            last_id: first,
            ..EmergencyTable::default()
        };
        for key in 1..=u32::try_from(MAX_EMERGENCIES).unwrap() {
            w.track(key, 1);
            mark(&mut table, &w, key).unwrap();
        }
        w.tracks.clear();
        follow_at(&mut table, &w, 2);
        let mut line = String::new();
        table.write_off_tracks(&mut line);
        assert!(line.len() <= oa_display_interface::TEXT_MAX, "{line}");
        assert!(line.ends_with(": FIND AIRCRAFT"), "{line}");
        let named = line.split(" E").count() - 1;
        if first == 0 {
            assert_eq!(named, MAX_EMERGENCIES, "{line}");
        } else {
            let rest = format!(" +{} IN LIST:", MAX_EMERGENCIES - named);
            assert!(named > 10 && line.contains(&rest), "{line}");
        }
    }
}

// Derivation: of four marks off their tracks the two whose address is back on a track that says
// nothing wait for its report. The one line of the four names each once and says which wait; when
// all do it says so of all.
// REQ: OA-CA-097, OA-CA-098
#[test]
fn the_line_of_the_marks_off_says_which_of_them_wait() {
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    for key in 1..=4 {
        w.track_at(key, 1, 1, CALL);
        mark(&mut table, &w, key).unwrap();
    }
    w.tracks.clear();
    follow_at(&mut table, &w, 2);
    let mut line = String::new();
    table.write_off_tracks(&mut line);
    assert_eq!(line, "4 OFF TRACK E1 E2 E3 E4: FIND AIRCRAFT");
    w.track(1, 3);
    w.track(3, 3);
    follow_at(&mut table, &w, 3);
    assert_eq!(table.write_off_tracks(&mut line), Some(1));
    assert_eq!(
        line,
        "4 OFF TRACK E2 E4, WAIT FOR REPORT E1 E3: FIND AIRCRAFT"
    );
    w.track(2, 4);
    w.track(4, 4);
    follow_at(&mut table, &w, 4);
    table.write_off_tracks(&mut line);
    assert_eq!(
        line,
        "4 OFF TRACK WAIT FOR REPORT E1 E2 E3 E4: FIND AIRCRAFT"
    );
}

// Derivation: the refusals that are because a mark is held give its number, and no other does.
// REQ: OA-REG-116
#[test]
fn a_refusal_names_the_mark_that_is_held_only_when_that_is_why() {
    let named = |text: &str| text.replace("{id}", "31");
    for (refusal, held) in [
        (format!("{ALREADY_MARKED} E7"), Some(7)),
        (named(NAME_MARKED), Some(31)),
        (named(NAME_MARKED_NO_PLAN), Some(31)),
        (named(NO_SUCH_TRACK), None),
        (named(TRACKER_FAILED), None),
        (named(FULL), None),
        (named(NO_SUCH_EMERGENCY), None),
        (named(RENAMED), None),
    ] {
        assert_eq!(held_already(&refusal), held, "{refusal}");
    }
}

// Derivation: the fusion's rename brings two marked tracks to one key. Both stay, each names the
// other, and ending one ends the telling.
// REQ: OA-CA-097
#[test]
fn two_marks_on_one_track_after_a_rename_both_stay_and_both_are_told() {
    let key = RADAR_KEY_BASE + 1;
    let mut w = World::default();
    w.track(key, 5);
    w.track(7, 5);
    let mut table = EmergencyTable::default();
    let a = mark(&mut table, &w, key).unwrap();
    let b = mark(&mut table, &w, 7).unwrap();
    table.rename(key, 7);
    w.lose(key);
    follow_at(&mut table, &w, 6);
    assert_eq!(table.rows().len(), 2);
    for (id, other) in [(a, b), (b, a)] {
        assert_eq!(row(&table, id).on, Some(7));
        assert_eq!(
            row(&table, id).notice(),
            Some(format!("E{id} SAME AS E{other}: CHECK AIRCRAFT"))
        );
    }
    table.end(a, Some(7), None).unwrap();
    assert_eq!(row(&table, b).notice(), None);
}

// Derivation: a flight another facility has, owned or offered, is to be passed by voice however
// that came to be: a mark made after, a tie after the take. Said once it stays said; back here it
// clears; untied, it follows the flight it was told for. A sector the console cannot act as is
// spoken for by either position.
// REQ: OA-CA-099
#[test]
fn a_flight_another_facility_has_is_to_be_passed_however_it_came_to_be_there() {
    let far = name("ZXX");
    let far_sector = name("SECTOR9");
    let mut w = World::default();
    w.track(7, 1);
    let mut table = EmergencyTable::default();
    let id = mark(&mut table, &w, 7).unwrap();
    // Tied after another facility had taken it: nothing was seen of a handoff.
    w.link(7, 9);
    follow_at(&mut table, &w, 2);
    hand(&mut table, |_, _| Handoff::Outside { to: far });
    assert_eq!(due(&table, id), [(9, far)]);
    // Untied: the flight it was told for is still to be passed.
    w.control.insert(7, (true, None));
    w.links.clear();
    follow_at(&mut table, &w, 3);
    assert_eq!(row(&table, id).flight, None);
    hand(&mut table, |flight, _| {
        assert_eq!(flight, 9);
        Handoff::Away {
            to: far,
            sender: far_sector,
        }
    });
    assert_eq!(
        passed(&mut table, id, name("P7")),
        Err(NOT_THE_SENDER.to_owned())
    );
    passed(&mut table, id, OTHER).unwrap();
    hand(&mut table, |_, _| Handoff::Outside { to: far });
    assert_eq!(due(&table, id), []);
    hand(&mut table, |_, _| Handoff::Kept(BY));
    assert_eq!(due(&table, id), []);
    // It was back while the mark had no flight, so handed away again it is to be passed again.
    w.control.clear();
    w.link(7, 9);
    follow_at(&mut table, &w, 4);
    hand(&mut table, |_, _| Handoff::Outside { to: far });
    assert_eq!(due(&table, id), [(9, far)]);
}

// Derivation: the controller moves a mark to the selected aircraft: its place and label are that
// aircraft's, its details stay, and an aircraft with a mark takes no second. A radar key renamed
// by the fusion is the same aircraft.
// REQ: OA-CA-097
#[test]
fn a_controllers_move_and_the_fusions_rename_are_all_that_change_a_live_marks_track() {
    let mut w = World::default();
    w.track(1, 1);
    w.track_at(2, 2, 1, name("DAL202"));
    let mut table = EmergencyTable::default();
    let a = mark(&mut table, &w, 1).unwrap();
    table.state(a, Detail::Persons(3), BY, 200).unwrap();
    w.read(|facts| table.move_to(a, 2, facts)).unwrap();
    let held = row(&table, a);
    assert_eq!(
        (held.on, held.callsign, held.position, held.was),
        (Some(2), name("DAL202"), place(2, 1), None)
    );
    assert_eq!(held.persons.map(|p| p.value), Some(3));
    let b = mark(&mut table, &w, 1).unwrap();
    assert_eq!(
        w.read(|facts| table.move_to(b, 2, facts)),
        Err(format!("{ALREADY_MARKED} E{a}"))
    );

    let key = RADAR_KEY_BASE + 1;
    let mut w = World::default();
    w.track(key, 5);
    let mut table = EmergencyTable::default();
    let id = mark(&mut table, &w, key).unwrap();
    table.rename(key, key + 1);
    w.lose(key);
    w.track(key + 1, 6);
    follow_at(&mut table, &w, 6);
    assert_eq!(row(&table, id).on, Some(key + 1));
    assert_eq!(row(&table, id).found_ns, None);
}

// Derivation: an end of the mark on the selected aircraft needs its number; of any other, its
// callsign, address or key too, and a name that is not the aircraft's is refused. Nothing else
// removes a mark.
// REQ: OA-CA-095, OA-CA-097
#[test]
fn an_end_names_the_aircraft_unless_it_is_selected() {
    let mut w = World::default();
    w.track_at(0x00ac_0001, 1, 1, CALL);
    w.track(0x00ac_0002, 1);
    let mut table = EmergencyTable::default();
    let a = mark(&mut table, &w, 0x00ac_0001).unwrap();
    let b = mark(&mut table, &w, 0x00ac_0002).unwrap();
    for (selected, named) in [
        (None, None),
        (Some(0x00ac_0002), None),
        (None, Some("DAL202")),
        (Some(0x00ac_0001), Some("DAL202")),
        (None, Some("AC0002")),
        (None, Some("")),
    ] {
        assert_eq!(
            table.end(a, selected, named),
            Err(WRONG_AIRCRAFT),
            "{selected:?} {named:?}"
        );
    }
    w.tracks.clear();
    for second in 2..5 {
        follow_at(&mut table, &w, second);
    }
    assert_eq!(table.rows().len(), 2);
    assert_eq!(table.end(9, None, None), Err(NO_SUCH_EMERGENCY));
    // With no track it is selected nowhere.
    assert_eq!(table.end(a, Some(0x00ac_0001), None), Err(WRONG_AIRCRAFT));
    table.end(a, None, Some("ABC101")).unwrap();
    table.end(b, None, Some("ac0002")).unwrap();
    assert!(table.is_empty());
}

// Derivation: a flight offered to another facility is not passed until the sender says so; only
// the sender can; a withdrawn handoff and an end take the need away; a take does not; another
// facility has to be told again.
// REQ: OA-CA-099
#[test]
fn a_mark_is_not_passed_until_the_sender_says_so() {
    let mut w = World::default();
    w.track(1, 1);
    w.link(1, 9);
    let mut table = EmergencyTable::default();
    let id = mark(&mut table, &w, 1).unwrap();
    assert_eq!(passed(&mut table, id, BY), Err(NOTHING_TO_PASS.to_owned()));
    let (zkc, zid) = (name("ZKC"), name("ZID"));
    let away = |to| Handoff::Away { to, sender: BY };
    hand(&mut table, |_, _| away(zkc));
    assert_eq!(due(&table, id), [(9, zkc)]);
    hand(&mut table, |_, _| Handoff::Unknown);
    assert_eq!(
        passed(&mut table, id, OTHER),
        Err(NOT_THE_SENDER.to_owned())
    );
    passed(&mut table, id, BY).unwrap();
    hand(&mut table, |_, _| away(zkc));
    assert_eq!(due(&table, id), []);
    hand(&mut table, |_, _| away(zid));
    assert_eq!(due(&table, id), [(9, zid)]);
    hand(&mut table, |_, _| Handoff::Kept(BY));
    assert_eq!(due(&table, id), []);
}

// Derivation: with more marks than a console row holds, each page says which it is and every mark
// is on one, with its number and aircraft.
// REQ: OA-CA-098
#[test]
fn the_list_of_every_mark_pages_within_a_console_row() {
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    for key in 1..=32 {
        w.track_at(key, 1, 1, name(&format!("UAL{key:04}")));
        mark(&mut table, &w, key).unwrap();
    }
    w.lose(32);
    follow_at(&mut table, &w, 2);
    let first = list_page(table.rows(), 1);
    let pages: u32 = first
        .split_once('/')
        .and_then(|(_, rest)| rest.split_once(':'))
        .and_then(|(n, _)| n.parse().ok())
        .unwrap();
    let all: String = (1..=pages)
        .map(|page| {
            let line = list_page(table.rows(), page);
            assert!(line.len() <= ROW_BYTES, "{line}");
            assert!(line.starts_with(&format!("EMERGENCIES 32 PAGE {page}/{pages}:")));
            line
        })
        .collect();
    for key in 1..=32 {
        assert!(all.contains(&format!(" E{key} UAL{key:04}")), "{key}");
    }
    assert!(all.contains("E32 UAL0032 NO TRACK;"));
    assert!(list_page(&[], 1).starts_with("EMERGENCIES 0 PAGE 1/1:"));
}

/// The events of the reference model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Mark,
    End,
    CodeOn,
    CodeOff,
    StatusOn,
    StatusOff,
    Lost,
    Back,
}

const OPS: [Op; 8] = [
    Op::Mark,
    Op::End,
    Op::CodeOn,
    Op::CodeOff,
    Op::StatusOn,
    Op::StatusOff,
    Op::Lost,
    Op::Back,
];

/// What a display shows for the one aircraft: (the code that stands, the source bits, listed
/// acknowledged, stated words), for its track; whether the radio failure stands beside it; and
/// whether a mark is listed with no track.
type Shown = (Option<(u16, u8, bool, bool)>, bool, bool);

/// The model: the mark is there from a mark to an end and nothing else removes it; it is off the
/// track while the track is lost. The code is 7600, below the mark, which keeps its own alert,
/// and the status is a hijack, above both.
#[derive(Clone, Copy, Default)]
struct Model {
    marked: bool,
    code: bool,
    status: bool,
    lost: bool,
}

impl Model {
    fn step(&mut self, op: Op) {
        match op {
            Op::Mark => self.marked |= !self.lost,
            Op::End => self.marked = false,
            Op::CodeOn => self.code = true,
            Op::CodeOff => self.code = false,
            Op::StatusOn => self.status = true,
            Op::StatusOff => self.status = false,
            Op::Lost => self.lost = true,
            Op::Back => self.lost = false,
        }
    }

    fn shown(&self) -> Shown {
        let on = self.marked && !self.lost;
        let track = (!self.lost && (self.code || self.status || on)).then(|| {
            let code = if self.status {
                0o7500
            } else if on {
                0o7700
            } else {
                0o7600
            };
            let sources = u8::from(self.code) | u8::from(self.status) << 1 | u8::from(on) << 2;
            let general_by_mark = code == 0o7700;
            (code, sources, general_by_mark, general_by_mark)
        });
        let beside = on && self.code && !self.status;
        (track, beside, self.marked && self.lost)
    }
}

fn session_shows(table: &EmergencyTable, lost: bool, code: bool, status: bool) -> Shown {
    let held = if code {
        Emergency::RadioFailure
    } else {
        Emergency::None
    };
    let adsb = if status {
        Emergency::Hijack
    } else {
        Emergency::None
    };
    let sources = state_of(held, adsb).map(|state| (state, held));
    let marked = table.on(7).is_some();
    let track = (!lost)
        .then(|| standing(sources, marked, |_| false))
        .flatten()
        .map(|(state, held, quiet)| {
            (
                state.kind.code(),
                alert_sources(state),
                quiet,
                stated_position(state, held, &BY).is_some(),
            )
        });
    let beside =
        !lost && marked && track.is_some_and(|t| t.0 == 0o7700) && unheard(held, adsb).is_some();
    let unattached = table.rows().iter().any(|r| r.on.is_none());
    (track, beside, unattached)
}

// Derivation: every order of the eight events up to five long (37,448 of them), for an aircraft
// that says its callsign, with a flight and with none, is run through the table and against the model above: the
// table holds the mark the model holds, and the track and the list show what it shows.
// REQ: OA-CA-094, OA-CA-096, OA-CA-097
#[test]
fn every_order_of_events_up_to_five_agrees_with_the_model() {
    let mut runs = 0usize;
    for flight in [false, true] {
        for length in 1..=5u32 {
            for n in 0..8usize.pow(length) {
                let ops: Vec<Op> = (0..length).map(|i| OPS[n / 8usize.pow(i) % 8]).collect();
                let mut model = Model::default();
                let mut table = EmergencyTable::default();
                let mut w = World::default();
                w.track_at(7, 1, 1, CALL);
                if flight {
                    w.link(7, 9);
                }
                let (mut code, mut status) = (false, false);
                for (second, op) in (2..).zip(&ops) {
                    model.step(*op);
                    match op {
                        Op::Mark => {
                            let _ = mark(&mut table, &w, 7);
                        }
                        Op::End => {
                            if let Some(id) = table.rows().first().map(|r| r.id) {
                                table.end(id, None, Some("000007")).unwrap_or_else(|_| {
                                    table.end(id, None, Some("ABC101")).unwrap();
                                });
                            }
                        }
                        Op::CodeOn => code = true,
                        Op::CodeOff => code = false,
                        Op::StatusOn => status = true,
                        Op::StatusOff => status = false,
                        Op::Lost => w.lose(7),
                        Op::Back => {
                            w.track_at(7, 1, second, CALL);
                            if flight {
                                w.link(7, 9);
                            }
                        }
                    }
                    follow_at(&mut table, &w, second);
                    assert_eq!(
                        table.rows().len(),
                        usize::from(model.marked),
                        "{flight} {ops:?}"
                    );
                    assert_eq!(
                        session_shows(&table, model.lost, code, status),
                        model.shown(),
                        "{flight} {ops:?}"
                    );
                }
                runs += 1;
            }
        }
    }
    assert_eq!(runs, 2 * 37_448);
}

// Derivation: a pilot is marked by a name two flights have, and a controller puts the mark on the
// track 1. The flight of one of the two plans is on the track 2, so it is not that pilot's: the
// entry with that plan marks the second pilot, and his mark goes on the track 2 while the first
// stays where it is. The other plan is on no track: it is given to the first mark, and no mark is
// made.
// REQ: OA-CA-095
#[test]
fn a_plan_of_a_flight_on_another_track_marks_the_second_pilot() {
    let mut w = World::default();
    let mut table = EmergencyTable::default();
    let two = Called {
        plans: 2,
        ..Called::default()
    };
    let first = of(&w, &mut table, CALL, two).unwrap();
    w.track_at(1, 1, 1, [0; 8]);
    w.track_at(2, 2, 1, CALL);
    w.link(2, 9);
    w.read(|facts| table.move_to(first, 1, facts)).unwrap();
    assert_eq!(row(&table, first).plans, 2);
    let second = of(&w, &mut table, CALL, one_flight(9)).unwrap();
    assert_ne!(first, second);
    follow_at(&mut table, &w, 2);
    assert_eq!(
        (row(&table, first).on, row(&table, second).on),
        (Some(1), Some(2))
    );
    assert_eq!(
        of(&w, &mut table, CALL, one_flight(8)).unwrap(),
        first,
        "a plan of no track"
    );
    assert_eq!(table.rows().len(), 2);
}

// Derivation: a mark whose aircraft is lost is moved by a controller to a track of radar alone, and
// the aircraft's address comes back as a track of its own with its flight. The mark stays where the
// controller put it, and that the flight is on another track is told. When the radar track ends
// that is told too, and the mark does not go to the address by itself.
// REQ: OA-CA-097
#[test]
fn a_mark_moved_to_a_radar_track_stays_there_when_its_address_returns() {
    let radar = RADAR_KEY_BASE + 5;
    let (mut w, mut table) = (World::default(), EmergencyTable::default());
    w.track_at(1, 1, 1, CALL);
    w.link(1, 9);
    let id = mark(&mut table, &w, 1).unwrap();
    w.lose(1);
    follow_at(&mut table, &w, 2);
    // The controller tags the flight to the radar track, and moves the mark to it.
    w.track_at(radar, 1, 3, [0; 8]);
    w.link(radar, 9);
    w.read(|facts| table.move_to(id, radar, facts)).unwrap();
    follow_at(&mut table, &w, 3);
    let held = row(&table, id);
    assert_eq!((held.on, held.flight), (Some(radar), Some(9)));
    w.links.clear();
    w.track_at(1, 1, 4, CALL);
    w.track_at(radar, 1, 4, [0; 8]);
    w.link(1, 9);
    follow_at(&mut table, &w, 4);
    let held = row(&table, id);
    assert_eq!((held.on, held.flight), (Some(radar), None));
    assert_eq!(
        held.notice().as_deref(),
        Some("E1 NOW NO FLIGHT, WAS ABC101: CHECK AIRCRAFT")
    );
    w.lose(radar);
    follow_at(&mut table, &w, 5);
    let held = row(&table, id);
    assert_eq!((held.on, held.off_ns), (None, Some(5 * SECOND)));
    assert!(held.notice().unwrap().contains("OFF TRACK"));
}

// Derivation: the last position is dated after now, as when the source's clock ran ahead and was set
// back: how old it is cannot be said, so the address coming back is proposed and not taken.
// REQ: OA-CA-097
#[test]
fn a_mark_last_seen_after_now_is_not_put_on_a_track_by_itself() {
    for (last, on) in [(100, Some(1)), (4_000, None)] {
        let (mut w, mut table) = (World::default(), EmergencyTable::default());
        w.track_at(1, 1, last, CALL);
        let id = mark(&mut table, &w, 1).unwrap();
        w.lose(1);
        follow_at(&mut table, &w, 101);
        w.track_at(1, 1, 110, CALL);
        follow_at(&mut table, &w, 110);
        let held = row(&table, id);
        assert_eq!(held.on, on, "{last}");
        assert_eq!(held.may_be, on.is_none().then_some(1), "{last}");
    }
}

fn table_bytes(table: &EmergencyTable) -> Vec<u8> {
    let mut enc = oa_field_codec::Enc::new();
    emergency_table_encode(table, &mut enc);
    enc.bytes
}

fn table_read(bytes: &[u8]) -> Result<EmergencyTable, oa_field_codec::CodecError> {
    let mut dec = oa_field_codec::Dec::new(bytes);
    let table = emergency_table_decode(&mut dec)?;
    dec.finish()?;
    Ok(table)
}

/// Three marks: one of a flight handed to another facility, with every detail stated; one whose
/// track was lost; one of a typed name on no track. A fourth was made and ended.
fn marked(w: &mut World) -> EmergencyTable {
    let mut table = EmergencyTable::default();
    w.track_at(1, 1, 1, name("UAL101"));
    w.link_as(1, 9, name("UAL101"));
    w.track_at(2, 2, 1, CALL);
    w.track(3, 1);
    let first = mark(&mut table, w, 1).unwrap();
    let lost = mark(&mut table, w, 2).unwrap();
    of(w, &mut table, name("N42X"), Called::default()).unwrap();
    let gone = mark(&mut table, w, 3).unwrap();
    table.end(gone, Some(3), None).unwrap();
    let text = |t: &str| DetailText::new(t.as_bytes()).unwrap();
    for detail in [
        Detail::Nature(text("ENGINE FIRE")),
        Detail::Wishes(text("RETURN")),
        Detail::FuelMinutes(40),
        Detail::Persons(150),
        Detail::Type(TypeName::new(b"B738").unwrap()),
    ] {
        table.state(first, detail, BY, 2 * SECOND).unwrap();
    }
    w.lose(2);
    follow_at(&mut table, w, 2);
    hand(&mut table, |_, _| Handoff::Away {
        to: name("ZKC"),
        sender: BY,
    });
    assert_eq!(due(&table, first), [(9, name("ZKC"))]);
    assert!(row(&table, lost).off_ns.is_some());
    table
}

/// One cutoff and the command of its second, if any: the lost aircraft comes back, is checked
/// and then calls itself another; the voice pass is made; a mark is ended and another made.
fn marked_cutoff(table: &mut EmergencyTable, w: &mut World, second: i64) {
    match second {
        12 => w.track_at(2, 2, second, CALL),
        30 => w.link_as(2, 20, name("DAL202")),
        45 => w.lose(1),
        _ => {}
    }
    follow_at(table, w, second);
    hand(table, |_, _| Handoff::Away {
        to: name("ZKC"),
        sender: BY,
    });
    match second {
        16 => check(table, 2).unwrap(),
        35 => table.passed(1, name("UAL101"), BY).unwrap(),
        50 => table.end(3, None, Some("N42X")).unwrap(),
        55 => {
            w.track(4, second);
            mark(table, w, 4).unwrap();
        }
        _ => {}
    }
}

// Derivation: the table is written with a pass due, a mark off its track and a number already
// used and ended. In the 60 cutoffs after it the lost mark goes back and is checked, a label
// changes, the pass is made, a track is lost, a mark is ended and another made: the table read
// back is equal after each.
// REQ: OA-REG-153
#[test]
fn the_marks_read_back_do_in_sixty_cutoffs_what_the_written_ones_do() {
    let mut w = World::default();
    let mut table = marked(&mut w);
    let written = table_bytes(&table);
    let mut back = table_read(&written).unwrap();
    assert_eq!(back, table);
    assert!(table_bytes(&back) == written);
    let mut back_world = w.clone();
    for second in 3..63 {
        marked_cutoff(&mut table, &mut w, second);
        marked_cutoff(&mut back, &mut back_world, second);
        assert_eq!(back, table, "{second} s");
        assert_eq!(
            back.due().collect::<Vec<_>>(),
            table.due().collect::<Vec<_>>()
        );
    }
    assert_eq!(table.last_id(), 5);
    assert_eq!(table.rows().len(), 3);
    assert!(table_bytes(&back) == table_bytes(&table));
}

// Derivation: the rows' count is the first eight bytes and a list may hold 32; the flag of the
// first mark's track is at byte 12, after its number.
// REQ: OA-REG-153
#[test]
fn bytes_that_do_not_fit_the_table_of_marks_are_refused_by_field() {
    use oa_field_codec::CodecError;
    let mut w = World::default();
    let table = marked(&mut w);
    let written = table_bytes(&table);
    let with = |at: usize, byte: u8| {
        let mut bad = written.clone();
        bad[at] = byte;
        table_read(&bad).err()
    };
    assert_eq!(with(0, 33), Some(CodecError::BadValue("emergencies.rows")));
    assert_eq!(with(12, 2), Some(CodecError::UnknownTag("bool", 2)));
    let at = written
        .windows(11)
        .position(|w| w == b"ENGINE FIRE")
        .unwrap();
    assert_eq!(
        with(at, b'a'),
        Some(CodecError::BadValue("emergencies.text"))
    );
    assert_eq!(
        with(at - 8, 33),
        Some(CodecError::BadValue("emergencies.text"))
    );
    let cut = written.len() - 1;
    assert_eq!(
        table_read(&written[..cut]).err(),
        Some(CodecError::Truncated)
    );
}
