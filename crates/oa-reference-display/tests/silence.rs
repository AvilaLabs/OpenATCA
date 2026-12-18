//! The reference display's silence notice (OA-DIF-047): what it says in each state, that it stands
//! over every layer of the scope however full or hostile the scope's list is, and that it counts
//! the entries it shows as not confirmed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_display::core::list::{
    list_new, push_line, push_rect, push_text, DisplayList, ListCaps, ALIGN_LEFT,
};
use oa_display::core::palette::{self, PALETTE};
use oa_display::core::raster::{rasterize, rasterize_over_in, FrameSpec};
use oa_display_interface as dif;
use oa_reference_display::silence::{
    silence_screen_entry, silence_screen_new, silence_screen_refresh, silence_screen_take,
    silence_screen_text, SilenceScreen,
};

const S: u64 = 1_000_000_000;

fn frame(sequence: u64, limit_ns: i64) -> dif::PresentationFrame {
    let mut f = dif::PresentationFrame::default();
    f.header.sequence = sequence;
    f.facts = Some(dif::PictureFacts {
        frozen_limit_ns: limit_ns,
        ..dif::PictureFacts::default()
    });
    f
}

fn words_at(screen: &mut SilenceScreen, now: u64) -> String {
    silence_screen_refresh(screen, now).unwrap();
    silence_screen_text(screen).to_owned()
}

// REQ: OA-DIF-047
#[test]
fn the_notice_is_empty_while_live_states_the_age_when_silent_and_no_picture_before_any_frame() {
    // Derivation: a frame at 10 s with the default 5 s limit is live until 15 s; at 17.95 s the age
    // is 7.95 s, written 7.9; a display that has taken no frame says no picture at any time.
    let mut screen = silence_screen_new(1200).unwrap();
    assert!(words_at(&mut screen, 0).contains("NO PICTURE - NO FRAME RECEIVED"));
    assert!(silence_screen_take(
        &mut screen,
        10 * S,
        &frame(1, 5 * S as i64)
    ));
    assert_eq!(words_at(&mut screen, 10 * S), "");
    assert_eq!(words_at(&mut screen, 15 * S - 1), "");
    assert!(screen.list.rects.x0.is_empty());
    assert!(words_at(&mut screen, 15 * S)
        .contains("PICTURE NOT UPDATING - NO FRAME FOR 5.0 S - REPORT TO TECHNICIAN"));
    assert!(words_at(&mut screen, 17 * S + 950_000_000).contains("NO FRAME FOR 7.9 S"));
    assert_eq!(screen.messages.len(), 1);
    assert_eq!(screen.messages[0].0, dif::SILENCE_MSG);
}

// REQ: OA-DIF-047
#[test]
fn a_repeated_frame_leaves_the_silence_and_a_new_one_clears_it_and_the_entries() {
    // Derivation: sequence 1 taken at 0 with a 2 s limit; the same frame at 3 s is a repeat, so the
    // age at 4 s is 4.0 from the first arrival; a frame of sequence 2 at 4 s clears the notice and
    // the entry count.
    let mut screen = silence_screen_new(1200).unwrap();
    assert!(silence_screen_take(&mut screen, 0, &frame(1, 2 * S as i64)));
    assert!(!silence_screen_take(
        &mut screen,
        3 * S,
        &frame(1, 60 * S as i64)
    ));
    assert!(words_at(&mut screen, 4 * S).contains("NO FRAME FOR 4.0 S"));
    silence_screen_entry(&mut screen, 4 * S);
    assert_eq!(screen.entries_unanswered, 1);
    let both = words_at(&mut screen, 4 * S);
    assert!(both.contains(dif::SILENCE_ENTRY_WORDS), "{both}");
    assert_eq!(screen.messages.len(), 2);
    assert_eq!(screen.messages[1].0, dif::SILENCE_ENTRY_MSG);
    assert!(silence_screen_take(
        &mut screen,
        4 * S,
        &frame(2, 2 * S as i64)
    ));
    assert_eq!(screen.entries_unanswered, 0);
    assert_eq!(words_at(&mut screen, 4 * S), "");
}

// REQ: OA-DIF-047
#[test]
fn an_entry_made_while_the_picture_is_live_is_not_marked_and_one_before_any_frame_is() {
    // Derivation: the engine can still answer a live picture's entry in the next frame, so only an
    // entry made when the rule says silent, or before any frame, is shown as not confirmed.
    let mut screen = silence_screen_new(1200).unwrap();
    silence_screen_entry(&mut screen, 0);
    assert_eq!(screen.entries_unanswered, 1);
    let mut screen = silence_screen_new(1200).unwrap();
    assert!(silence_screen_take(&mut screen, 0, &frame(1, 5 * S as i64)));
    silence_screen_entry(&mut screen, 5 * S - 1);
    assert_eq!(screen.entries_unanswered, 0);
    silence_screen_entry(&mut screen, 5 * S);
    assert_eq!(screen.entries_unanswered, 1);
}

fn pixel(buf: &[u8], spec: &FrameSpec, x: u32, y: u32) -> u32 {
    let at = (y * spec.stride + 4 * x) as usize;
    u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]) & 0x00FF_FFFF
}

