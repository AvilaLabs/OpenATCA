//! The session clock, the furniture layout, the strip notice's alert-end line and the placing of
//! the lost-surveillance notice, each at its exact values.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use oa_display::core::list::{list_new, push_text, ListCaps, ALIGN_LEFT};
use oa_display::core::project::projection_new;

// REQ: OA-DSP-094
#[test]
fn the_session_clock_is_the_time_of_the_last_cutoff_and_none_before_the_first() {
    let mut s = new_surveillance();
    assert_eq!(surveillance_clock_ns(&s), None);
    surveillance_begin(&mut s, SECOND_NS).expect("begin scan");
    assert_eq!(surveillance_clock_ns(&s), Some(SECOND_NS));
    surveillance_finish(&mut s, None).expect("frame");
    assert_eq!(surveillance_clock_ns(&s), Some(SECOND_NS));
    surveillance_begin(&mut s, 3 * SECOND_NS).expect("begin the next scan");
    assert_eq!(surveillance_clock_ns(&s), Some(3 * SECOND_NS));
}

// Derivation: at today's sizes the alert lists' pitch is 16 px and the top inset 0. The MSAW list
// is its heading and 8 rows: 0 + 8 + 9 * 16 = 152; the CA list is its heading, doubt note and 8
// rows: 0 + 8 + 10 * 16 = 168. The coast list and the status area stand 4 px below them.
// REQ: OA-DSP-094
#[test]
fn the_furniture_stands_4_px_below_the_alert_lists_at_today_s_sizes() {
    let layout = furniture_layout_with(0, &TEXT_SIZES_TODAY);
    assert_eq!((layout.coast_top_px, layout.status_top_px), (156, 172));
    // A top inset moves both by exactly the inset.
    let lower = furniture_layout_with(30, &TEXT_SIZES_TODAY);
    assert_eq!((lower.coast_top_px, lower.status_top_px), (186, 202));
    let same = furniture_layout(0);
    assert_eq!(
        (same.coast_top_px, same.status_top_px),
        (layout.coast_top_px, layout.status_top_px)
    );
}

fn notice_session() -> Surveillance {
    let mut s = loss_session(4);
    loss_frame(&mut s, 1, &[(0, 1)]);
    s
}

fn row_texts(s: &Surveillance) -> Vec<String> {
    surveillance_text_rows(s)
        .unwrap()
        .into_iter()
        .map(|row| row.text)
        .collect()
}

// REQ: OA-DSP-096, OA-CA-061
#[test]
fn the_alert_end_line_leads_a_raised_alt_row_only_when_there_are_ends_not_audited() {
    for (unaudited, lead) in [(2u64, Some("ALERT END NOT AUDITED 2")), (0, None)] {
        let mut s = notice_session();
        s.notice_alt = vec!["UAL1".to_owned()];
        append_data_block_notice_with(&mut s, unaudited).expect("the notice fits");
        let rows = row_texts(&s);
        let drawn: Vec<_> = rows.iter().filter(|text| text.contains("ALT")).collect();
        let expected = match lead {
            Some(lead) => format!("{lead} | ALT UAL1"),
            None => "ALT UAL1".to_owned(),
        };
        assert_eq!(drawn, [&expected], "{unaudited}");
    }
}

fn changed_names(lengths: [usize; 3]) -> Vec<String> {
    lengths
        .iter()
        .zip(['A', 'B', 'C'])
        .map(|(len, letter)| letter.to_string().repeat(*len))
        .collect()
}

