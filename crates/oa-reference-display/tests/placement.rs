//! The report says what the draw put on the scope of an `ALT`, `RTE` or `SUA` tag (OA-DIF-015): the
//! frames go through the display's own draw, with its own list of the aircraft that have no block and
//! its own placing, and the report is held against the tags in the picture.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod common;

use common::{aircraft, display, middle, projection, report_of, HEIGHT, WIDTH, YES};
use oa_display::core::traffic::{FLASH_HALF_PERIOD_NS, LAYER_BLOCK};
use oa_display_interface as dif;
use oa_reference_display::display::Display;

/// The nets whose alert is shown by a tag on the block, with the tag.
const TAGS: [(u8, &str); 3] = [
    (dif::NET_LEVEL_BUST, "ALT"),
    (dif::NET_ROUTE_CONFORMANCE, "RTE"),
    (dif::NET_SPECIAL_USE_AIRSPACE, "SUA"),
];
const NOT_DRAWN: (u8, u8) = (dif::OUTCOME_NOT_PRESENTED, dif::REASON_NOT_DRAWN);
/// Presented, by the strip alone.
const STRIP: (u8, u8) = (dif::OUTCOME_PRESENTED, u8::MAX);
const OFF_AREA: (u8, u8) = (dif::OUTCOME_NOT_PRESENTED, dif::REASON_OFF_AREA);

/// A symbol every 30 px over the whole picture: 11 px between two symbols' boxes, less than any
/// block is wide or high, so no block has a place.
fn crowd() -> Vec<dif::TrackRecord> {
    let (top, _) = projection();
    let mut out = Vec::new();
    for y in (top + 10..HEIGHT as i32 - 5).step_by(30) {
        for x in (10..WIDTH as i32 - 5).step_by(30) {
            let key = 1_000 + u32::try_from(out.len()).unwrap();
            out.push(aircraft(key, (x, y), dif::DETAIL_ALTITUDE_ONLY, 0));
        }
    }
    out
}

/// A frame of `tracks` in one half of the flash, with an alert of each net on each of `alerted`.
fn frame(
    mut tracks: Vec<dif::TrackRecord>,
    alerted: &[u32],
    flash_out: bool,
) -> dif::PresentationFrame {
    tracks.sort_by_key(|track| track.key);
    let time_ns = if flash_out { FLASH_HALF_PERIOD_NS } else { 0 };
    let mut frame = dif::PresentationFrame {
        facts: Some(dif::PictureFacts {
            flags: dif::FACT_SURVEILLANCE,
            newest_track_ns: time_ns,
            frozen_limit_ns: 5_000_000_000,
            ..dif::PictureFacts::default()
        }),
        tracks,
        ..dif::PresentationFrame::default()
    };
    frame.header.engine_time_ns = time_ns;
    for &key_a in alerted {
        for (net, _) in TAGS {
            frame.alerts.push(dif::AlertRecord {
                net,
                key_a,
                mark_a: key_a,
                flags: dif::FLAG_REQUIRED,
                ..dif::AlertRecord::default()
            });
        }
    }
    frame
}

/// Gives `frame` the strip's names of the `ALT` and `RTE` alerts, as the engine states them.
fn named(mut frame: dif::PresentationFrame, names: &[&str]) -> dif::PresentationFrame {
    for state in [dif::STRIP_ALT_NAME, dif::STRIP_ROUTE_RAISED_NAME] {
        for name in names {
            let mut piece = dif::Overlay {
                kind: dif::OVERLAY_STRIP,
                state,
                ..dif::Overlay::default()
            };
            piece.text.set(name);
            frame.overlays.push(piece);
        }
    }
    frame
}

/// Whether the picture has `text` as a row or a part of one.
fn on_strip(display: &Display, text: &str) -> bool {
    let list = display.scope_list();
    (0..list.texts.x.len()).any(|row| {
        let start = list.texts.start[row] as usize;
        let row = &list.text[start..start + list.texts.len[row] as usize];
        row.split(" | ").any(|part| part == text)
    })
}

/// Draws `frame` and gives what the report says of each alert, with the rows of alert tags the
/// picture has: one for each block that shows them, blanks in the off half of the flash.
fn drawn(display: &mut Display, frame: &dif::PresentationFrame) -> (Vec<(u8, u8)>, usize) {
    display.draw(frame).unwrap();
    let report = report_of(display, frame);
    let list = display.scope_list();
    let tags = TAGS.map(|(_, tag)| tag).join(" ");
    let blank = " ".repeat(tags.len());
    let rows = (0..list.texts.x.len())
        .filter(|&row| list.texts.layer[row] == LAYER_BLOCK)
        .filter(|&row| {
            let start = list.texts.start[row] as usize;
            let text = &list.text[start..start + list.texts.len[row] as usize];
            text == tags || text == blank
        })
        .count();
    let said = |i: &dif::ReportItem| match report.strip_only.contains(&i.index) {
        true => (i.outcome, u8::MAX),
        false => (i.outcome, i.reason),
    };
    let alerts = report.items.iter().filter(|i| i.section == dif::ITEM_ALERT);
    let items = alerts.map(said).collect();
    (items, rows)
}

