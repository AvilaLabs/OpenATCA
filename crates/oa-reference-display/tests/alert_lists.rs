//! The conflict list and the terrain list as the display draws them (OA-DSP-091, OA-DSP-095): frames
//! go through the display's own draw, and the rows are read from the picture.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod common;

use common::{aircraft, display, middle, projection, report_of, WIDTH, YES};
use oa_display::core::list::{ALIGN_LEFT, ALIGN_RIGHT};
use oa_display::core::palette;
use oa_display_interface as dif;
use oa_reference_display::declutter::CA_LABEL_LAYER;
use oa_reference_display::display::Display;

/// Where an aircraft of these tests is, which its key says: on the map, in the frame but off the
/// map, or not in the frame.
const ON_MAP: u32 = 0;
const OFF_MAP: u32 = 0x100;
const NO_POSITION: u32 = 0x200;

const LIST_FULL: (u8, u8) = (dif::OUTCOME_NOT_PRESENTED, dif::REASON_LIST_FULL);
/// The margin of both lists and the pitch of their rows at 10 px, pixels.
const MARGIN: i32 = 8;
const PITCH: i32 = 16;

fn track(key: u32) -> Option<dif::TrackRecord> {
    let (_, y) = middle();
    let at = (60 + 30 * i32::try_from(key & 0xFF).unwrap(), y);
    let mut track = aircraft(key, at, dif::DETAIL_ALTITUDE_ONLY, 0);
    match key & 0xF00 {
        ON_MAP => {}
        OFF_MAP => track.lat_e7 += 100_000_000,
        _ => return None,
    }
    Some(track)
}

fn alert(net: u8, key_a: u32, key_b: u32, text: &str) -> dif::AlertRecord {
    let mut out = dif::AlertRecord {
        net,
        key_a,
        key_b,
        mark_a: key_a,
        mark_b: key_b,
        flags: dif::FLAG_REQUIRED,
        ..dif::AlertRecord::default()
    };
    assert!(!out.text.set(text));
    out
}

/// A conflict pair whose two aircraft are at `place`, alike in the engine's order with the one before.
fn pair(place: u32, text: &str) -> dif::AlertRecord {
    dif::AlertRecord {
        tie: 1,
        ..alert(dif::NET_CONFLICT_ALERT, place + 1, place + 2, text)
    }
}

/// A pair a controller suppressed: the engine writes that into its row.
fn suppressed(text: &str) -> dif::AlertRecord {
    dif::AlertRecord {
        ack: dif::ACK_SUPPRESSED,
        ..pair(ON_MAP, &format!("{text} SUPPRESSED"))
    }
}

/// The terrain alert of the aircraft `key`, whose row is its key and the word of its state.
fn terrain(key: u32, state: u8) -> dif::AlertRecord {
    let word = match state {
        dif::MARK_CAUTION => "CAUTION",
        dif::MARK_WARNING => "WARNING",
        _ => "LOST",
    };
    dif::AlertRecord {
        state,
        ..alert(dif::NET_TERRAIN, key, 0, &format!("{key:06X} {word}"))
    }
}

fn frame(alerts: Vec<dif::AlertRecord>) -> dif::PresentationFrame {
    let mut keys: Vec<u32> = alerts.iter().flat_map(|a| [a.key_a, a.key_b]).collect();
    keys.sort_unstable();
    keys.dedup();
    dif::PresentationFrame {
        facts: Some(dif::PictureFacts {
            flags: dif::FACT_SURVEILLANCE | dif::FACT_TERRAIN,
            frozen_limit_ns: 5_000_000_000,
            ..dif::PictureFacts::default()
        }),
        tracks: keys
            .into_iter()
            .filter(|key| *key != 0)
            .filter_map(track)
            .collect(),
        alerts,
        ..dif::PresentationFrame::default()
    }
}

/// The rows of the picture in the column of one list, top first. Each stands one pitch under the one
/// before, the first at the margin under the strip, at 10 px in the alert colour.
fn column(display: &Display, x: i32, align: u8) -> Vec<String> {
    let texts = &display.scope_list().texts;
    let first = (projection().0 + MARGIN) * 16;
    let mut rows = Vec::new();
    for row in (0..texts.x.len()).filter(|&row| {
        texts.x[row] == x * 16
            && texts.align[row] == align
            && texts.layer[row] == CA_LABEL_LAYER
            && texts.y[row] >= first
    }) {
        let at = i32::try_from(rows.len()).unwrap();
        assert_eq!(texts.y[row], first + at * PITCH * 16);
        assert_eq!(texts.colour[row], palette::ALERT);
        assert_eq!(texts.size[row], 10);
        let start = texts.start[row] as usize;
        let text = &display.scope_list().text[start..start + texts.len[row] as usize];
        rows.push(text.to_owned());
    }
    rows
}

