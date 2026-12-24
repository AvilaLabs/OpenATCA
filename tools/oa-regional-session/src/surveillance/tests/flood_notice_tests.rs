//! What the strip says when the tracker held or refused addresses to keep its table (OA-TRK-450,
//! OA-REG-037).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::track_counts::tracks_not_shown_breakdown_text;

fn session(max_tracks: usize) -> Surveillance {
    let profile = SurveillanceProfile {
        max_tracks,
        max_candidate_pairs: max_tracks * (max_tracks - 1) / 2,
        max_open_alerts: max_tracks,
        ..DEFAULT_SURVEILLANCE_PROFILE
    };
    surveillance_new_with_profile(test_model(), test_config(100.0), profile).expect("session")
}

/// A frame at second 131 in which each address of `reports` reports once, backed or not, 1 km apart.
/// The first address is seen at second 1 before, so the tracker's first 120 s (OA-TRK-450) are over
/// and its first track has ended; the frame is judged by the rules of a running tracker.
fn frame(s: &mut Surveillance, reports: &[(u32, bool)]) {
    frame_at(s, SECOND_NS, &reports[..1], 1);
    // A frame carries a gap of at most 60 s, so two empty frames cross the minutes.
    frame_at(s, 61 * SECOND_NS, &[], 0);
    frame_at(s, 121 * SECOND_NS, &[], 0);
    frame_at(s, 131 * SECOND_NS, reports, 1_000);
}

fn frame_at(s: &mut Surveillance, time: i64, reports: &[(u32, bool)], first_seq: u64) {
    surveillance_begin(s, time).expect("frame begins");
    for (k, &(address, backed)) in reports.iter().enumerate() {
        let event = position_with(
            time,
            address,
            first_seq + u64::try_from(k).unwrap(),
            -870_000_000 + 100_000 * i32::try_from(k).unwrap(),
            0,
            Some(20_000),
        );
        surveillance_event_backed(s, &event, backed).expect("report is staged");
    }
    surveillance_finish(s, None).expect("frame finishes");
}

fn rows(s: &Surveillance) -> Vec<String> {
    surveillance_text_rows(s)
        .unwrap()
        .into_iter()
        .map(|row| row.text)
        .collect()
}

// Derivation: a table of 256 gives each source a pool of 128 (the floor). 140 aircraft nothing backs
// report once: 128 begin and 12 are refused for the pool, which the tracker counts as `pool_refused`
// and not as a full table (128 places are free). The strip says 12 aircraft are not shown, 0 for a
// full table and 12 for the flood rule.
// REQ: OA-TRK-450, OA-REG-037
#[test]
fn addresses_refused_for_the_pool_are_named_as_flood_held_not_as_a_full_table() {
    let mut s = session(256);
    let reports: Vec<(u32, bool)> = (0..140).map(|k| (0x600000 + k, false)).collect();
    frame(&mut s, &reports);
    let stats = tracker_stats(s.trk());
    assert_eq!((stats.pool_refused, stats.capacity_refused), (12, 0));
    assert!(rows(&s)
        .iter()
        .any(|row| row == "TRACKS NOT SHOWN 12 TABLE FULL 0 FLOOD HELD 12"));
}

// Derivation: 160 aircraft a flight plan backs take 160 of the 256 slots outside any pool. Then 70
// unbacked ones: 64 begin and 6 are refused because the free places are down to the reserve of 32.
// Then 40 more backed ones: 32 take the free slots and 8 find the table full. Events: 8 for the
// table, 6 for the flood rule; 14 distinct aircraft. The strip says all three figures.
// REQ: OA-TRK-450, OA-REG-037
#[test]
fn a_frame_with_both_kinds_of_refusal_names_each_count() {
    let mut s = session(256);
    let mut reports: Vec<(u32, bool)> = (0..160).map(|k| (0x500000 + k, true)).collect();
    reports.extend((0..70).map(|k| (0x600000 + k, false)));
    reports.extend((0..40).map(|k| (0x510000 + k, true)));
    frame(&mut s, &reports);
    let stats = tracker_stats(s.trk());
    assert_eq!((stats.pool_refused, stats.capacity_refused), (6, 8));
    assert!(rows(&s)
        .iter()
        .any(|row| row == "TRACKS NOT SHOWN 14 TABLE FULL 8 FLOOD HELD 6"));
}

