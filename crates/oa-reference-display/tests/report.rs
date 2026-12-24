//! The reference display's presentation report is made from what the draw placed (OA-DIF-015):
//! a conflict pair past the rows of the list with no connector is list full, a level bust alert on
//! an aircraft that is off the map is off the visible area, an alert of a net the display has no
//! place for is not drawn, and a status the track-loss row was cut short of is off the visible area.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_display::core::list::{list_new, DisplayList, ListCaps};
use oa_display::core::profile::{TextSizes, TEXT_SIZES_TODAY};
use oa_display::core::traffic::BlockSpans;
use oa_display_interface as dif;
use oa_display_interface::{PresentationFrame, PresentationReport};
use oa_reference_display::declutter::{CaPairState, CA_LIST_ROWS};
use oa_reference_display::report::{build_report, Placed, ReportId};
use oa_reference_display::scope::DisplayScratch;

fn id() -> ReportId {
    ReportId {
        frame_digest: [7; 32],
        position: 1,
        display_seq: 9,
        visible_ns: 5,
    }
}

fn alert(net: u8, key_a: u32) -> dif::AlertRecord {
    dif::AlertRecord {
        net,
        key_a,
        flags: dif::FLAG_REQUIRED,
        ..dif::AlertRecord::default()
    }
}

fn status(kind: u8, text: &str) -> dif::StatusRecord {
    let mut record = dif::StatusRecord {
        kind,
        flags: dif::FLAG_REQUIRED,
        ..dif::StatusRecord::default()
    };
    record.text.set(text);
    record
}

fn frame() -> PresentationFrame {
    PresentationFrame {
        facts: Some(dif::PictureFacts {
            flags: dif::FACT_SURVEILLANCE | dif::FACT_TERRAIN,
            ..dif::PictureFacts::default()
        }),
        ..PresentationFrame::default()
    }
}

/// The list of a draw that placed no row.
fn no_rows() -> DisplayList {
    list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 0,
        text_bytes: 0,
    })
    .unwrap()
}

fn report_of(
    frame: &PresentationFrame,
    scratch: &DisplayScratch,
    on_map: &[u32],
) -> PresentationReport {
    let mut out = PresentationReport::default();
    build_report(
        &mut out,
        frame,
        &Placed {
            scratch,
            on_map,
            spans: &BlockSpans::default(),
            list: &no_rows(),
            sizes: &TEXT_SIZES_TODAY,
        },
        &id(),
    );
    // What the display writes it can read back.
    let mut bytes = Vec::new();
    dif::encode_report(&out, &mut bytes).unwrap();
    assert_eq!(dif::decode_report(&bytes).unwrap(), out);
    out
}

fn not(reason: u8) -> (u8, u8) {
    (dif::OUTCOME_NOT_PRESENTED, reason)
}

const YES: (u8, u8) = (dif::OUTCOME_PRESENTED, dif::REASON_NONE);

fn outcomes(report: &PresentationReport) -> Vec<(u8, u8)> {
    report.items.iter().map(|i| (i.outcome, i.reason)).collect()
}

// REQ: OA-DIF-015
#[test]
fn the_conflict_list_past_its_rows_with_no_connector_is_list_full() {
    let mut f = frame();
    let mut scratch = DisplayScratch::new(0, false);
    // Pairs in the list's order: none can be drawn, and the list holds only its rows.
    let total = CA_LIST_ROWS + 2;
    for at in 0..total {
        f.alerts
            .push(alert(dif::NET_CONFLICT_ALERT, 100 + at as u32));
        scratch.pairs.push((at as u32, CaPairState::NoPosition));
    }
    // The last pair has a connector, so it is on the screen with no row.
    scratch.pairs.last_mut().unwrap().1 = CaPairState::Drawn;
    let report = report_of(&f, &scratch, &[]);
    let got = outcomes(&report);
    assert_eq!(got.len(), total);
    assert!(got[..CA_LIST_ROWS].iter().all(|o| *o == YES));
    assert_eq!(got[CA_LIST_ROWS], not(dif::REASON_LIST_FULL));
    assert_eq!(got[CA_LIST_ROWS + 1], YES);
    // The report names the frame and the display as the display is told to.
    assert_eq!(report.frame_digest, [7; 32]);
    assert_eq!(
        (report.position, report.display_seq, report.visible_ns),
        (1, 9, 5)
    );
    assert_eq!(report.items[0].key_a, 100);
    assert_eq!(report.items[0].class, dif::NET_CONFLICT_ALERT);
}

