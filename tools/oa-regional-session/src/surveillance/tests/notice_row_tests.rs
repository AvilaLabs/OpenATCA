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

// Derivation: with a refused-input line of 108 characters and "TRACKS NOT SHOWN 3" (18) the notices
// join to 108 + 3 + 18 = 129, over the 119 of the row. With nothing to lead the row, the text is cut
// to the row's width (119 characters, ending part way through the second notice) and no notice is
// dropped whole.
// REQ: OA-DSP-096
#[test]
fn a_refusal_row_with_no_lead_line_is_cut_to_width_not_trimmed_by_notice() {
    let mut s = loss_session(4);
    loss_frame(&mut s, 1, &[(0, 1)]);
    let refused = format!("REFUSED {}", "A".repeat(100));
    assert_eq!(refused.len(), 108);
    s.notice_refused_inputs = Some(refused.clone());
    s.notice_tracks_not_shown = 3;
    append_data_block_notice(&mut s).expect("the row is cut to fit");
    let rows = surveillance_text_rows(&s).unwrap();
    let row = rows
        .iter()
        .find(|row| row.text.starts_with("REFUSED"))
        .expect("the row is drawn");
    assert_eq!(row.text, format!("{refused} | TRACKS NOT SHOWN 3")[..119]);
    assert_eq!(row.text.len(), 119);
}

const HOLD_BOTH: &str = "EFC PASSED 2 HOLD FLIGHT GONE 1";

/// The row of a frame with the holds notice, through the one fitting rule (strip_row.rs).
fn hold_row(s: &Surveillance, loss: &[String], hold: &str, max: usize) -> String {
    let lost = alert_track_lost_text(&s.notice_lost_tracks);
    crate::strip_row::fit_row(
        &crate::strip_row::RowParts {
            isr: None,
            lead: s
                .notice_log_stopped
                .map(log_stopped_text)
                .into_iter()
                .collect(),
            alt: &[],
            route: &crate::route_conform::RouteStatus::default(),
            sua: &[],
            hold: Some(hold),
            rest: loss
                .iter()
                .map(|part| (part.clone(), lost.as_deref() == Some(part.as_str())))
                .collect(),
        },
        max,
    )
}

// Derivation: "TRACKS NOT SHOWN 9" is 18 characters and the holds notice 31; joined by " | " they are
// 52. The holds notice leads the other notices. A row of 52 keeps both and says nothing; one of 51
// gives up the other notice, which is never the holds notice, and says so: 31 + 3 + "+1 MORE
// NOTICES" (15) = 49. (Before the route lines shared the rule the holds notice stood last and the
// 52 row read "TRACKS NOT SHOWN 9 | EFC PASSED 2 HOLD FLIGHT GONE 1".)
// REQ: OA-DSP-125
#[test]
fn the_holds_notice_is_kept_and_what_gives_way_for_it_is_counted_on_the_row() {
    let s = loss_session(4);
    let loss = vec!["TRACKS NOT SHOWN 9".to_owned()];
    assert_eq!(
        hold_row(&s, &loss, HOLD_BOTH, 52),
        "EFC PASSED 2 HOLD FLIGHT GONE 1 | TRACKS NOT SHOWN 9"
    );
    assert_eq!(
        hold_row(&s, &loss, HOLD_BOTH, 51),
        "EFC PASSED 2 HOLD FLIGHT GONE 1 | +1 MORE NOTICES"
    );
    // The log line leads and stays: 19 + 3 + 31 = 53 fits 53, and not 52 once the other is gone.
    let with_log = {
        let mut s = loss_session(4);
        s.notice_log_stopped = Some(7);
        s
    };
    assert_eq!(
        hold_row(&with_log, &[], HOLD_BOTH, 53),
        "INPUT LOG STOPPED 7 | EFC PASSED 2 HOLD FLIGHT GONE 1"
    );
}

