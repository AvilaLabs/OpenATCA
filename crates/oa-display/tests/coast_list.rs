//! The coast list: heading, rows, order, the five-minute limit and the overflow count.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::coast_list::*;
use oa_display::list::*;
use oa_display::palette;
use oa_display::project::projection_new;
use oa_display::traffic::LAYER_BLOCK;

const ORD: (i32, i32) = (419_786_000, -879_048_000);

fn callsign(s: &str) -> [u8; 8] {
    let mut c = [0u8; 8];
    for (d, b) in c.iter_mut().zip(s.bytes()) {
        *d = b;
    }
    c
}

fn entry(call: &str, addr: u32, age_s: Option<u32>) -> CoastEntry {
    CoastEntry {
        callsign: callsign(call),
        addr,
        callsign_conflict: false,
        age_s,
    }
}

/// One drawn row: text, x, y, colour, layer.
type Row = (String, i32, i32, u8, u8);

/// The rows of a list built from `entries`, as (text, x, y, colour, layer), and its stats.
fn draw(entries: &[CoastEntry]) -> (Vec<Row>, CoastListStats) {
    draw_with(entries, 0)
}

fn draw_with(entries: &[CoastEntry], omitted: u32) -> (Vec<Row>, CoastListStats) {
    let proj = projection_new(ORD.0, ORD.1, 30.0, 800, 600, 104).unwrap();
    let mut l = list_new(coast_caps()).unwrap();
    let st = build_coast_list(&mut l, &proj, entries, omitted).unwrap();
    assert!(!l.faulted);
    let rows = (0..l.texts.x.len())
        .map(|i| {
            let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
            (
                l.text[s..s + n].to_string(),
                l.texts.x[i],
                l.texts.y[i],
                l.texts.colour[i],
                l.texts.layer[i],
            )
        })
        .collect();
    (rows, st)
}

/// A row of the list: the name padded to eight, a space, the time.
fn row(name: &str, time: &str) -> String {
    format!("{name:<8} {time}")
}

fn s(text: &str) -> String {
    text.to_string()
}

fn texts(rows: &[Row]) -> Vec<String> {
    rows.iter().map(|r| r.0.clone()).collect()
}

// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn an_empty_list_still_says_so_at_its_fixed_place() {
    let (rows, st) = draw(&[]);
    assert_eq!(texts(&rows), [s("COAST 0")]);
    // 8 px from the left edge, 8 px under the legend strip (inset 104), in the text colour.
    assert_eq!(
        (rows[0].1, rows[0].2, rows[0].3, rows[0].4),
        (8 * 16, 112 * 16, palette::TEXT, LAYER_BLOCK)
    );
    assert_eq!(st, CoastListStats::default());
}

// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn a_row_is_the_callsign_and_the_time_since_the_last_update() {
    let (rows, st) = draw(&[entry("UAL123", 1, Some(65)), entry("DAL9", 2, Some(5))]);
    // Youngest first; the name is padded to eight so the times line up.
    assert_eq!(
        texts(&rows),
        [s("COAST 2"), row("DAL9", "0:05"), row("UAL123", "1:05")]
    );
    // One row below the other, 14 px apart.
    assert_eq!(rows[1].2 - rows[0].2, 14 * 16);
    assert_eq!(rows[2].2 - rows[1].2, 14 * 16);
    assert_eq!((rows[1].1, rows[2].1), (8 * 16, 8 * 16));
    assert_eq!((st.listed, st.shown, st.more, st.expired), (2, 2, 0, 0));
}

// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn a_track_is_listed_for_five_minutes_and_not_after() {
    assert_eq!(COAST_LISTED_S, 300);
    let (rows, st) = draw(&[entry("A1", 1, Some(300)), entry("B2", 2, Some(301))]);
    assert_eq!(texts(&rows), [s("COAST 1"), row("A1", "5:00")]);
    assert_eq!((st.listed, st.expired), (1, 1));
    // An age that is not known is listed, last, never expired.
    let (rows, st) = draw(&[entry("C3", 3, None), entry("D4", 4, Some(10))]);
    assert_eq!(
        texts(&rows),
        [s("COAST 2"), row("D4", "0:10"), row("C3", "--:--")]
    );
    assert_eq!((st.listed, st.expired), (2, 0));
}

// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn entries_of_one_age_are_ordered_by_address_and_beyond_the_rows_are_counted() {
    let mut entries = Vec::new();
    for k in 0..(MAX_COAST_ROWS as u32 + 3) {
        // Ages 0 to 10 s, the oldest first in the input.
        entries.push(entry("X", 100 - k, Some(10 - k)));
    }
    let (rows, st) = draw(&entries);
    assert_eq!(rows.len(), 1 + MAX_COAST_ROWS + 1);
    assert_eq!(rows[0].0, "COAST 11");
    // The eight youngest, youngest first.
    for (k, shown) in rows[1..=MAX_COAST_ROWS].iter().enumerate() {
        assert_eq!(shown.0, row("X", &format!("0:{k:02}")));
    }
    assert_eq!(rows.last().unwrap().0, "+3 MORE");
    assert_eq!(
        (st.listed, st.shown, st.more),
        (11, MAX_COAST_ROWS as u32, 3)
    );
    // The same age: the lower address first.
    let (rows, _) = draw(&[entry("B", 2, Some(7)), entry("A", 1, Some(7))]);
    assert_eq!(texts(&rows)[1..], [row("A", "0:07"), row("B", "0:07")]);
}

// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn a_track_with_no_callsign_or_two_is_named_by_its_address() {
    let mut conflict = entry("UAL1", 0xABC, Some(1));
    conflict.callsign_conflict = true;
    let (rows, _) = draw(&[entry("", 0xA1B2C3, Some(2)), conflict]);
    assert_eq!(
        texts(&rows),
        [s("COAST 2"), row("000ABC", "0:01"), row("A1B2C3", "0:02")]
    );
}

// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn the_capacity_holds_the_longest_list() {
    let caps = coast_caps();
    assert_eq!(caps.texts, MAX_COAST_ROWS + 2);
    assert_eq!(COAST_LIST_MAX_DRAWN_ROWS, caps.texts);
    // Every row at its longest: eight characters of callsign and a long time.
    let entries: Vec<CoastEntry> = (0..20).map(|k| entry("ABCDEFGH", k, Some(299))).collect();
    let (rows, st) = draw(&entries);
    assert_eq!(rows.len(), MAX_COAST_ROWS + 2);
    assert_eq!(st.more, 20 - MAX_COAST_ROWS as u32);
}

// Tracks the caller could not hand over are counted: listed, and on the last row.
// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn tracks_the_caller_left_out_for_want_of_room_are_counted() {
    let (rows, st) = draw_with(&[entry("A", 1, Some(1))], 4);
    assert_eq!(texts(&rows), [s("COAST 5"), row("A", "0:01"), s("+4 MORE")]);
    assert_eq!((st.listed, st.shown, st.more), (5, 1, 4));
}

// A younger entry that comes after an older one goes before it, one that comes after younger ones
// stays after them, and of two the same in age and address the first one given stays first.
// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn rows_are_in_order_of_age_whatever_order_the_entries_come_in() {
    let ages = |entries: &[CoastEntry]| {
        let (rows, _) = draw(entries);
        texts(&rows)[1..].to_vec()
    };
    let (a, b, c) = (
        entry("A", 1, Some(10)),
        entry("B", 2, Some(20)),
        entry("C", 3, Some(30)),
    );
    let want = [row("A", "0:10"), row("B", "0:20"), row("C", "0:30")];
    for order in [
        [a, b, c],
        [a, c, b],
        [b, a, c],
        [b, c, a],
        [c, a, b],
        [c, b, a],
    ] {
        assert_eq!(ages(&order), want, "{order:?}");
    }
    // The same age and the same address: the first given stays first.
    let first = entry("FIRST", 5, Some(7));
    let second = entry("SECOND", 5, Some(7));
    assert_eq!(
        ages(&[first, second]),
        [row("FIRST", "0:07"), row("SECOND", "0:07")]
    );
}

// The list's room is its heading, its rows and the overflow row, each at the most a row holds.
// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn the_capacity_is_the_heading_the_rows_and_the_overflow_row() {
    let caps = coast_caps();
    assert_eq!(caps.texts, 10);
    assert_eq!(caps.text_bytes, 240);
}

// Derivation: at size 17 the rows are 22 px apart (14 + 7 * 7 / 6), the first 104 + 8 px under the
// top, each drawn at 17; at size 10 and with the no-size form they are today's 14 px apart.
// REQ: OA-DSP-129
#[test]
fn the_rows_are_drawn_at_the_size_given_on_the_pitch_that_follows_it() {
    use oa_display::profile::{TextSizes, TEXT_SIZES_TODAY};
    let entries: Vec<CoastEntry> = (0..3).map(|i| entry("ABC1", 0xA000 + i, Some(i))).collect();
    let proj = projection_new(ORD.0, ORD.1, 30.0, 800, 600, 104).unwrap();
    let draw_at = |sizes: Option<&TextSizes>| {
        let mut l = list_new(coast_caps()).unwrap();
        match sizes {
            Some(s) => build_coast_list_with(&mut l, &proj, &entries, 0, s).unwrap(),
            None => build_coast_list(&mut l, &proj, &entries, 0).unwrap(),
        };
        l
    };
    let none = draw_at(None);
    let today = draw_at(Some(&TEXT_SIZES_TODAY));
    assert_eq!(none.texts.y, today.texts.y);
    assert_eq!(none.texts.size, [10; 4]);
    assert_eq!(none.texts.y, [112 * 16, 126 * 16, 140 * 16, 154 * 16]);
    let big = draw_at(Some(&TextSizes {
        coast_list: 17,
        ..TEXT_SIZES_TODAY
    }));
    assert_eq!(big.texts.size, [17; 4]);
    assert_eq!(big.texts.y, [112 * 16, 134 * 16, 156 * 16, 178 * 16]);
    assert_eq!(coast_list_pitch_px(10), Some(14));
    assert_eq!(coast_list_pitch_px(17), Some(22));
}