// REQ: OA-DIF-015
#[test]
fn terrain_alerts_are_presented_by_a_row_or_a_marker_and_otherwise_list_full() {
    let mut f = frame();
    let mut scratch = DisplayScratch::new(0, false);
    for at in 0..3u32 {
        f.alerts.push(alert(dif::NET_TERRAIN, 200 + at));
    }
    scratch.terrain.push((0, true, false));
    scratch.terrain.push((1, false, true));
    scratch.terrain.push((2, false, false));
    let got = outcomes(&report_of(&f, &scratch, &[]));
    assert_eq!(got, vec![YES, YES, not(dif::REASON_LIST_FULL)]);
}

// REQ: OA-DIF-015
#[test]
fn a_pair_alert_the_draw_made_no_pair_of_is_not_drawn() {
    let mut f = frame();
    for net in [dif::NET_MODE_C_INTRUDER, dif::NET_CONFLICT_PROBE] {
        f.alerts.push(alert(net, 10));
    }
    let got = outcomes(&report_of(&f, &DisplayScratch::new(0, false), &[10]));
    assert_eq!(got, vec![not(dif::REASON_NOT_DRAWN); 2]);
}

// REQ: OA-DIF-015
#[test]
fn a_status_is_presented_by_the_row_that_drew_it_and_only_required_items_are_listed() {
    let mut f = frame();
    let mut scratch = DisplayScratch::new(0, false);
    f.statuses
        .push(status(dif::STATUS_FROZEN, "PICTURE FROZEN"));
    f.statuses
        .push(status(dif::STATUS_LOG_BEHIND, "INPUT LOG BEHIND 9 S"));
    f.statuses
        .push(status(dif::STATUS_LOG_STOPPED, "INPUT LOG STOPPED 3"));
    f.statuses
        .push(status(dif::STATUS_NOT_PROVIDED, "NOT PROVIDED"));
    // The two statuses of a display that does not present what it was sent have banner lines, not a
    // place on the strip's row, so a cut row does not cost them.
    f.statuses.push(status(
        dif::STATUS_DISPLAY_NOT_PRESENTING,
        "DISPLAY NOT PRESENTING - REPORT TO TECHNICIAN",
    ));
    f.statuses.push(status(
        dif::STATUS_REQUIRED_NOT_PRESENTED,
        "REQUIRED NOT PRESENTED 3 (LIST FULL 3) - REPORT TO TECHNICIAN",
    ));
    // A kind the display has never heard of has its text drawn on the banner, and a status that is
    // not required is left out.
    f.statuses.push(status(77, "SOMETHING NEW"));
    let mut optional = status(dif::STATUS_ISR, "ISR 4");
    optional.flags = 0;
    f.statuses.push(optional);
    let mut quiet = alert(dif::NET_CONFLICT_ALERT, 1);
    quiet.flags = 0;
    f.alerts.push(quiet);
    // The row was cut short of the second line.
    scratch
        .loss_row
        .push_str("INPUT LOG BEHIND 9 S | INPUT LOG");
    let report = report_of(&f, &scratch, &[]);
    assert_eq!(
        outcomes(&report),
        vec![YES, YES, not(dif::REASON_OFF_AREA), YES, YES, YES, YES]
    );
    assert!(report.items.iter().all(|i| i.section == dif::ITEM_STATUS));
    assert_eq!(report.items[0].index, 0);
    assert_eq!(report.items[6].index, 6);
    assert_eq!(report.items[6].class, 77);
}