// Derivation: symbols lie 11 px apart over the whole picture, so none of the 40 places of a block is
// free and no form of it is drawn. Then its tags are not on the scope. The frame names no aircraft with
// an `ALT` or `RTE` alert, so those two may not be reported presented; the display names the one with a
// `SUA` alert on the strip itself, and says that it is there alone: a full block, an altitude alone, and a symbol with a doubt tag. The same
// aircraft with the scope to itself has its tags, and they are.
// REQ: OA-DIF-015
#[test]
fn an_alert_whose_block_found_no_place_is_not_reported_presented() {
    let mut display = display();
    for (detail, flags) in [
        (dif::DETAIL_FULL, 0),
        (dif::DETAIL_ALTITUDE_ONLY, 0),
        (dif::DETAIL_SYMBOL_ONLY, dif::DOUBT_LOW_QUALITY as u16),
    ] {
        let mut victim = aircraft(9, middle(), detail, flags);
        if let (dif::DETAIL_FULL, Some(scope)) = (detail, victim.scope.as_mut()) {
            scope.held = dif::HELD_CALLSIGN;
            scope.flight_callsign = *b"UAL1\0\0\0\0";
        }
        for flash_out in [false, true] {
            let case = format!("detail {detail}, off half {flash_out}");
            let mut tracks = crowd();
            tracks.push(victim);
            let (said, rows) = drawn(&mut display, &frame(tracks, &[9], flash_out));
            assert_eq!(rows, 0, "{case}: the block has a place");
            let expected = [NOT_DRAWN, NOT_DRAWN, STRIP];
            assert_eq!(said, expected, "{case}: no tag is drawn");
            let alone = frame(vec![victim], &[9], flash_out);
            assert_eq!(drawn(&mut display, &alone), (vec![YES; 3], 1), "{case}");
        }
    }
}

// Derivation: a symbol-only aircraft with no doubt tag, and a suspended block, have no block, but the
// traffic build draws the tags of their alerts beside the symbol and nothing takes them away. They are
// on the scope, alone or in a crowd, so the alerts are presented.
// REQ: OA-DIF-015
#[test]
fn the_tags_beside_a_symbol_with_no_block_are_reported_presented() {
    let mut display = display();
    let symbol = aircraft(9, middle(), dif::DETAIL_SYMBOL_ONLY, 0);
    let mut suspended = aircraft(9, middle(), dif::DETAIL_ALTITUDE_ONLY, 0);
    suspended.doubt = dif::DOUBT_BLOCK_SUSPENDED;
    for victim in [symbol, suspended] {
        for flash_out in [false, true] {
            for mut tracks in [Vec::new(), crowd()] {
                let case = format!("{} others, off half {flash_out}", tracks.len());
                tracks.push(victim);
                let (said, rows) = drawn(&mut display, &frame(tracks, &[9], flash_out));
                assert_eq!(rows, 1, "{case}: the tags are not in the picture");
                assert_eq!(said, [YES; 3], "{case}");
            }
        }
    }
}

// Derivation: 1 has its block; 2 is a symbol with no block, whose tags are drawn; 3 is in the frame and
// off the map; 4 is not in the frame. Each is answered for itself, whatever stands before it.
// REQ: OA-DIF-015
#[test]
fn each_alert_is_answered_for_its_own_aircraft() {
    let mut display = display();
    let (x, y) = middle();
    let mut away = aircraft(3, (x, y), dif::DETAIL_ALTITUDE_ONLY, 0);
    away.lat_e7 += 100_000_000;
    let tracks = vec![
        aircraft(1, (x - 300, y), dif::DETAIL_ALTITUDE_ONLY, 0),
        aircraft(2, (x + 300, y), dif::DETAIL_SYMBOL_ONLY, 0),
        away,
    ];
    let four = frame(tracks.clone(), &[4, 3, 2, 1], false);
    let (said, rows) = drawn(&mut display, &four);
    assert_eq!(rows, 2);
    assert_eq!(said[..3], [OFF_AREA, OFF_AREA, STRIP]);
    assert_eq!(said[3..6], [OFF_AREA, OFF_AREA, STRIP]);
    assert_eq!(said[6..], [YES; 6]);
    // An alert that marks 1 while no tag was drawn for it: the block of 1 is there and says nothing of
    // an alert, so it does not present one.
    let mut other = frame(tracks, &[4], false);
    for alert in &mut other.alerts {
        alert.mark_a = 1;
    }
    let expected = vec![NOT_DRAWN, NOT_DRAWN, STRIP];
    assert_eq!(drawn(&mut display, &other), (expected, 0));
}

