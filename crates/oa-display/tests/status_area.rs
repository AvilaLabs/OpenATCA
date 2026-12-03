//! The status area: its rows, its fixed place and its values that are not known.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::list::*;
use oa_display::palette;
use oa_display::project::projection_new;
use oa_display::status_area::*;
use oa_display::text::text_str;

fn inputs() -> StatusAreaInputs {
    StatusAreaInputs {
        utc_seconds_of_day: Some(15 * 3600 + 23 * 60 + 7),
        range_nm: 30,
        altimeter_hundredths: Some(2992),
        filter_low_hundreds: Some(50),
        filter_high_hundreds: Some(400),
        surveillance: SurveillanceState::Normal,
        unowned_tracks: 0,
    }
}

fn rows(i: &StatusAreaInputs) -> Vec<String> {
    status_area_rows(i)
        .iter()
        .map(|b| text_str(b).to_string())
        .collect()
}

// REQ: OA-DSP-025, OA-DSP-109
#[test]
fn the_rows_are_the_time_range_altimeter_filter_surveillance_and_unowned_count() {
    assert_eq!(
        rows(&inputs()),
        [
            "1523 07",
            "RNG 30 NM",
            "ALTIM 29.92",
            "FILTER 050-400",
            "SURV NORMAL",
            "UNOWNED 0"
        ]
    );
    // Midnight, one second before the day ends, and a one-digit altimeter fraction.
    let mut i = inputs();
    i.utc_seconds_of_day = Some(0);
    i.altimeter_hundredths = Some(3001);
    i.unowned_tracks = 12;
    assert_eq!(rows(&i)[0], "0000 00");
    assert_eq!(rows(&i)[2], "ALTIM 30.01");
    assert_eq!(rows(&i)[5], "UNOWNED 12");
    i.utc_seconds_of_day = Some(86_399);
    assert_eq!(rows(&i)[0], "2359 59");
}

// REQ: OA-DSP-025, OA-DSP-109
#[test]
fn a_value_that_is_not_known_is_dashes_and_never_a_normal_one() {
    let mut i = inputs();
    i.utc_seconds_of_day = None;
    i.altimeter_hundredths = None;
    i.filter_low_hundreds = None;
    i.surveillance = SurveillanceState::Unknown;
    assert_eq!(
        rows(&i),
        [
            "---- --",
            "RNG 30 NM",
            "ALTIM --.--",
            "FILTER ----400",
            "SURV --",
            "UNOWNED 0"
        ]
    );
    i.filter_high_hundreds = None;
    assert_eq!(rows(&i)[3], "FILTER NONE");
    // A time that is not a time of day is not drawn as one.
    i.utc_seconds_of_day = Some(86_400);
    assert_eq!(rows(&i)[0], "---- --");
}

// REQ: OA-DSP-025
#[test]
fn the_area_is_at_the_same_place_in_every_state_and_only_a_failure_is_in_the_alert_colour() {
    let proj = projection_new(419_786_000, -879_048_000, 30.0, 800, 600, 104).unwrap();
    let draw = |i: &StatusAreaInputs| {
        let mut l = list_new(status_area_caps()).unwrap();
        build_status_area(&mut l, &proj, i).unwrap();
        assert!(!l.faulted);
        l
    };
    let normal = draw(&inputs());
    let mut worse = inputs();
    worse.utc_seconds_of_day = None;
    worse.surveillance = SurveillanceState::Failed;
    worse.unowned_tracks = 99;
    let failed = draw(&worse);
    assert_eq!(normal.texts.x.len(), STATUS_ROWS);
    // Right-aligned 8 px from the right edge, rows 14 px apart from 8 px under the legend strip.
    for l in [&normal, &failed] {
        for k in 0..STATUS_ROWS {
            assert_eq!(l.texts.x[k], (800 - 8) * 16);
            assert_eq!(l.texts.y[k], (104 + 8 + 14 * k as i32) * 16);
            assert_eq!(l.texts.align[k], ALIGN_RIGHT);
        }
    }
    assert!(normal.texts.colour.iter().all(|&c| c == palette::TEXT));
    let alert: Vec<usize> = (0..STATUS_ROWS)
        .filter(|&k| failed.texts.colour[k] == palette::ALERT)
        .collect();
    assert_eq!(alert, [4]);
}

// REQ: OA-DSP-122
#[test]
fn the_rows_are_drawn_at_the_size_given_and_today_is_the_no_argument_form() {
    use oa_display::profile::{TextSizes, TEXT_SIZES_TODAY};
    let proj = projection_new(419_786_000, -879_048_000, 30.0, 800, 600, 104).unwrap();
    let draw = |sizes: Option<&TextSizes>| {
        let mut l = list_new(status_area_caps()).unwrap();
        match sizes {
            Some(s) => build_status_area_with(&mut l, &proj, &inputs(), s).unwrap(),
            None => build_status_area(&mut l, &proj, &inputs()).unwrap(),
        }
        l
    };
    let none = draw(None);
    let today = draw(Some(&TEXT_SIZES_TODAY));
    assert_eq!(none.texts.size, [10; STATUS_ROWS]);
    assert_eq!(none.texts.size, today.texts.size);
    assert_eq!(none.texts.y, today.texts.y);
    let big = draw(Some(&TextSizes {
        status_area: 17,
        ..TEXT_SIZES_TODAY
    }));
    assert_eq!(big.texts.size, [17; STATUS_ROWS]);
}

// REQ: OA-DSP-122
#[test]
fn the_rows_at_a_given_top_are_the_plain_rows_moved_to_it() {
    let proj = projection_new(419_786_000, -879_048_000, 30.0, 800, 600, 104).unwrap();
    let draw = |top: Option<i32>| {
        let mut l = list_new(status_area_caps()).unwrap();
        match top {
            Some(t) => build_status_area_at(&mut l, &proj, &inputs(), t).unwrap(),
            None => build_status_area(&mut l, &proj, &inputs()).unwrap(),
        }
        l
    };
    let plain = draw(None);
    assert_eq!(plain.texts.y.len(), STATUS_ROWS);
    let moved = draw(Some(300));
    assert_eq!(moved.texts.x, plain.texts.x);
    let first = plain.texts.y[0];
    for (a, b) in moved.texts.y.iter().zip(&plain.texts.y) {
        assert_eq!(a - moved.texts.y[0], b - first);
    }
    assert_eq!(draw(Some(301)).texts.y[0] - moved.texts.y[0], 16);
}

// REQ: OA-DSP-122
#[test]
fn the_rows_at_a_given_top_and_size_start_there_at_that_size() {
    use oa_display::profile::{TextSizes, TEXT_SIZES_TODAY};
    let proj = projection_new(419_786_000, -879_048_000, 30.0, 800, 600, 104).unwrap();
    let sizes = TextSizes {
        status_area: 17,
        ..TEXT_SIZES_TODAY
    };
    let mut l = list_new(status_area_caps()).unwrap();
    build_status_area_at_with(&mut l, &proj, &inputs(), 300, &sizes).unwrap();
    assert_eq!(l.texts.size, [17; STATUS_ROWS]);
    let mut one_lower = list_new(status_area_caps()).unwrap();
    build_status_area_at_with(&mut one_lower, &proj, &inputs(), 301, &sizes).unwrap();
    assert_eq!(one_lower.texts.y[0] - l.texts.y[0], 16);
}