/// The rows of the conflict list of a frame with `alerts`.
fn ca_list(display: &mut Display, alerts: Vec<dif::AlertRecord>) -> Vec<String> {
    display.draw(&frame(alerts)).unwrap();
    column(display, WIDTH as i32 - MARGIN, ALIGN_RIGHT)
}

/// The rows of the terrain list of a frame with `alerts`.
fn terrain_list(display: &mut Display, alerts: Vec<dif::AlertRecord>) -> Vec<String> {
    display.draw(&frame(alerts)).unwrap();
    column(display, MARGIN, ALIGN_LEFT)
}

// Derivation: of pairs the engine marks alike, those that cannot be seen come first and say why, in
// the order given; a pair that is not alike with the one before keeps its place, seen or not. Eight
// rows are drawn and the heading counts the pairs left off, which are pairs with a connector.
// REQ: OA-DSP-091
#[test]
fn ca_list_has_every_active_pair_with_the_reason_it_cannot_be_drawn() {
    let mut display = display();
    let four = vec![
        pair(ON_MAP, "ADV  AAL1/000011"),
        pair(OFF_MAP, "ADV  UAL123/DAL9?"),
        pair(NO_POSITION, "ADV  000030/000031"),
        suppressed("ADV  000040/000041"),
    ];
    let mut graded = four.clone();
    graded[1].tie = 0;
    assert_eq!(
        ca_list(&mut display, four),
        [
            "CA 4",
            "ADV  UAL123/DAL9? OFF MAP",
            "ADV  000030/000031 NO POSITION",
            "ADV  000040/000041 SUPPRESSED",
            "ADV  AAL1/000011",
        ]
    );
    assert_eq!(ca_list(&mut display, graded)[1], "ADV  AAL1/000011");

    let drawn = |n: usize| (0..n).map(|i| pair(ON_MAP, &format!("DRAWN {i}")));
    for (n, heading) in [(7, "CA 8"), (8, "CA 9 (+1 NOT LISTED)")] {
        let shown = ca_list(&mut display, drawn(n).chain([suppressed("LAST")]).collect());
        let mut expected = vec![heading.to_owned(), "LAST SUPPRESSED".to_owned()];
        expected.extend((0..7).map(|i| format!("DRAWN {i}")));
        assert_eq!(shown, expected);
    }
    let unseen = (0..8).map(|i| pair(OFF_MAP, &format!("AWAY {i}")));
    let shown = ca_list(&mut display, drawn(3).chain(unseen).collect());
    assert_eq!(shown[0], "CA 11 (+3 NOT LISTED)");
    assert_eq!(shown.len(), 9);
    assert!(shown[1..].iter().all(|row| row.ends_with(" OFF MAP")));
    assert!(ca_list(&mut display, Vec::new()).is_empty());
}

// Derivation: twelve pairs in the engine's order, no two alike. The list keeps that order, wherever
// the aircraft are, so the eight listed are the first eight, and the heading counts the four after.
// REQ: OA-CA-074, OA-DSP-174
#[test]
fn the_ca_list_is_in_the_written_order_and_counts_the_alerts_that_do_not_fit() {
    let words = ["WARN", "WARN", "WARN", "CAUT", "CAUT", "CAUT", "CAUT"];
    let rows: Vec<String> = (0..12)
        .map(|i| format!("{:<4} {i:06}/000099", words.get(i).unwrap_or(&"ADV")))
        .collect();
    let alerts = rows.iter().enumerate().map(|(i, row)| dif::AlertRecord {
        tie: 0,
        ..pair(if i == 10 { OFF_MAP } else { ON_MAP }, row)
    });
    let shown = ca_list(&mut display(), alerts.collect());
    assert_eq!(shown[0], "CA 12 (+4 NOT LISTED)");
    assert_eq!(shown[1..], rows[..8]);
}