// Derivation: the track-loss row holds 119 characters. With only the alert-end line leading it
// ("ALERT END NOT AUDITED 2", 23 characters, and its " | ", 3) the route lines have 119 - 26 = 93.
// "RTE ENDED" + three names + " ROUTE CHANGED" (14) is 9 + 1 + 22 + 1 + 22 + 1 + 23 + 14 = 93 and fits
// whole; with a name one longer it is 94 and gives up its last name (`+1`).
// REQ: OA-DSP-096, OA-CA-061
#[test]
fn the_route_lines_have_what_the_alert_end_line_and_its_separator_leave() {
    let row_with = |lengths: [usize; 3]| {
        let mut s = notice_session();
        s.notice_route = Some(crate::route_conform::RouteStatus {
            changed: changed_names(lengths),
            ..Default::default()
        });
        append_data_block_notice_with(&mut s, 2).expect("the notice fits");
        row_texts(&s)
            .into_iter()
            .find(|text| text.starts_with("ALERT END NOT AUDITED 2"))
            .expect("the row is drawn")
    };
    let a22 = "A".repeat(22);
    let (b22, c23) = ("B".repeat(22), "C".repeat(23));
    let exact = format!("ALERT END NOT AUDITED 2 | RTE ENDED {a22} {b22} {c23} ROUTE CHANGED");
    assert_eq!(exact.len(), 26 + 93);
    assert_eq!(row_with([22, 22, 23]), exact);
    let over = format!(
        "ALERT END NOT AUDITED 2 | RTE ENDED {} {} +1 ROUTE CHANGED",
        "A".repeat(23),
        "B".repeat(22)
    );
    assert_eq!(row_with([23, 22, 23]), over);
}

fn lost_list() -> DisplayList {
    list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 16,
        text_bytes: 1024,
    })
    .unwrap()
}

/// Where the notice stands, its top in pixels, when the list holds `rows` of
/// `(x in px, y in px, size, layer, characters)` (left aligned) and the scope is 616 wide, `height`
/// high with 20 px of inset.
fn notice_top(rows: &[(i32, i32, u8, u8, usize)], height: u32, lost_size: u8) -> i32 {
    let mut list = lost_list();
    for &(x, y, size, layer, chars) in rows {
        push_text(
            &mut list,
            (x * 16, y * 16),
            size,
            ALIGN_LEFT,
            1,
            layer,
            &"X".repeat(chars),
        )
        .unwrap();
    }
    let proj = projection_new(0, 0, 10.0, 616, height, 20).unwrap();
    let sizes = TextSizes {
        surveillance_lost: lost_size,
        ..TEXT_SIZES_TODAY
    };
    append_lost_notice(&mut list, &proj, &sizes, (0, 0)).expect("the notice is drawn");
    let row = (0..list.texts.x.len())
        .find(|&row| text_at(&list, row) == "SURVEILLANCE LOST")
        .expect("the notice is drawn");
    assert_eq!(list.texts.x[row], 308 * 16, "centred");
    list.texts.y[row] / 16
}

// Derivation, for all of these: a scope 616 wide, 150 high, with 20 px of inset; the notice is
// 24 px, so it is 17 * 24 = 408 px wide and, with its 2 px margins, 29 + 4 px high, with its step
// line (12 px, 20 characters, 240 px wide, 7 px under the word's box) under it, a unit 24 + 7 + 12 =
// 43 px high that must fit above the foot of the scope to be moved. Centred its top is (20 + 150) / 2
// - 12 = 73 and the word spans x 106 to 108 + 408 + 2; its ink starts at x 108. A row that moves it
// to 92 leaves 92 + 43 = 135, inside the 150. The lists' first row stands at 20 + 8 = 28 px and the rows
// are 16 px apart; a row of 10 px text is 12 px high with 2 px margins, and a row of `c`
// characters at x 8 spans 10 * c px, so its ink ends at x 8 + 10 * c.
const LIST_SIZE: u8 = 10;
const LIST_LAYER: u8 = 15;
const CENTRED: i32 = 73;

// REQ: OA-DSP-094
#[test]
fn a_list_row_the_notice_covers_moves_it_below_the_lowest_such_row() {
    // Row 3 stands at 28 + 48 = 76 and 11 characters reach x 118, past the notice's 108: covered.
    // The notice goes 2 px below the row's padded bottom, 76 + 12 + 2 = 90, so to 92.
    assert_eq!(
        notice_top(&[(8, 76, LIST_SIZE, LIST_LAYER, 11)], 150, 24),
        92
    );
    // The lowest of two covered rows decides, whichever is drawn first.
    for rows in [
        [
            (8, 76, LIST_SIZE, LIST_LAYER, 11),
            (8, 60, LIST_SIZE, LIST_LAYER, 11),
        ],
        [
            (8, 60, LIST_SIZE, LIST_LAYER, 11),
            (8, 76, LIST_SIZE, LIST_LAYER, 11),
        ],
    ] {
        assert_eq!(notice_top(&rows, 150, 24), 92);
    }
}