// Derivation: the holds notice (31), the ended line "RTE ENDED UAL12 UAL34 UAL56 ROUTE CHANGED" (41),
// the put-off line "ROUTE CHECK 40 PUT OFF" (22) and the tracks notice (18) are 112 plus three
// separators = 121, over the 119 of the row. The last notice that may give way goes first (the
// tracks notice), and the row ends with the count of one: 31 + 41 + 22 + 2 separators of 3 + the
// count 18 = 118.
// REQ: OA-DSP-125
#[test]
fn two_notices_and_the_holds_notice_over_the_row_are_cut_with_a_count() {
    let mut s = loss_session(4);
    loss_frame(&mut s, 1, &[(0, 1)]);
    s.notice_tracks_not_shown = 9;
    s.notice_route = Some(crate::route_conform::RouteStatus {
        raised: vec![],
        changed: vec!["UAL12".to_owned(), "UAL34".to_owned(), "UAL56".to_owned()],
        put_off: 40,
    });
    s.notice_hold = Some(HOLD_BOTH.to_owned());
    append_data_block_notice(&mut s).expect("the notices fit their row");
    let rows = surveillance_text_rows(&s).unwrap();
    let want = "EFC PASSED 2 HOLD FLIGHT GONE 1 | RTE ENDED UAL12 UAL34 UAL56 ROUTE CHANGED | ROUTE CHECK 40 PUT OFF | +1 MORE NOTICES";
    let row: Vec<_> = rows.iter().filter(|row| row.text == want).collect();
    assert_eq!(
        row.len(),
        1,
        "{:?}",
        rows.iter().map(|r| &r.text).collect::<Vec<_>>()
    );
    assert_eq!(drawn_colour(&s, want), Some(oa_display::palette::ALERT));
    assert!(want.len() <= 119);
}

// Each text the notice can take is drawn on the track-loss row in the alert colour, after the
// route line (before: "RTE 1 ABC101 | ..", now "RTE ABC101 | .."); with no notice there is no row and the frame is the one it was.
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
        "HOLD LIST NOT SHOWN: the clock is before the last change; REPORT TO TECHNICIAN",
    ] {
        let mut s = loss_session(4);
        loss_frame(&mut s, 1, &[(0, 1)]);
        s.notice_route = Some(crate::route_conform::RouteStatus {
            raised: vec!["ABC101".to_owned()],
            ..Default::default()
        });
        s.notice_hold = Some(text.to_owned());
        append_data_block_notice(&mut s).unwrap();
        let want = format!("RTE ABC101 | {text}");
        let rows = surveillance_text_rows(&s).unwrap();
        assert!(rows.iter().any(|row| row.text == want), "{want}");
        assert_eq!(drawn_colour(&s, &want), Some(oa_display::palette::ALERT));
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

const LOST: &str = "LOST ALERT TRACK";

/// The parts of a crowded row: four aircraft with a level bust, two on a route alert, one whose
/// alert ended, 40 put off, the holds notice and three other notices, one of them a lost alert.
fn crowded(
    alt: &[String],
    route: &crate::route_conform::RouteStatus,
) -> crate::strip_row::RowParts<'static> {
    // The slices outlive the call in the tests, which build them in the same function.
    let alt: &'static [String] = Box::leak(alt.to_vec().into_boxed_slice());
    let route: &'static crate::route_conform::RouteStatus = Box::leak(Box::new(route.clone()));
    crate::strip_row::RowParts {
        isr: None,
        lead: vec![],
        alt,
        route,
        sua: &[],
        hold: Some("EFC PASSED 1"),
        rest: vec![
            ("TRACKS NOT SHOWN 9".to_owned(), false),
            (LOST.to_owned(), true),
            ("DECLUTTER 5".to_owned(), false),
        ],
    }
}

