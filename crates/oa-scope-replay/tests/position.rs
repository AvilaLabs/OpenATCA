//! The position profile file and the startup frame check (OA-DSP-127).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::core::profile::TEXT_SIZES_TODAY;
use oa_display::core::status_strip::RegionalStripProfile;
use oa_scope_replay::position::{
    check_position_fit, parse_position_profile, position_sizes, position_style, PositionSettings,
    MAX_POSITION_PROFILE_BYTES, MAX_POSITION_PROFILE_LINES,
};

const STRIP: RegionalStripProfile = RegionalStripProfile {
    max_data_blocks: 64,
    msaw_marker_budget: None,
    final_monitor_marker_budget: None,
};

fn settings(pitch_um: u16, distance_mm: u16) -> PositionSettings {
    PositionSettings {
        pitch_um,
        distance_mm,
        brightness_pct: None,
    }
}

// REQ: OA-DSP-127
#[test]
fn a_profile_file_gives_its_three_values_and_comments_are_skipped() {
    let ok = parse_position_profile(
        "# a position\npitch_um 250\n\ndistance_mm 600\nbrightness_pct 80\n",
    );
    assert_eq!(
        ok,
        Ok(PositionSettings {
            pitch_um: 250,
            distance_mm: 600,
            brightness_pct: Some(80)
        })
    );
    let no_brightness = parse_position_profile("pitch_um 250\ndistance_mm 600").unwrap();
    assert_eq!(no_brightness.brightness_pct, None);
}

// REQ: OA-DSP-127
#[test]
fn every_unknown_repeated_or_bad_line_is_refused_with_its_line_number() {
    let e = |text: &str| parse_position_profile(text).unwrap_err();
    assert_eq!(
        e("pitch_um 250\nfocus 3\n"),
        "position profile line 2: unknown key focus"
    );
    assert_eq!(
        e("pitch_um 250\ndistance_mm 600\npitch_um 250\n"),
        "position profile line 3: pitch_um repeated"
    );
    assert_eq!(
        e("pitch_um 25x\n"),
        "position profile line 1: bad value for pitch_um"
    );
    assert_eq!(
        e("pitch_um 70000\n"),
        "position profile line 1: bad value for pitch_um"
    );
    assert_eq!(
        e("pitch_um -3\n"),
        "position profile line 1: bad value for pitch_um"
    );
    assert_eq!(
        e("pitch_um\n"),
        "position profile line 1: expected `key value`"
    );
    assert_eq!(e("pitch_um 250\n"), "position profile: distance_mm missing");
    assert_eq!(e("distance_mm 600\n"), "position profile: pitch_um missing");
}

// REQ: OA-DSP-127
#[test]
fn the_file_is_bounded_in_bytes_and_in_lines() {
    let at_limit = format!(
        "pitch_um 250\ndistance_mm 600\n{}",
        "#".repeat(MAX_POSITION_PROFILE_BYTES - 29)
    );
    assert_eq!(at_limit.len(), MAX_POSITION_PROFILE_BYTES);
    assert!(parse_position_profile(&at_limit).is_ok());
    let over = format!("{at_limit}#");
    assert!(parse_position_profile(&over)
        .unwrap_err()
        .contains("513 bytes"));
    let mut lines = String::from("pitch_um 250\ndistance_mm 600\n");
    while lines.lines().count() < MAX_POSITION_PROFILE_LINES {
        lines.push_str("#\n");
    }
    assert!(parse_position_profile(&lines).is_ok());
    lines.push_str("#\n");
    assert_eq!(
        parse_position_profile(&lines).unwrap_err(),
        "position profile line 17: more than 16 lines"
    );
}