// REQ: OA-DSP-094
#[test]
fn a_row_that_only_touches_the_notice_does_not_move_it() {
    // 10 characters end at x 108, where the notice's ink starts: not covered.
    assert_eq!(
        notice_top(&[(8, 76, LIST_SIZE, LIST_LAYER, 10)], 150, 24),
        CENTRED
    );
}

// Derivation: on a scope 162 high the notice's top is (20 + 162) / 2 - 12 = 79 and its ink ends at
// 79 + 29 = 108. Row 5 stands at 28 + 80 = 108, where the ink ends: not covered. Were it covered
// the notice would go to 108 + 12 + 2 + 2 = 124 and fit (124 + 24 = 148 is within 162).
// REQ: OA-DSP-094
#[test]
fn a_row_that_starts_where_the_notice_ends_does_not_move_it() {
    assert_eq!(
        notice_top(&[(8, 108, LIST_SIZE, LIST_LAYER, 11)], 162, 24),
        79
    );
    // Row 4 is one list row higher, 16 px, and covered: the notice goes below it, to 92 + 16.
    assert_eq!(
        notice_top(&[(8, 92, LIST_SIZE, LIST_LAYER, 11)], 162, 24),
        108
    );
}

// REQ: OA-DSP-094
#[test]
fn only_the_rows_of_the_alert_lists_move_the_notice() {
    let covered = (8, 76, LIST_SIZE, LIST_LAYER, 11);
    assert_eq!(notice_top(&[covered], 150, 24), 92);
    // A row that is not at a list's column, in another size, on another layer, or between two of
    // the lists' rows is not theirs.
    assert_eq!(
        notice_top(&[(20, 76, LIST_SIZE, LIST_LAYER, 11)], 150, 24),
        CENTRED
    );
    assert_eq!(notice_top(&[(8, 76, 11, LIST_LAYER, 11)], 150, 24), CENTRED);
    assert_eq!(notice_top(&[(8, 76, LIST_SIZE, 14, 11)], 150, 24), CENTRED);
    assert_eq!(
        notice_top(&[(8, 84, LIST_SIZE, LIST_LAYER, 11)], 150, 24),
        CENTRED
    );
}

// Derivation: at 3 px the notice is 17 * 3 = 51 wide and its line height is the greater of its
// pitch (3 + 2 = 5) and the glyph's own 3 * 7 / 6 + 1 = 4, so it is 5 high; with the 7 px gap and
// the 12 px step line the unit is 22 px high. On a scope 100 high its top is centred at
// (20 + 100) / 2 - 3 / 2 = 59 and its ink ends at 64. Row 2 stands at 28 + 32 = 60 and 30
// characters reach x 308, past the notice's 283: covered by one pixel of height. It goes to
// 60 + 12 + 2 + 2 = 76, where the unit ends at 98, inside the 100. Row 3 stands at 76 px and
// clears the word, but the step line (ink from 59 + 3 + 7 = 69 to 83, x 188 to 428) is covered by
// it, and the unit would have to go to 92, ending at 114: past the foot, so it stays centred at 59.
// REQ: OA-DSP-094
#[test]
fn a_small_notice_is_as_high_as_its_pitch_and_a_row_one_pixel_into_it_covers_it() {
    assert_eq!(
        notice_top(&[(8, 60, LIST_SIZE, LIST_LAYER, 30)], 100, 3),
        76
    );
    // Row 3 stands at 76 px and clears the word but covers the step line, and the unit has no room
    // below it, so it stays centred.
    assert_eq!(
        notice_top(&[(8, 76, LIST_SIZE, LIST_LAYER, 30)], 100, 3),
        59
    );
}
