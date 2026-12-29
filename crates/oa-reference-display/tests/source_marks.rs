//! The words of a switch-over through the display's own draw (OA-MIG-504).
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing
)]

mod common;

use common::{aircraft, display, middle};
use oa_display_interface as dif;

// Derivation: two aircraft, one of SECTOR1 on legacy and one of SECTOR2 whose source the frame does
// not state. The picture has one word for each and the line that names SECTOR2; the same frame
// without the switch-over record has none of them.
// REQ: OA-MIG-504
#[test]
fn the_picture_marks_a_legacy_flight_and_says_a_source_not_stated() {
    let (x, y) = middle();
    let sector = |text: &str| {
        let mut name = [0u8; 8];
        name[..text.len()].copy_from_slice(text.as_bytes());
        name
    };
    let tracks = [(1, x - 200, "SECTOR1"), (2, x + 200, "SECTOR2")].map(|(key, x, owner)| {
        let mut track = aircraft(key, (x, y), dif::DETAIL_FULL, 0);
        let target = track.scope.as_mut().unwrap();
        (target.held, target.owner) = (dif::HELD_OWNER, sector(owner));
        track
    });
    let record = |kind, state, text| dif::Overlay {
        kind,
        state,
        id: sector(text),
        ..dif::Overlay::default()
    };
    let mut frame = dif::PresentationFrame {
        tracks: tracks.to_vec(),
        overlays: vec![
            record(dif::OVERLAY_SECTOR, dif::SOURCE_LEGACY, "SECTOR1"),
            record(dif::OVERLAY_SECTOR, 0, "SECTOR2"),
        ],
        facts: Some(dif::PictureFacts {
            flags: dif::FACT_SURVEILLANCE,
            frozen_limit_ns: 5_000_000_000,
            ..dif::PictureFacts::default()
        }),
        ..dif::PresentationFrame::default()
    };
    let words = [
        "LEGACY",
        "NO SOURCE",
        "SOURCE NOT STATED - DO NOT WORK: SECTOR2",
    ];
    let mut display = display();
    let room = std::cell::Cell::new(0);
    let mut drawn = |frame: &dif::PresentationFrame| {
        display.draw(frame).unwrap();
        let list = display.scope_list();
        words.map(|word| {
            room.set(list.caps.texts);
            (0..list.texts.x.len())
                .filter(|&row| {
                    let start = list.texts.start[row] as usize;
                    &list.text[start..start + list.texts.len[row] as usize] == word
                })
                .count()
        })
    };
    assert_eq!(drawn(&frame), [0, 0, 0]);
    let without = room.get();
    let switch = record(dif::OVERLAY_SWITCHOVER, 0, "");
    frame.overlays.insert(0, switch);
    // Room for a word at each of the 1,024 targets is made at the first such frame, and once.
    for _ in 0..2 {
        assert_eq!(drawn(&frame), [1, 1, 1]);
        assert_eq!(room.get(), without + 1_024);
    }
}