/// A scope list with its tables as full as they go, and a rectangle across the whole frame and text
/// on the highest layer, as a hostile scope would draw them.
fn hostile_scope(width: u32, height: u32) -> DisplayList {
    let mut l = list_new(ListCaps {
        lines: 4,
        rects: 2,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 2,
        text_bytes: 64,
    })
    .unwrap();
    let (w16, h16) = (width as i32 * 16, height as i32 * 16);
    push_rect(&mut l, (0, 0), (w16, h16), palette::TARGET, 15).unwrap();
    push_rect(&mut l, (0, 0), (w16, 60 * 16), palette::TEXT, 15).unwrap();
    for i in 0..4 {
        push_line(
            &mut l,
            (0, i * 16 * 8),
            (w16, i * 16 * 8),
            palette::RING,
            15,
        )
        .unwrap();
    }
    for i in 0..2 {
        push_text(
            &mut l,
            (16 * 40, 16 * (4 + 20 * i)),
            14,
            ALIGN_LEFT,
            palette::HANDOFF_OFFERED,
            15,
            "COVERING TEXT",
        )
        .unwrap();
    }
    l
}

// REQ: OA-DIF-047
#[test]
fn the_notice_stands_over_a_scope_whose_every_layer_and_table_is_full_and_leaves_the_picture_below()
{
    // Derivation: the scope's list has its tables at capacity and a rectangle and text on layer 15,
    // the top layer, over the whole band. The notice is a list of its own drawn over it (the
    // browser demo's way, `rasterize_over_in`), so inside the band every pixel is the band's
    // background or the alert colour, and below the band every pixel is the scope's.
    let spec = FrameSpec {
        width: 1200,
        height: 604,
        stride: 1200 * 4,
    };
    let scope = hostile_scope(spec.width, spec.height);
    let mut under = vec![0u8; (spec.stride * spec.height) as usize];
    rasterize(&scope, &spec, &mut under).unwrap();
    assert_eq!(pixel(&under, &spec, 5, 5), PALETTE[palette::TEXT as usize]);
    let mut screen = silence_screen_new(spec.width).unwrap();
    assert!(silence_screen_take(&mut screen, 0, &frame(1, 5 * S as i64)));
    silence_screen_refresh(&mut screen, 6 * S).unwrap();
    let mut over = under.clone();
    rasterize_over_in(&screen.list, &spec, &mut over, &PALETTE).unwrap();
    let band = (screen.list.rects.y1[0] / 16) as u32;
    assert!(band > 10 && band < spec.height / 2, "band {band}");
    let [bg, alert] = [palette::BACKGROUND, palette::ALERT].map(|c| PALETTE[c as usize]);
    let mut ink = 0;
    for y in 0..band {
        for x in 0..spec.width {
            let p = pixel(&over, &spec, x, y);
            assert!(p == bg || p == alert, "pixel {x},{y} is {p:06x}");
            ink += usize::from(p == alert);
        }
    }
    assert!(ink > 200, "the words and the rule under them: {ink} pixels");
    // The picture is kept: below the band's rule nothing is changed.
    for y in (band + 3)..spec.height {
        for x in 0..spec.width {
            assert_eq!(
                pixel(&over, &spec, x, y),
                pixel(&under, &spec, x, y),
                "{x},{y}"
            );
        }
    }
}

// REQ: OA-DIF-047
#[test]
fn a_frame_too_narrow_for_a_row_wraps_the_row_at_a_dash_and_never_drops_it() {
    // Derivation: 65 characters at the banner's 12 px are 776 px, over a 500 px frame (at most 42
    // characters), so the row is cut at its " - " and the pieces joined from the left while they fit:
    // the age words become two rows (`PICTURE NOT UPDATING - NO FRAME FOR 9.0 S` is 41 characters, and `REPORT TO TECHNICIAN`) and the entry words, 92 characters, three. The words
    // are all there.
    let mut screen = silence_screen_new(500).unwrap();
    assert!(silence_screen_take(&mut screen, 0, &frame(1, 5 * S as i64)));
    silence_screen_entry(&mut screen, 9 * S);
    silence_screen_refresh(&mut screen, 9 * S).unwrap();
    assert_eq!(screen.list.texts.x.len(), 5);
    let drawn = silence_screen_text(&screen);
    for part in [
        "PICTURE NOT UPDATING",
        "NO FRAME FOR 9.0 S",
        "REPORT TO TECHNICIAN",
        "ENTRY NOT CONFIRMED",
        "CHECK THE RESULT WHEN THE PICTURE RETURNS",
    ] {
        assert!(drawn.contains(part), "{part}: {drawn}");
    }
    for i in 0..5 {
        let (start, len) = (
            screen.list.texts.start[i] as usize,
            screen.list.texts.len[i] as usize,
        );
        let chars = len;
        let px = (chars as i32 * 6 - 2) * i32::from(screen.list.texts.size[i]) / 6;
        assert!(
            px <= 500,
            "row {i} is {px} px: {}",
            &screen.list.text[start..start + len]
        );
    }
}

// REQ: OA-DIF-047
#[test]
fn a_frame_that_gives_a_limit_over_five_seconds_is_held_to_five() {
    // Derivation: the frozen limit of a facility with slow sensors may be 60 s, but the engine
    // publishes every second, so a frame taken at 0 that gives 60 s (or i64::MAX) is live at
    // 4.999999999 s and silent at 5 s, and a frame that gives 2 s is silent at 2 s.
    for given in [60 * S as i64, i64::MAX] {
        let mut screen = silence_screen_new(1200).unwrap();
        assert!(silence_screen_take(&mut screen, 0, &frame(1, given)));
        assert_eq!(words_at(&mut screen, 5 * S - 1), "");
        assert!(words_at(&mut screen, 5 * S).contains("NO FRAME FOR 5.0 S"));
    }
    let mut screen = silence_screen_new(1200).unwrap();
    assert!(silence_screen_take(&mut screen, 0, &frame(1, 2 * S as i64)));
    assert_eq!(words_at(&mut screen, 2 * S - 1), "");
    assert!(words_at(&mut screen, 2 * S).contains("NO FRAME FOR 2.0 S"));
}