// REQ: OA-DSP-127
#[test]
fn ranges_are_checked_by_name_and_sizes_follow_the_profile() {
    assert!(position_sizes(&settings(49, 600))
        .unwrap_err()
        .contains("PitchOutOfRange(49)"));
    assert!(position_sizes(&settings(250, 299))
        .unwrap_err()
        .contains("DistanceOutOfRange(299)"));
    let mut b = settings(250, 600);
    b.brightness_pct = Some(65);
    assert!(position_sizes(&b).unwrap_err().contains("BelowFloor(65)"));
    // 350 um at 500 mm is the reference profile: today's block size, and the strip's safety rows,
    // which were raised from 8 to the 10 px the quick-read minimum needs (OA-DIF-030) and so are
    // today's size already.
    let reference = position_sizes(&settings(350, 500)).unwrap();
    assert_eq!(reference.block, TEXT_SIZES_TODAY.block);
    assert_eq!(
        (reference.strip_safety, TEXT_SIZES_TODAY.strip_safety),
        (10, 10)
    );
    // 250 um at 600 mm needs 17 px for the quick-read rows (600 * 7000 / 1000 / 250 = 16.8).
    let sizes = position_sizes(&settings(250, 600)).unwrap();
    assert_eq!(sizes.block, 17);
    let style = position_style(
        &settings(250, 600),
        oa_display::core::traffic::DEFAULT_STYLE,
    )
    .unwrap();
    assert_eq!(style.block_px, 17);
}

// REQ: OA-DSP-127
#[test]
fn a_frame_that_cannot_hold_the_rows_is_refused_with_the_row_and_the_largest_size_that_fits() {
    let sizes = position_sizes(&settings(250, 600)).unwrap();
    // A frame exactly at the need passes; one pixel under in either direction does not.
    let need = oa_display::core::fit::frame_minimum(&sizes, STRIP).unwrap();
    assert!(check_position_fit(&sizes, STRIP, need.width_px, need.height_px).is_ok());
    let low = check_position_fit(&sizes, STRIP, need.width_px, need.height_px - 1).unwrap_err();
    assert!(
        low.starts_with("position profile does not fit the frame: the "),
        "{low}"
    );
    assert!(low.contains(&format!("{} px", need.height_px - 1)), "{low}");
    assert!(
        low.contains("the largest data block size that fits is "),
        "{low}"
    );
    assert!(check_position_fit(&sizes, STRIP, need.width_px - 1, need.height_px).is_err());
    // Not even today's sizes fit a tiny frame.
    let tiny = check_position_fit(&sizes, STRIP, 100, 100).unwrap_err();
    assert!(
        tiny.contains("not even today's sizes fit this frame"),
        "{tiny}"
    );
    // Today's sizes pass at today's own minimum.
    let today = oa_display::core::fit::frame_minimum(&TEXT_SIZES_TODAY, STRIP).unwrap();
    assert!(check_position_fit(&TEXT_SIZES_TODAY, STRIP, today.width_px, today.height_px).is_ok());
}

// The old 800 x 600 frame (the session's own is 1200 x 604 now) is under the legend strip's 912 px
// at today's own sizes, so a profile is refused there with that said; at 3840 x 2160 the 17 px profile fits.
// REQ: OA-DSP-127
#[test]
fn the_800_by_600_frame_does_not_hold_even_todays_sizes_and_3840_by_2160_holds_17_px() {
    let sizes = position_sizes(&settings(250, 600)).unwrap();
    let e = check_position_fit(&sizes, STRIP, 800, 600).unwrap_err();
    assert_eq!(
        e,
        "position profile does not fit the frame: the legend strip needs 912 x 104 px and the frame is 800 x 600 px; not even today's sizes fit this frame"
    );
    // The status strip needs 1200 px at today's sizes and grows with the text size, so a 1280 px
    // frame holds only today's 10 px (it held 13 px when the strip needed 778).
    let e = check_position_fit(&sizes, STRIP, 1280, 768).unwrap_err();
    assert!(
        e.ends_with("the largest data block size that fits is 10 px"),
        "{e}"
    );
    // At 17 px the strip needs 1200 px scaled to the size, 2033 px: a 1920 px frame holds 16 px, and
    // the 3840 x 2160 frame of the real screens holds the 17 px profile.
    let e = check_position_fit(&sizes, STRIP, 1920, 1080).unwrap_err();
    assert!(
        e.ends_with("the largest data block size that fits is 16 px"),
        "{e}"
    );
    let e = check_position_fit(&sizes, STRIP, 2032, 2160).unwrap_err();
    assert!(
        e.contains("the regional status strip needs 2033 x 411 px"),
        "{e}"
    );
    assert_eq!(check_position_fit(&sizes, STRIP, 2033, 2160), Ok(()));
    assert_eq!(check_position_fit(&sizes, STRIP, 3840, 2160), Ok(()));
}