// Derivation: the missing entry records are a line of the strip's row, so the status is presented
// when the row holds it whole and off the area when the row was cut short of it.
// REQ: OA-AUDIT-018, OA-DIF-015
#[test]
fn the_missing_entry_records_are_presented_when_the_row_holds_their_line() {
    let mut f = frame();
    f.statuses.push(status(
        dif::STATUS_ENTRY_NOT_AUDITED,
        "ENTRY NOT AUDITED 2 - REPORT TO TECHNICIAN",
    ));
    let mut scratch = DisplayScratch::new(0, false);
    scratch
        .loss_row
        .push_str("INPUT LOG STOPPED 3 | ENTRY NOT AUDITED 2 - REPORT TO TECHNICIAN");
    assert_eq!(outcomes(&report_of(&f, &scratch, &[])), vec![YES]);
    // Drawn without its next step, for want of room, it is still the line.
    scratch.loss_row.clear();
    scratch
        .loss_row
        .push_str("INPUT LOG STOPPED 3 | ENTRY NOT AUDITED 2 | 12 TRACKS NOT SHOWN");
    assert_eq!(outcomes(&report_of(&f, &scratch, &[])), vec![YES]);
    scratch.loss_row.clear();
    scratch.loss_row.push_str("INPUT LOG STOPPED 3 | ENTRY");
    assert_eq!(
        outcomes(&report_of(&f, &scratch, &[])),
        vec![not(dif::REASON_OFF_AREA)]
    );
}

// REQ: OA-DIF-015
#[test]
fn the_banner_has_room_for_its_lines_and_a_display_with_no_scope_draws_no_alert() {
    let mut f = frame();
    let scratch = DisplayScratch::new(0, false);
    let lines = oa_display::core::safety::MAX_BANNER_LINES;
    for _ in 0..=lines {
        f.statuses.push(status(dif::STATUS_FEED, "FEED X LOST"));
    }
    let got = outcomes(&report_of(&f, &scratch, &[]));
    assert!(got[..lines].iter().all(|o| *o == YES));
    assert_eq!(got[lines], not(dif::REASON_LIST_FULL));
    // With no surveillance drawn every alert is not drawn.
    let mut bare = frame();
    bare.facts = Some(dif::PictureFacts::default());
    bare.alerts.push(alert(dif::NET_TERRAIN, 1));
    bare.alerts.push(alert(dif::NET_CONFLICT_ALERT, 2));
    assert_eq!(
        outcomes(&report_of(&bare, &scratch, &[])),
        vec![not(dif::REASON_NOT_DRAWN); 2]
    );
}

// REQ: OA-DIF-015
#[test]
fn mode_c_intruder_pairs_follow_the_conflict_pairs_in_the_list_and_run_out_of_rows_with_them() {
    let mut f = frame();
    let mut scratch = DisplayScratch::new(0, false);
    // One conflict pair, then intruder pairs to one past the rows of the list.
    f.alerts.push(alert(dif::NET_CONFLICT_ALERT, 1));
    scratch.pairs.push((0, CaPairState::NoPosition));
    for at in 0..CA_LIST_ROWS {
        f.alerts
            .push(alert(dif::NET_MODE_C_INTRUDER, 50 + at as u32));
        scratch.pairs.push((at as u32 + 1, CaPairState::NoPosition));
    }
    let got = outcomes(&report_of(&f, &scratch, &[]));
    assert_eq!(got.len(), CA_LIST_ROWS + 1);
    assert!(got[..CA_LIST_ROWS].iter().all(|o| *o == YES));
    assert_eq!(got[CA_LIST_ROWS], not(dif::REASON_LIST_FULL));
    // With fewer pairs than rows every one is listed, drawn or not.
    f.alerts.truncate(4);
    scratch.pairs.truncate(4);
    scratch.pairs[2].1 = CaPairState::Drawn;
    assert!(outcomes(&report_of(&f, &scratch, &[]))
        .iter()
        .all(|o| *o == YES));
}