// Derivation: five aircraft with the three alerts each stand in a crowd that leaves no block a place.
// The strip names three on each line and counts two, so all fifteen alerts are presented, by the strip
// alone. The `SUA` line is the display's own: longest raised first (5, 4, 3, 2, 1 by the times given),
// by the callsign of the block where the track holds one, an aircraft with two alerts once. With the
// scope to themselves the same aircraft have their tags, and nothing is said to be on the strip alone.
// REQ: OA-DIF-054, OA-DSP-202
#[test]
fn an_alert_the_strip_names_or_counts_is_presented_and_said_to_be_on_the_strip_alone() {
    let mut display = display();
    let keys = [1u32, 2, 3, 4, 5];
    let (x, y) = middle();
    let few: Vec<_> = keys
        .iter()
        .zip([-400, -200, 0, 200, 400])
        .map(|(&key, dx)| {
            let detail = [dif::DETAIL_ALTITUDE_ONLY, dif::DETAIL_FULL][usize::from(key == 5)];
            let mut track = aircraft(key, (x + dx, y), detail, 0);
            if let (5, Some(scope)) = (key, track.scope.as_mut()) {
                scope.held = dif::HELD_CALLSIGN;
                scope.flight_callsign = *b"UAL5\0\0\0\0";
            }
            track
        })
        .collect();
    let dense: Vec<_> = few.iter().copied().chain(crowd()).collect();
    let names = ["UAL1", "UAL2", "UAL3", "UAL4", "UAL5"];
    let mut scene = |tracks: Vec<_>, names: &[&str]| {
        let mut f = named(frame(tracks, &keys, false), names);
        let again = *f.alerts.last().unwrap();
        f.alerts.push(dif::AlertRecord { key_b: 9, ..again });
        for alert in &mut f.alerts {
            alert.start_ns = 100 - i64::from(alert.key_a);
        }
        f.alerts.last_mut().unwrap().start_ns = 99;
        let (said, rows) = drawn(&mut display, &f);
        for line in ["ALT", "RTE"] {
            let line = format!("{line} UAL1 UAL2 UAL3 +{}", names.len() - 3);
            assert!(on_strip(&display, &line), "{line}");
        }
        assert!(on_strip(&display, "SUA UAL5 000004 000003 +2"));
        (said, rows)
    };
    assert_eq!(scene(dense.clone(), &names), (vec![STRIP; 16], 0));
    assert_eq!(scene(few, &names), (vec![YES; 16], 5));
    // Four names for five aircraft: the line does not account for one of them, and which one is not
    // known, so none of the net is presented by it.
    let (said, _) = scene(dense, &names[..4]);
    for (at, outcome) in said.iter().enumerate() {
        let expected = if at % 3 == 2 || at == 15 {
            STRIP
        } else {
            NOT_DRAWN
        };
        assert_eq!(*outcome, expected, "{at}");
    }
}

// Derivation: the row holds 119 characters. The lost alert line is first when nothing fits, then
// `ALT +1`, `RTE +1` and `SUA +1`, nine characters each with the bar between. A line of 92 holds them
// all (119); from 93 on `SUA +1` is cut and its alert is not presented, from 102 on `RTE +1` too, and
// from 111 on all three.
// REQ: OA-DIF-054, OA-DSP-202
#[test]
fn an_alert_whose_line_was_cut_off_the_row_is_not_presented() {
    let mut display = display();
    let mut tracks = crowd();
    tracks.push(aircraft(9, middle(), dif::DETAIL_ALTITUDE_ONLY, 0));
    for (length, expected) in [
        (92, [STRIP; 3]),
        (93, [STRIP, STRIP, NOT_DRAWN]),
        (101, [STRIP, STRIP, NOT_DRAWN]),
        (102, [STRIP, NOT_DRAWN, NOT_DRAWN]),
        (111, [NOT_DRAWN; 3]),
    ] {
        let mut f = named(frame(tracks.clone(), &[9], false), &["UAL9"]);
        let mut lost = dif::StatusRecord {
            kind: dif::STATUS_CAPACITY,
            subject: 3,
            ..dif::StatusRecord::default()
        };
        lost.text.set(&"L".repeat(length));
        f.statuses.push(lost);
        assert_eq!(drawn(&mut display, &f).0, expected, "{length}");
    }
}