// A full table alone keeps the words it always had: no breakdown, the count of OA-REG-037.
// REQ: OA-REG-037
#[test]
fn a_full_table_alone_is_worded_as_before() {
    let mut s = session(256);
    let reports: Vec<(u32, bool)> = (0..260).map(|k| (0x500000 + k, true)).collect();
    frame(&mut s, &reports);
    let stats = tracker_stats(s.trk());
    assert_eq!((stats.pool_refused, stats.capacity_refused), (0, 4));
    let rows = rows(&s);
    assert!(rows.iter().any(|row| row == "TRACKS NOT SHOWN 4"));
    assert!(!rows.iter().any(|row| row.contains("FLOOD HELD")));
}

// The breakdown text itself, at its edges: no flood count leaves the old wording whatever the table
// count; any flood count adds both figures.
// REQ: OA-TRK-450
#[test]
fn the_breakdown_text_is_exact() {
    assert_eq!(
        tracks_not_shown_breakdown_text(3, 0, 0),
        "TRACKS NOT SHOWN 3"
    );
    assert_eq!(
        tracks_not_shown_breakdown_text(3, 3, 0),
        "TRACKS NOT SHOWN 3"
    );
    assert_eq!(
        tracks_not_shown_breakdown_text(3, 0, 1),
        "TRACKS NOT SHOWN 3 TABLE FULL 0 FLOOD HELD 1"
    );
    assert_eq!(
        tracks_not_shown_breakdown_text(u32::MAX, u32::MAX, u32::MAX),
        "TRACKS NOT SHOWN 4294967295 TABLE FULL 4294967295 FLOOD HELD 4294967295"
    );
}

// Derivation: the identity claims book is read as a lower bound of 8 entries of (u32, u64) per
// address, 16 bytes each, 128 bytes an address ("about 64 bytes an address" in the row's note is the
// map's node cost for the key and record, which the row does not see). Three addresses reporting
// give 3 elements of 128 bytes, 384 bytes.
// REQ: OA-REG-098
#[test]
fn the_identity_book_row_counts_128_bytes_an_address() {
    let mut s = session(256);
    frame(
        &mut s,
        &[(0x500001, true), (0x500002, true), (0x500003, true)],
    );
    let mut rows = crate::scale_memory::Rows::default();
    memory_rows(&s, &mut rows);
    let row = rows
        .rows()
        .iter()
        .find(|row| row.name == "identity claims book")
        .expect("the book is a row");
    assert_eq!(row.elem_bytes, 128);
    assert_eq!(row.reserved_bytes, 3 * 128);
}

// Derivation: the contract of OA-TRK-450 for table sizing. A table of N places keeps a reserve of N/8
// below 2,048 (512 above) for aircraft something backs, so N aircraft that nothing backs, arriving
// as the tracker starts (the first 120 s lift the pool limit), are tracked to N - R and no further:
// N = 512 gives R = 64 and 448 tracked, and the other 64 are refused for the reserve (counted as
// `pool_refused`, with none refused for a full table). The strip says all 64 are FLOOD HELD. A table
// must therefore hold the peak plus R.
// REQ: OA-TRK-450, OA-REG-037
#[test]
fn a_table_of_n_tracks_exactly_n_minus_the_reserve_unbacked_aircraft_and_says_so() {
    let mut s = session(512);
    let reports: Vec<(u32, bool)> = (0..512).map(|k| (0x600000 + k, false)).collect();
    frame_at(&mut s, SECOND_NS, &reports, 1);
    let stats = tracker_stats(s.trk());
    assert_eq!((stats.started, stats.pool_refused), (448, 64));
    assert_eq!(stats.capacity_refused, 0);
    assert!(rows(&s)
        .iter()
        .any(|row| row == "TRACKS NOT SHOWN 64 TABLE FULL 0 FLOOD HELD 64"));
}