// REQ: OA-DIF-019
#[test]
fn the_report_states_the_rows_of_each_list_in_the_order_they_are_drawn() {
    let mut f = frame();
    let mut scratch = DisplayScratch::new(0, false);
    // More conflict pairs than the list has rows: the first rows are listed, in the display's order
    // (the pair at place 1 was put ahead of the one at place 0, a tie the display may break).
    let total = CA_LIST_ROWS + 3;
    for at in 0..total {
        f.alerts
            .push(alert(dif::NET_CONFLICT_ALERT, 100 + at as u32));
    }
    let order = [1u32, 0]
        .into_iter()
        .chain(2..total as u32)
        .collect::<Vec<_>>();
    scratch.pairs = order
        .iter()
        .map(|at| (*at, CaPairState::NoPosition))
        .collect();
    // Terrain alerts: a caution whose marker is on the map, a warning with none, a warning on the map
    // and one that has no row.
    let base = f.alerts.len() as u32;
    for (at, state) in [
        dif::MARK_CAUTION,
        dif::MARK_WARNING,
        dif::MARK_WARNING,
        dif::MARK_WARNING,
    ]
    .into_iter()
    .enumerate()
    {
        let mut a = alert(dif::NET_TERRAIN, 200 + at as u32);
        a.state = state;
        f.alerts.push(a);
    }
    // As the draw leaves them: in the order of the list.
    scratch.terrain.push((base + 1, true, false));
    scratch.terrain.push((base + 2, true, true));
    scratch.terrain.push((base, true, true));
    scratch.terrain.push((base + 3, false, false));
    let report = report_of(&f, &scratch, &[]);
    assert!(report.rows_stated);
    let conflict: Vec<u16> = report
        .rows
        .iter()
        .filter(|r| r.list == dif::ROW_LIST_CONFLICT)
        .map(|r| r.index)
        .collect();
    assert_eq!(conflict, [1u16, 0, 2, 3, 4, 5, 6, 7]);
    assert_eq!(conflict.len(), CA_LIST_ROWS);
    // The terrain list: the alerts with a row, in the order drawn.
    let terrain: Vec<u16> = report
        .rows
        .iter()
        .filter(|r| r.list == dif::ROW_LIST_TERRAIN)
        .map(|r| r.index)
        .collect();
    assert_eq!(terrain, [base as u16 + 1, base as u16 + 2, base as u16]);
    // The conflict rows come before the terrain rows.
    assert!(report.rows.windows(2).all(|w| w[0].list <= w[1].list));
    // A display that drew no list states no rows, not a missing block.
    let none = report_of(&frame(), &DisplayScratch::new(0, false), &[]);
    assert!(none.rows_stated && none.rows.is_empty());
}

// Derivation: the reference display draws at today's sizes, whose smallest read-quickly style is
// 10 px (the safety row of the status strip was raised from 8 to meet FAA-HF-STD-010A 5.6.3.2) and
// whose smallest other style is the 7 px strip row; at 350 um and 500 mm 10 px is 3,500 um, 7,000
// ppm, 24.06 minutes (241 tenths) and 7 px is 4,900 ppm, 16.84 (168). A display whose smallest
// quick style were 8 px and smallest other 5 px states 19.25 (193) and 12.03 (120), as it is and
// not as the floor would want.
// REQ: OA-DIF-030
#[test]
fn the_report_states_the_smallest_text_the_display_drew() {
    let (f, scratch) = (frame(), DisplayScratch::new(0, false));
    let report = report_of(&f, &scratch, &[]);
    assert_eq!(
        report.text,
        Some(dif::ReportText {
            quick_tenths: 241,
            other_tenths: 168
        })
    );
    let small = TextSizes {
        strip_safety: 8,
        status_area: 5,
        ..TEXT_SIZES_TODAY
    };
    let mut out = PresentationReport::default();
    build_report(
        &mut out,
        &f,
        &Placed {
            scratch: &scratch,
            on_map: &[],
            spans: &BlockSpans::default(),
            list: &no_rows(),
            sizes: &small,
        },
        &id(),
    );
    assert_eq!(
        out.text,
        Some(dif::ReportText {
            quick_tenths: 193,
            other_tenths: 120
        })
    );
}

