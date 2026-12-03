//! The track-loss row of the status strip: when it is drawn at all, how it is cut to its width,
//! and that a row which exactly fits keeps every notice.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

// Derivation: the log-stopped line with one digit is "INPUT LOG STOPPED 7" (19 characters) and
// the other notice "TRACKS NOT SHOWN 9" is 18; joined by " | " (3) they are 40. A row of 40 holds
// both; one of 39 drops the other notice and keeps the log line (19).
// REQ: OA-DSP-096, OA-CA-061
#[test]
fn a_row_that_exactly_fits_keeps_every_notice_and_one_character_less_drops_one() {
    let s = loss_session(4);
    let other = vec!["TRACKS NOT SHOWN 9".to_owned()];
    assert_eq!(
        loss_row_with_lead_lines(&s, &other, Some(7), 0, 40),
        "INPUT LOG STOPPED 7 | TRACKS NOT SHOWN 9"
    );
    assert_eq!(
        loss_row_with_lead_lines(&s, &other, Some(7), 0, 39),
        "INPUT LOG STOPPED 7"
    );
    // The same with the alert-end line: 23 + 3 + 18 = 44.
    assert_eq!(
        loss_row_with_lead_lines(&s, &other, None, 3, 44),
        "ALERT END NOT AUDITED 3 | TRACKS NOT SHOWN 9"
    );
    assert_eq!(
        loss_row_with_lead_lines(&s, &other, None, 3, 43),
        "ALERT END NOT AUDITED 3"
    );
}

// With the log working and every alert end audited, no lead line applies and the row is drawn
// only when another notice needs it.
// REQ: OA-DSP-096, OA-CA-061
#[test]
fn a_healthy_session_draws_no_track_loss_row_and_a_loss_alone_is_its_own_text() {
    let mut s = loss_session(4);
    loss_frame(&mut s, 1, &[(0, 1)]);
    let before = surveillance_text_rows(&s).unwrap().len();
    append_data_block_notice(&mut s).expect("nothing to say");
    assert_eq!(surveillance_text_rows(&s).unwrap().len(), before);
    s.notice_tracks_not_shown = 3;
    append_data_block_notice(&mut s).expect("one notice");
    let rows = surveillance_text_rows(&s).unwrap();
    assert_eq!(rows.len(), before + 1);
    assert!(rows.iter().any(|row| row.text == "TRACKS NOT SHOWN 3"));
}

// Derivation: with a refused-input line of 80 characters and "TRACKS NOT SHOWN 3" (18) the notices
// join to 80 + 3 + 18 = 101, over the 96 of the row. With nothing to lead the row, the text is cut
// to the row's width (96 characters, ending part way through the second notice) and no notice is
// dropped whole.
// REQ: OA-DSP-096
#[test]
fn a_refusal_row_with_no_lead_line_is_cut_to_width_not_trimmed_by_notice() {
    let mut s = loss_session(4);
    loss_frame(&mut s, 1, &[(0, 1)]);
    let refused = format!("REFUSED {}", "A".repeat(72));
    assert_eq!(refused.len(), 80);
    s.notice_refused_inputs = Some(refused.clone());
    s.notice_tracks_not_shown = 3;
    append_data_block_notice(&mut s).expect("the row is cut to fit");
    let rows = surveillance_text_rows(&s).unwrap();
    let row = rows
        .iter()
        .find(|row| row.text.starts_with("REFUSED"))
        .expect("the row is drawn");
    assert_eq!(row.text, format!("{refused} | TRACKS NOT SHOWN 3")[..96]);
    assert_eq!(row.text.len(), 96);
}

const HOLD_BOTH: &str = "EFC PASSED 2 HOLD FLIGHT GONE 1";

