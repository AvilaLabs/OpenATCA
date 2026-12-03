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