// Each step of the rule begins at the exact width where the step before it stops fitting, and
// the character before that still gives the step before. The count counts the parts dropped.
// REQ: OA-DSP-118, OA-DSP-125, OA-DSP-126
#[test]
fn each_step_of_the_row_rule_starts_at_its_exact_width() {
    let alt = names(&["UAL12", "AAL345", "DAL8", "SWA9"]);
    let route = crate::route_conform::RouteStatus {
        raised: names(&["N123AB", "DAL8"]),
        changed: names(&["UAL12"]),
        put_off: 40,
    };
    let parts = crowded(&alt, &route);
    let alt_line = "ALT UAL12 AAL345 DAL8 +1";
    let (rte, hold, ended, put) = (
        "RTE N123AB DAL8",
        "EFC PASSED 1",
        "RTE ENDED UAL12 ROUTE CHANGED",
        "ROUTE CHECK 40 PUT OFF",
    );
    let (tracks, declutter) = ("TRACKS NOT SHOWN 9", "DECLUTTER 5");
    let join = |texts: &[&str], dropped: usize| {
        let mut all = texts.to_vec();
        let more = format!("+{dropped} MORE NOTICES");
        if dropped > 0 {
            all.push(&more);
        }
        all.join(" | ")
    };
    let stages = [
        join(
            &[alt_line, rte, hold, ended, put, tracks, LOST, declutter],
            0,
        ),
        join(&[alt_line, rte, hold, ended, put, tracks, LOST], 1),
        join(&[alt_line, rte, hold, ended, put, LOST], 2),
        join(&[alt_line, rte, hold, ended, LOST], 3),
        join(&[alt_line, rte, hold, LOST], 4),
        join(&[alt_line, "RTE N123AB +1", hold, LOST], 4),
        join(&[alt_line, "RTE +2", hold, LOST], 4),
        join(&["ALT UAL12 AAL345 +2", "RTE +2", hold, LOST], 4),
        join(&["ALT UAL12 +3", "RTE +2", hold, LOST], 4),
        join(&["ALT +4", "RTE +2", hold, LOST], 4),
    ];
    assert_eq!(stages[0].len(), 168);
    assert_eq!(
        stages[4],
        "ALT UAL12 AAL345 DAL8 +1 | RTE N123AB DAL8 | EFC PASSED 1 | LOST ALERT TRACK | +4 MORE NOTICES"
    );
    assert_eq!(
        stages[9],
        "ALT +4 | RTE +2 | EFC PASSED 1 | LOST ALERT TRACK | +4 MORE NOTICES"
    );
    // Below the last stage the most urgent parts stand first and the cut falls on the end.
    let cut = "LOST ALERT TRACK | ALT +4 | RTE +2 | EFC PASSED 1 | +4 MORE NOTICES";
    assert_eq!(cut.len(), stages[9].len());
    // At its own length a stage is the row; one character less gives the first later stage that
    // fits, and nothing fits below the last.
    let want = |max: usize| {
        stages
            .iter()
            .find(|stage| stage.len() <= max)
            .cloned()
            .unwrap_or_else(|| cut[..max].to_owned())
    };
    for stage in &stages {
        for max in [stage.len(), stage.len() - 1] {
            assert_eq!(crate::strip_row::fit_row(&parts, max), want(max), "{max}");
        }
    }
    assert_eq!(crate::strip_row::fit_row(&parts, 168), stages[0]);
    assert_eq!(crate::strip_row::fit_row(&parts, 1000), stages[0]);
    let last = stages[9].len();
    assert_eq!(crate::strip_row::fit_row(&parts, last - 1), cut[..last - 1]);
    // The count says exactly how many were dropped, step by step.
    for (stage, dropped) in stages.iter().zip([0, 1, 2, 3, 4, 4, 4, 4, 4, 4]) {
        assert_eq!(stage.contains("MORE NOTICES"), dropped > 0);
        if dropped > 0 {
            assert!(
                stage.ends_with(&format!("+{dropped} MORE NOTICES")),
                "{stage}"
            );
        }
    }
}

// The lost alert, the holds notice, the level bust and the route alert are all on the row at 96
// characters and at the narrowest supported width, with a log line before them.
// REQ: OA-DSP-118, OA-DSP-125, OA-DSP-126
#[test]
fn alt_rte_the_holds_notice_and_a_lost_alert_all_stay_at_the_rows_width() {
    let mut s = loss_session(4);
    let plan = regional_status_plan_for(&s.sizes).unwrap();
    let narrowest = plan
        .row(oa_display::core::status_strip::StatusStripRow::TrackLoss)
        .unwrap()
        .max_chars();
    s.notice_log_stopped = Some(7);
    let alt = names(&["UAL12", "AAL345", "DAL8", "SWA9", "N123AB"]);
    let route = crate::route_conform::RouteStatus {
        raised: names(&["SWA9", "N123AB", "DAL8", "UAL12"]),
        changed: names(&["UAL12"]),
        put_off: 40,
    };
    let hold = "EFC PASSED 2";
    for max in [96, narrowest] {
        let row = crate::strip_row::fit_row(
            &crate::strip_row::RowParts {
                isr: None,
                lead: vec![log_stopped_text(7)],
                alt: &alt,
                route: &route,
                sua: &[],
                hold: Some(hold),
                rest: vec![
                    ("TRACKS NOT SHOWN 9".to_owned(), false),
                    ("ALERT TRACK LOST 2".to_owned(), true),
                    ("DECLUTTER 5".to_owned(), false),
                ],
            },
            max,
        );
        assert!(row.len() <= max, "{row}");
        for needle in [
            "INPUT LOG STOPPED 7",
            "ALT ",
            "RTE ",
            hold,
            "ALERT TRACK LOST 2",
        ] {
            assert!(row.contains(needle), "{max}: {row}");
        }
        // Four parts gave way (the tracks and declutter notices, then the ended and put-off lines),
        // counted exactly, and the names are cut to what is left.
        assert!(row.ends_with("+4 MORE NOTICES"), "{row}");
        assert!(!row.contains("TRACKS NOT SHOWN") && !row.contains("DECLUTTER"));
    }
}