fn sound(kind: u8, grade: u8, phase: u8) -> dif::AuralEvent {
    dif::AuralEvent {
        kind,
        grade,
        phase,
        stop_reason: if phase == dif::AURAL_STOP {
            dif::AURAL_STOP_ACKNOWLEDGED
        } else {
            dif::AURAL_NO_STOP
        },
        ..dif::AuralEvent::default()
    }
}

// Derivation: the display shows a mark for each event that sounds and none for a stop. The report
// has an entry for each sounding event, by its place in the frame's aural section (the stop at 1
// has none), shown for the two the display marked, and not shown for an event whose mark the draw did
// not keep (here the one at 2, whatever its kind; `EM0` is the mark of an emergency-code sound) and for the mark the strip's row has no room
// for (sixty-four bytes: `SND` and fifteen marks of `CA3` at four bytes each). A frame with no
// events states an empty list: the display says it shows none.
// REQ: OA-DIF-033
#[test]
fn the_report_states_what_the_display_showed_of_each_sounding_event() {
    let mut f = frame();
    let none = report_of(&f, &DisplayScratch::new(0, false), &[]);
    assert_eq!(none.aural, Some(Vec::new()));
    f.aural = vec![
        sound(dif::AURAL_CONFLICT_ALERT, 3, dif::AURAL_START),
        sound(dif::AURAL_CONFLICT_ALERT, 2, dif::AURAL_STOP),
        sound(dif::AURAL_EMERGENCY_CODE, 3, dif::AURAL_START),
        sound(dif::AURAL_TERRAIN, 2, dif::AURAL_CONTINUING),
    ];
    let mut scratch = DisplayScratch::new(0, false);
    scratch.aural_shown = vec![0, 3];
    let report = report_of(&f, &scratch, &[]);
    let entries: Vec<(u16, u8)> = report
        .aural
        .unwrap()
        .iter()
        .map(|a| (a.index, a.outcome))
        .collect();
    assert_eq!(
        entries,
        [
            (0, dif::AURAL_SHOWN),
            (2, dif::AURAL_NOT_SHOWN),
            (3, dif::AURAL_SHOWN)
        ]
    );
}

// Derivation: the display draws the emergency word beside the symbol of an aircraft whose scope
// target states an observed 7500, 7600, 7700 or 7400 (or the code in a same-time conflict); the
// alert is shown when that word is drawn for an aircraft on the map. An aircraft on the map whose
// target states no code (an alert only the ADS-B status states) is not drawn, and one off the map
// is off the area.
// REQ: OA-DSP-180
#[test]
fn an_emergency_alert_is_shown_when_its_word_is_drawn_beside_the_aircraft() {
    let mut f = frame();
    let scratch = DisplayScratch::new(0, false);
    let target = |ident: u16, ident_state: u8| dif::ScopeTarget {
        ident,
        ident_state,
        ..dif::ScopeTarget::default()
    };
    let track = |key: u32, scope: Option<dif::ScopeTarget>| dif::TrackRecord {
        key,
        scope,
        ..dif::TrackRecord::default()
    };
    // IDENT_OBSERVED is 1 and IDENT_CONFLICT 2 (`oa_display::core::traffic`).
    f.tracks = vec![
        track(10, Some(target(0o7700, 1))),
        track(11, Some(target(0o7400, 1))),
        track(12, Some(target(0o7500, 2))),
        track(13, Some(target(0o1200, 1))),
        track(14, None),
        track(15, Some(target(0o7700, 1))),
    ];
    for key in [10u32, 11, 12, 13, 14, 15, 99] {
        f.alerts.push(alert(dif::NET_EMERGENCY_CODE, key));
    }
    // 15 is off the map; 99 is on the map and has no track in the frame.
    let got = outcomes(&report_of(&f, &scratch, &[10, 11, 12, 13, 14, 99]));
    assert_eq!(
        got,
        vec![
            YES,
            YES,
            YES,
            not(dif::REASON_NOT_DRAWN),
            not(dif::REASON_NOT_DRAWN),
            not(dif::REASON_OFF_AREA),
            not(dif::REASON_NOT_DRAWN),
        ]
    );
}