// Derivation: "TRACKS NOT SHOWN 9" is 18 characters and the holds notice 31; joined by " | " they are
// 52. A row of 52 keeps both and says nothing; one of 51 gives up the other notice, which is never
// the holds notice, and says so: 31 + 3 + "+1 MORE NOTICES" (15) = 49.
// REQ: OA-DSP-125
#[test]
fn the_holds_notice_is_kept_and_what_gives_way_for_it_is_counted_on_the_row() {
    let s = loss_session(4);
    let loss = vec!["TRACKS NOT SHOWN 9".to_owned(), HOLD_BOTH.to_owned()];
    assert_eq!(
        loss_row_with_hold(&s, &loss, HOLD_BOTH, 0, 52),
        "TRACKS NOT SHOWN 9 | EFC PASSED 2 HOLD FLIGHT GONE 1"
    );
    assert_eq!(
        loss_row_with_hold(&s, &loss, HOLD_BOTH, 0, 51),
        "EFC PASSED 2 HOLD FLIGHT GONE 1 | +1 MORE NOTICES"
    );
    // The log line leads and stays: 19 + 3 + 31 = 53 fits 53, and not 52 once the other is gone.
    let with_log = {
        let mut s = loss_session(4);
        s.notice_log_stopped = Some(7);
        s
    };
    assert_eq!(
        loss_row_with_hold(&with_log, &[HOLD_BOTH.to_owned()], HOLD_BOTH, 0, 53),
        "INPUT LOG STOPPED 7 | EFC PASSED 2 HOLD FLIGHT GONE 1"
    );
}

// Derivation: two route lines of 40 characters, the tracks notice (18) and the holds notice (31)
// are 18 + 40 + 40 + 31 plus three separators = 138, over the 96 of the row. The last notice that
// is not the holds notice goes first (the second route line, 18 + 40 + 31 + 6 + 15 = 110, still
// over), then the first (18 + 31 + 6 + 15 = 70), and the row ends with the count of two.
// REQ: OA-DSP-125
#[test]
fn two_notices_and_the_holds_notice_over_the_row_are_cut_with_a_count() {
    let mut s = loss_session(4);
    loss_frame(&mut s, 1, &[(0, 1)]);
    s.notice_tracks_not_shown = 9;
    s.notice_route = vec!["R".repeat(40), "S".repeat(40)];
    s.notice_hold = Some(HOLD_BOTH.to_owned());
    append_data_block_notice(&mut s).expect("the notices fit their row");
    let rows = surveillance_text_rows(&s).unwrap();
    let want = "TRACKS NOT SHOWN 9 | EFC PASSED 2 HOLD FLIGHT GONE 1 | +2 MORE NOTICES";
    let row: Vec<_> = rows.iter().filter(|row| row.text == want).collect();
    assert_eq!(
        row.len(),
        1,
        "{:?}",
        rows.iter().map(|r| &r.text).collect::<Vec<_>>()
    );
    assert_eq!(drawn_colour(&s, want), Some(oa_display::palette::ALERT));
    assert!(want.len() <= 96);
}

// Each text the notice can take is drawn on the track-loss row in the alert colour, after the
// route lines; with no notice there is no row and the frame is the one it was.
// REQ: OA-DSP-125
#[test]
fn the_holds_notice_is_drawn_in_the_alert_colour_and_no_notice_draws_nothing() {
    let mut s = loss_session(4);
    loss_frame(&mut s, 1, &[(0, 1)]);
    let before = surveillance_text_rows(&s).unwrap().len();
    append_data_block_notice(&mut s).unwrap();
    assert_eq!(surveillance_text_rows(&s).unwrap().len(), before);
    for text in [
        "EFC PASSED 1",
        "HOLD FLIGHT GONE 1",
        HOLD_BOTH,
        "HOLD LIST NOT SHOWN: the session clock is before a hold's last change",
    ] {
        let mut s = loss_session(4);
        loss_frame(&mut s, 1, &[(0, 1)]);
        s.notice_route = vec!["RTE 1 ABC101".to_owned()];
        s.notice_hold = Some(text.to_owned());
        append_data_block_notice(&mut s).unwrap();
        let want = format!("RTE 1 ABC101 | {text}");
        let rows = surveillance_text_rows(&s).unwrap();
        assert!(rows.iter().any(|row| row.text == want), "{want}");
        assert_eq!(drawn_colour(&s, &want), Some(oa_display::palette::ALERT));
    }
}