// Derivation: the first 64 doubted connectors drawn are dashed and the rest are solid, so 64 give no
// note and each one more counts. A pair with no doubt, and a doubted one with no connector, do not.
// REQ: OA-DSP-091
#[test]
fn doubted_pairs_drawn_solid_past_the_dash_cap_are_counted_in_the_ca_list() {
    let mut display = display();
    for (doubted, note) in [
        (64, None),
        (65, Some("CA DOUBT NOT DASHED 1")),
        (66, Some("CA DOUBT NOT DASHED 2")),
    ] {
        let doubt = |place| dif::AlertRecord {
            doubt: 1,
            ..pair(place, "ADV  000001/000002?")
        };
        let mut alerts = vec![doubt(ON_MAP); doubted];
        alerts.extend([pair(ON_MAP, "ADV  000001/000002"), doubt(OFF_MAP)]);
        let shown = ca_list(&mut display, alerts);
        let total = doubted + 2;
        assert_eq!(shown[0], format!("CA {total} (+{} NOT LISTED)", total - 8));
        let notes: Vec<&str> = shown[1..]
            .iter()
            .map(String::as_str)
            .filter(|row| row.starts_with("CA DOUBT"))
            .collect();
        assert_eq!(notes, Vec::from_iter(note));
        assert_eq!(shown.len(), 1 + notes.len() + 8);
        assert_eq!(shown[1 + notes.len()], "ADV  000001/000002? OFF MAP");
    }
}

// Derivation: mode C intruder pairs follow the conflict pairs in their own order, each named by its
// two addresses with the reason it has no connector, and the heading counts them apart. They share
// the eight rows.
// REQ: OA-DIF-015, OA-DSP-091
#[test]
fn mode_c_intruder_pairs_are_listed_after_the_conflict_pairs_with_the_reason_they_are_not_drawn() {
    let mut display = display();
    let intruder = |place: u32| alert(dif::NET_MODE_C_INTRUDER, place + 1, place + 2, "");
    let held = dif::AlertRecord {
        ack: dif::ACK_SUPPRESSED,
        ..intruder(ON_MAP + 2)
    };
    let four = vec![
        intruder(ON_MAP),
        intruder(OFF_MAP),
        intruder(NO_POSITION),
        held,
    ];
    let rows = [
        "MCI 000001 000002",
        "MCI 000101 000102 OFF MAP",
        "MCI 000201 000202 NO POSITION",
        "MCI 000003 000004 SUPPRESSED",
    ];
    let shown = ca_list(&mut display, four.clone());
    assert_eq!(shown[0], "CA 0 MCI 4");
    assert_eq!(shown[1..], rows);

    let mut many = vec![pair(OFF_MAP, "ADV  000001/000002")];
    many.extend((0..9).map(|_| intruder(ON_MAP)));
    let shown = ca_list(&mut display, many);
    assert_eq!(shown[0], "CA 1 MCI 9 (+2 NOT LISTED)");
    assert_eq!(shown[1], "ADV  000001/000002 OFF MAP");
    assert_eq!(shown[2..], [rows[0]; 7]);
}

// Derivation: warnings and lost protections before cautions, each in the order given; where the
// marker stands is no key and is said on the row. Eight rows are drawn, the first eight.
// REQ: OA-DSP-095
#[test]
fn msaw_list_has_every_active_alert_and_counts_those_it_cannot_fit() {
    let mut display = display();
    let four = vec![
        terrain(ON_MAP + 1, dif::MARK_CAUTION),
        terrain(OFF_MAP + 2, dif::MARK_WARNING),
        terrain(NO_POSITION + 3, dif::MARK_CAUTION),
        terrain(ON_MAP + 4, dif::MARK_WARNING),
    ];
    assert_eq!(
        terrain_list(&mut display, four),
        [
            "LA 4",
            "000102 WARNING OFF MAP",
            "000004 WARNING",
            "000001 CAUTION",
            "000203 CAUTION NO POSITION",
        ]
    );
    let last = "000220 CAUTION NO POSITION";
    for (n, heading, eighth) in [
        (7, "LA 8", last),
        (8, "LA 9 (+1 NOT LISTED)", "000008 CAUTION"),
    ] {
        let mut alerts: Vec<_> = (1..=n).map(|k| terrain(k, dif::MARK_CAUTION)).collect();
        alerts.push(terrain(NO_POSITION + 0x20, dif::MARK_CAUTION));
        let shown = terrain_list(&mut display, alerts);
        assert_eq!((shown[0].as_str(), shown.len()), (heading, 9));
        assert_eq!(shown[1], "000001 CAUTION");
        assert_eq!(shown[8], eighth);
    }
    assert!(terrain_list(&mut display, Vec::new()).is_empty());
}