// Derivation: an emergency the ADS-B status states is drawn as the word of the standing code beside
// the symbol of a target, whatever code the target squawks (none, an ordinary one, a lower
// emergency); with no target to draw beside it is not drawn, and off the map it is off the area.
// An alert that only the code states and the code's word is not drawn for stays not drawn.
// REQ: OA-DSP-180
#[test]
fn an_emergency_the_adsb_status_states_is_shown_beside_a_target_with_any_code() {
    let mut f = frame();
    let scratch = DisplayScratch::new(0, false);
    let target = |ident: u16, ident_state: u8| dif::ScopeTarget {
        ident,
        ident_state,
        ..dif::ScopeTarget::default()
    };
    let track = |key: u32, scope: Option<dif::ScopeTarget>| dif::TrackRecord {
        key,
        scope,
        ..dif::TrackRecord::default()
    };
    f.tracks = vec![
        track(20, Some(target(u16::MAX, 0))),
        track(21, Some(target(0o1200, 1))),
        track(22, Some(target(0o7600, 1))),
        track(23, None),
        track(24, Some(target(0o7700, 1))),
    ];
    let both = dif::EMERGENCY_SOURCE_CODE | dif::EMERGENCY_SOURCE_ADSB;
    for (key, code, sources) in [
        (20u32, 0o7700u32, dif::EMERGENCY_SOURCE_ADSB),
        (21, 0o7600, dif::EMERGENCY_SOURCE_ADSB),
        (22, 0o7500, both),
        (23, 0o7700, dif::EMERGENCY_SOURCE_ADSB),
        (24, 0o7700, dif::EMERGENCY_SOURCE_ADSB),
        (25, 0o7700, dif::EMERGENCY_SOURCE_ADSB),
        (21, 0o1200, dif::EMERGENCY_SOURCE_ADSB),
    ] {
        let mut a = alert(dif::NET_EMERGENCY_CODE, key);
        a.key_b = code;
        a.state = sources;
        f.alerts.push(a);
    }
    // 24 is off the map and 25 has no track; the last alert names a code with no word.
    let got = outcomes(&report_of(&f, &scratch, &[20, 21, 22, 23, 25]));
    assert_eq!(
        got,
        vec![
            YES,
            YES,
            YES,
            not(dif::REASON_NOT_DRAWN),
            not(dif::REASON_OFF_AREA),
            not(dif::REASON_NOT_DRAWN),
            not(dif::REASON_NOT_DRAWN),
        ]
    );
}

// REQ: OA-DSP-193
#[test]
fn a_training_status_is_a_banner_line_and_is_presented_with_the_banner_full_behind_it() {
    let mut f = frame();
    let scratch = DisplayScratch::new(0, false);
    let lines = oa_display::core::safety::MAX_BANNER_LINES;
    // The word of a training session is first, so it is a line of the banner like the status of
    // kind 24, drawn before the lines behind it.
    f.statuses.push(status(dif::STATUS_TRAINING, "TRAINING"));
    for _ in 1..lines {
        f.statuses.push(status(dif::STATUS_FEED, "FEED X LOST"));
    }
    let got = outcomes(&report_of(&f, &scratch, &[]));
    assert_eq!(got, vec![YES; lines]);
    let report = report_of(&f, &scratch, &[]);
    assert_eq!(report.items[0].class, dif::STATUS_TRAINING);
    // The line behind a full banner is the one cut, and the display says so.
    f.statuses.push(status(dif::STATUS_FEED, "FEED Y LOST"));
    let got = outcomes(&report_of(&f, &scratch, &[]));
    assert!(got[..lines].iter().all(|o| *o == YES));
    assert_eq!(got[lines], not(dif::REASON_LIST_FULL));
}