// REQ: OA-DSP-118, OA-DSP-125, OA-DSP-126
#[test]
fn a_row_too_long_at_its_shortest_cuts_the_log_lines_and_never_the_lost_alert() {
    let alt = names(&["UAL12"]);
    let route = crate::route_conform::RouteStatus {
        raised: names(&["DAL8"]),
        ..Default::default()
    };
    let parts = crate::strip_row::RowParts {
        isr: None,
        lead: vec![
            log_stopped_text(99_999_999),
            alert_end_not_audited_text(99_999_999),
        ],
        alt: &alt,
        route: &route,
        sua: &[],
        hold: Some("EFC PASSED 1024 HOLD FLIGHT GONE 1024"),
        rest: vec![("ALERT TRACK LOST UAL12 +3".to_owned(), true)],
    };
    let whole =
        "ALERT TRACK LOST UAL12 +3 | ALT +1 | RTE +1 | EFC PASSED 1024 HOLD FLIGHT GONE 1024 \
                 | INPUT LOG STOPPED 99999999 | ALERT END NOT AUDITED 99999999";
    assert_eq!(whole.len(), 145);
    assert_eq!(crate::strip_row::fit_row(&parts, 96), whole[..96]);
    assert_eq!(crate::strip_row::fit_row(&parts, 144), whole[..144]);
    assert_eq!(
        crate::strip_row::fit_row(&parts, 145),
        "INPUT LOG STOPPED 99999999 | ALERT END NOT AUDITED 99999999 | ALT +1 | RTE +1 | EFC \
         PASSED 1024 HOLD FLIGHT GONE 1024 | ALERT TRACK LOST UAL12 +3"
    );
}

// Derivation: the log-behind line with one digit is "INPUT LOG BEHIND 3 S" (20 characters) and the
// log-stopped line is "INPUT LOG STOPPED 7" (19); the stop line leads, joined by " | " (3): 42.
// The other notice "TRACKS NOT SHOWN 9" (18) after both gives 63. A row of 63 keeps all three, one
// of 62 drops the other notice, and a log that is only behind leads the row alone.
// REQ: OA-REG-078, OA-DSP-096
#[test]
fn a_log_that_is_behind_leads_the_row_after_a_stopped_one() {
    let mut s = loss_session(4);
    let other = vec!["TRACKS NOT SHOWN 9".to_owned()];
    assert_eq!(log_behind_text(3), "INPUT LOG BEHIND 3 S");
    s.notice_log_behind = Some(3);
    assert_eq!(
        loss_row_with_lead_lines(&s, &other, Some(7), 0, 63),
        "INPUT LOG STOPPED 7 | INPUT LOG BEHIND 3 S | TRACKS NOT SHOWN 9"
    );
    assert_eq!(
        loss_row_with_lead_lines(&s, &other, Some(7), 0, 62),
        "INPUT LOG STOPPED 7 | INPUT LOG BEHIND 3 S"
    );
    assert_eq!(
        loss_row_with_lead_lines(&s, &[], None, 0, 119),
        "INPUT LOG BEHIND 3 S"
    );
    let (_, loss) = strip_notice_parts(&s).unwrap();
    assert!(loss.iter().all(|part| !part.contains("BEHIND")), "{loss:?}");
    s.notice_log_behind = None;
    assert_eq!(loss_row_with_lead_lines(&s, &[], None, 0, 119), "");
}

// Derivation: the stopped log's line with the last second on disk. 45,296 s of a day are 12:34:56, and
// so are they a day later; a time before the epoch is the second of its own day (-1 s is 23:59:59).
// With a count of one digit the line is 62 characters, with nine digits 70, and with the longest there
// is, twenty digits, 81: the row holds 119.
// REQ: OA-REG-115
#[test]
fn a_stopped_log_names_the_last_second_on_disk_and_who_is_told() {
    let at = 45_296 * 1_000_000_000;
    let line = "INPUT LOG STOPPED 7, ON DISK TO 12:34:56; REPORT TO TECHNICIAN";
    assert_eq!(log_stopped_on_disk_text(7, at), line);
    let day = 86_400 * 1_000_000_000;
    assert_eq!(log_stopped_on_disk_text(7, at + day + 999_999_999), line);
    assert!(log_stopped_on_disk_text(7, -1_000_000_000).contains(" 23:59:59;"));
    assert_eq!(log_stopped_on_disk_text(999_999_999, at).len(), 70);
    assert_eq!(log_stopped_on_disk_text(u64::MAX, at).len(), 81);
}
