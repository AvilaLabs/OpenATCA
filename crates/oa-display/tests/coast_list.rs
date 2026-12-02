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
    let proj = projection_new(ORD.0, ORD.1, 30.0, 800, 600, 104).unwrap();
    let mut l = list_new(coast_caps()).unwrap();
    let st = build_coast_list(&mut l, &proj, entries).unwrap();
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

// REQ: OA-DSP-091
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

// REQ: OA-DSP-091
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

// REQ: OA-DSP-091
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

// REQ: OA-DSP-091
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

// REQ: OA-DSP-091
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

// REQ: OA-DSP-091
#[test]
fn the_capacity_holds_the_longest_list() {
    let caps = coast_caps();
    assert_eq!(caps.texts, MAX_COAST_ROWS + 2);
    // Every row at its longest: eight characters of callsign and a long time.
    let entries: Vec<CoastEntry> = (0..20).map(|k| entry("ABCDEFGH", k, Some(299))).collect();
    let (rows, st) = draw(&entries);
    assert_eq!(rows.len(), MAX_COAST_ROWS + 2);
    assert_eq!(st.more, 20 - MAX_COAST_ROWS as u32);
}