// Derivation: a report holds 1,024 items. Of 3 probe results (not required), 700 advisories, 400
// cautions, 2 warnings, a terrain caution, a terrain warning, a level bust and 2 statuses the order
// is the warnings, the terrain warning and the level bust (4), the cautions (401), then the
// advisories, of which 1,024 - 405 = 619 fit, the first in the frame: 81 advisories and both
// statuses are left out. Of 1,102 sounds the first 1,024 have entries.
// REQ: OA-DIF-053
#[test]
fn a_report_that_is_full_holds_the_most_urgent_items_and_counts_the_rest() {
    let mut f = frame();
    let conflict = |key, grade| dif::AlertRecord {
        grade,
        ..alert(dif::NET_CONFLICT_ALERT, key)
    };
    let terrain = |key, state| dif::AlertRecord {
        state,
        ..alert(dif::NET_TERRAIN, key)
    };
    for key in 0..3 {
        f.alerts.push(dif::AlertRecord {
            flags: 0,
            ..alert(dif::NET_CONFLICT_PROBE, key)
        });
    }
    f.alerts.extend((0..700).map(|key| conflict(key, 1)));
    f.alerts.extend((700..1_100).map(|key| conflict(key, 2)));
    f.alerts.push(conflict(1_100, 3));
    f.alerts.push(conflict(1_101, 3));
    f.alerts.push(terrain(1_102, dif::MARK_CAUTION));
    f.alerts.push(terrain(1_103, dif::MARK_WARNING));
    f.alerts.push(alert(dif::NET_LEVEL_BUST, 1_104));
    f.statuses.push(status(dif::STATUS_FROZEN, "A"));
    f.statuses.push(status(dif::STATUS_FEED, "B"));
    f.aural = vec![
        dif::AuralEvent {
            net: dif::NET_CONFLICT_ALERT,
            ..dif::AuralEvent::default()
        };
        1_102
    ];
    let scratch = DisplayScratch::new(0, false);
    let report = report_of(&f, &scratch, &[]);
    assert_eq!(report.items.len(), dif::REPORT_ITEMS_MAX);
    let held: Vec<usize> = report.items.iter().map(|i| usize::from(i.index)).collect();
    let expected: Vec<usize> = (3..3 + 619).chain(703..1_108).collect();
    assert_eq!(held, expected);
    let left = |section, class, count| dif::ReportLeftOut {
        section,
        class,
        count,
    };
    assert_eq!(
        report.left_out,
        [
            left(dif::ITEM_ALERT, dif::NET_CONFLICT_ALERT, 81),
            left(dif::ITEM_STATUS, dif::STATUS_FROZEN, 1),
            left(dif::ITEM_STATUS, dif::STATUS_FEED, 1),
            left(dif::LEFT_OUT_AURAL, dif::NET_CONFLICT_ALERT, 78),
        ]
    );
    let entries = report.aural.expect("the entries");
    assert!(entries.iter().map(|e| usize::from(e.index)).eq(0..1_024));
    // One item fewer than the report holds, exactly as many, and one more.
    f.aural.clear();
    for (alerts, left_out) in [(1_019, 0), (1_022, 0), (1_023, 1)] {
        f.alerts = (0..alerts).map(|key| conflict(key, 1)).collect();
        let whole = report_of(&f, &scratch, &[]);
        assert_eq!(whole.items.len(), 1_024.min(alerts as usize + 2));
        assert_eq!(whole.left_out_of(dif::ITEM_STATUS), left_out, "{alerts}");
        assert_eq!(whole.left_out.len() as u64, left_out);
    }
    // A place past what an item can name (a u16) has no item, and is counted.
    f.alerts = (0..65_538).map(|key| conflict(key, 1)).collect();
    f.alerts[65_535].grade = 3;
    f.alerts[65_536].grade = 3;
    let far = report_of(&f, &scratch, &[]);
    assert_eq!(far.items.len(), dif::REPORT_ITEMS_MAX);
    assert_eq!(far.items.last().unwrap().index, u16::MAX);
    assert_eq!(far.left_out_of(dif::ITEM_ALERT), 65_538 - 1_024);
}