// Derivation: twelve alerts of every state and place in a mixed order. The six warnings and lost
// protections are listed first, then the first two cautions, and the heading counts the four after.
// REQ: OA-CA-074, OA-DSP-095
#[test]
fn the_terrain_list_is_in_the_written_order_and_counts_the_alerts_that_do_not_fit() {
    use dif::{MARK_CAUTION, MARK_PROTECTION_LOST, MARK_WARNING};
    let alerts = [
        (ON_MAP, MARK_CAUTION),
        (ON_MAP, MARK_WARNING),
        (NO_POSITION, MARK_CAUTION),
        (ON_MAP, MARK_PROTECTION_LOST),
        (ON_MAP, MARK_CAUTION),
        (OFF_MAP, MARK_WARNING),
        (ON_MAP, MARK_CAUTION),
        (ON_MAP, MARK_WARNING),
        (ON_MAP, MARK_CAUTION),
        (ON_MAP, MARK_PROTECTION_LOST),
        (ON_MAP, MARK_CAUTION),
        (ON_MAP, MARK_WARNING),
    ];
    let alerts = (1..)
        .zip(alerts)
        .map(|(n, (at, state))| terrain(at + n, state));
    let shown = terrain_list(&mut display(), alerts.collect());
    assert_eq!(
        shown,
        [
            "LA 12 (+4 NOT LISTED)",
            "000002 WARNING",
            "000004 LOST",
            "000106 WARNING OFF MAP",
            "000008 WARNING",
            "00000A LOST",
            "00000C WARNING",
            "000001 CAUTION",
            "000203 CAUTION NO POSITION",
        ]
    );
}

// Derivation: eight alerts on the map and then a caution with no position. The caution has no row
// and no marker, so it is on the scope nowhere: the report says the list was full, and the rows it
// states are the rows in the picture.
// REQ: OA-DIF-015, OA-DIF-019
#[test]
fn the_report_states_the_terrain_rows_the_list_drew() {
    let mut display = display();
    for state in [dif::MARK_WARNING, dif::MARK_CAUTION] {
        let mut alerts: Vec<_> = (1..=8).map(|key| terrain(key, state)).collect();
        alerts.push(terrain(NO_POSITION + 9, dif::MARK_CAUTION));
        let frame = frame(alerts);
        display.draw(&frame).unwrap();
        let report = report_of(&display, &frame);
        let stated: Vec<&str> = report
            .rows
            .iter()
            .map(|row| frame.alerts[usize::from(row.index)].text.as_str())
            .collect();
        let drawn = column(&display, MARGIN, ALIGN_LEFT);
        assert_eq!(drawn[1..], stated, "state {state}");
        let said: Vec<_> = report.items.iter().map(|i| (i.outcome, i.reason)).collect();
        assert_eq!(said[..8], [YES; 8], "state {state}");
        assert_eq!(said[8], LIST_FULL, "state {state}");
    }
}

// Derivation: ten pairs and eight rows, so the last two have none. The heading says how many of those are
// this position's, and nothing of the ones that have a row; with none marked it is as it was.
// REQ: OA-DSP-203
#[test]
fn the_heading_of_each_list_says_how_many_of_the_alerts_it_leaves_off_are_the_positions() {
    let mut display = display();
    let marked = |ours: &[usize], alerts: Vec<dif::AlertRecord>| {
        let mark = |(at, mut a): (usize, dif::AlertRecord)| {
            if ours.contains(&at) {
                a.flags |= dif::FLAG_POSITION;
            }
            a
        };
        alerts.into_iter().enumerate().map(mark).collect::<Vec<_>>()
    };
    let pairs = || {
        (0..10)
            .map(|i| pair(ON_MAP, &format!("PAIR {i}")))
            .collect()
    };
    let low = || (1..=10).map(|k| terrain(k, dif::MARK_WARNING)).collect();
    for (ours, says) in [
        (&[][..], "(+2 NOT LISTED)"),
        (&[0, 7], "(+2 NOT LISTED)"),
        (&[0, 9], "(+2 NOT LISTED, 1 YOURS)"),
        (&[8, 9], "(+2 NOT LISTED, 2 YOURS)"),
    ] {
        let conflict = ca_list(&mut display, marked(ours, pairs()));
        assert_eq!(conflict[0], format!("CA 10 {says}"));
        let terrain = terrain_list(&mut display, marked(ours, low()));
        assert_eq!(terrain[0], format!("LA 10 {says}"));
    }
}