// Derivation: a full report of 1,024 items keeps at most 128 level bust, route conformance and special
// use airspace alerts ahead of the conflict warnings (REPORT_SINGLE_AIRCRAFT_FIRST). With 1,024
// warnings and 128 of them, all 128 and 1,024 - 128 = 896 warnings have items and 128 warnings are left
// out. With 129 the same numbers have items and one of the three nets is left out: the newest, whatever
// its net, or of one start the last in the frame.
// REQ: OA-DIF-053
#[test]
fn a_full_report_keeps_the_oldest_128_alerts_of_single_aircraft_ahead_of_the_conflict_warnings() {
    const NETS: [u8; 3] = [
        dif::NET_LEVEL_BUST,
        dif::NET_ROUTE_CONFORMANCE,
        dif::NET_SPECIAL_USE_AIRSPACE,
    ];
    let warnings = (0..1_024).map(|key| dif::AlertRecord {
        grade: dif::GRADE_WARNING,
        ..alert(dif::NET_CONFLICT_ALERT, key)
    });
    let of = |added: u32, start: fn(i64) -> i64| {
        let mut f = frame();
        f.alerts = warnings.clone().collect();
        // Net by net, as a frame has them: 43 of each net at most.
        f.alerts.extend((0..added).map(|n| dif::AlertRecord {
            start_ns: start(i64::from(n)),
            ..alert(NETS[n as usize / 43], 1_024 + n)
        }));
        let report = report_of(&f, &DisplayScratch::new(0, false), &[]);
        assert_eq!(report.items.len(), dif::REPORT_ITEMS_MAX);
        let held: Vec<usize> = report.items.iter().map(|i| usize::from(i.index)).collect();
        let left: Vec<(u8, u32)> = report.left_out.iter().map(|l| (l.class, l.count)).collect();
        (held, left)
    };
    let newest_first = |n: i64| 1_000 - n;
    let one_start = |_: i64| 5;
    let conflicts = (dif::NET_CONFLICT_ALERT, 128);
    for start in [newest_first, one_start] {
        let (held, left) = of(128, start);
        assert!(held.into_iter().eq((0..896).chain(1_024..1_152)));
        assert_eq!(left, [conflicts]);
    }
    let (held, left) = of(129, newest_first);
    assert!(held.into_iter().eq((0..896).chain(1_025..1_153)));
    assert_eq!(left, [conflicts, (dif::NET_LEVEL_BUST, 1)]);
    let (held, left) = of(129, one_start);
    assert!(held.into_iter().eq((0..896).chain(1_024..1_152)));
    assert_eq!(left, [conflicts, (dif::NET_SPECIAL_USE_AIRSPACE, 1)]);
}

// Derivation: 129 level busts, 800 conflict warnings and 200 cautions: 128 + 800 have items, then the
// last level bust, and 1,024 - 929 = 95 cautions. With 1,000 terrain warnings and 100 level busts
// nothing of a level bust goes ahead of terrain: 24 have items, and none of the 10 conflict warnings.
// REQ: OA-DIF-053
#[test]
fn alerts_of_single_aircraft_past_the_bound_wait_for_the_warnings_and_none_goes_before_terrain() {
    let conflict = |key, grade| dif::AlertRecord {
        grade,
        ..alert(dif::NET_CONFLICT_ALERT, key)
    };
    let level = |key| alert(dif::NET_LEVEL_BUST, key);
    let mut f = frame();
    f.alerts.extend((0..200).map(|key| conflict(key, 2)));
    f.alerts.extend((200..1_000).map(|key| conflict(key, 3)));
    f.alerts.extend((1_000..1_129).map(level));
    let held = |f: &PresentationFrame| -> Vec<usize> {
        let report = report_of(f, &DisplayScratch::new(0, false), &[]);
        report.items.iter().map(|i| usize::from(i.index)).collect()
    };
    assert!(held(&f).into_iter().eq((0..95).chain(200..1_129)));
    let terrain = (110..1_110).map(|key| dif::AlertRecord {
        state: dif::MARK_WARNING,
        ..alert(dif::NET_TERRAIN, key)
    });
    f.alerts = (0..10).map(|key| conflict(key, 3)).collect();
    f.alerts.extend((10..110).map(level));
    f.alerts.extend(terrain);
    assert!(held(&f).into_iter().eq((10..34).chain(110..1_110)));
}
