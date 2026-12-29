//! The presentation report: the engine takes a display's report of each frame, raises DISPLAY NOT
//! PRESENTING when a display that reported stops, counts the required items a display did not
//! present, and refuses a report for a frame it never sent (row w2-73, step 4, OA-DIF-013 to
//! OA-DIF-018).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::display_report::{Refusal, MISSED_REPORTS_LIMIT, RESPONSE_LIMIT_NS};
use crate::runtime::RegionalRuntime;
use crate::runtime::{regional_accept_report, regional_display_report, regional_step};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use oa_display_interface as dif;

const SEED: u64 = 20_261_201;

/// A drawn runtime and the load that feeds it.
struct Rig {
    runtime: RegionalRuntime,
    load: ScaleLoad,
    second: u32,
}

impl Rig {
    fn new(aircraft: usize) -> Self {
        let load = ScaleLoad::new(LoadSpec {
            seed: SEED,
            aircraft,
            variant: LoadVariant::Dense,
        });
        let runtime =
            new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false).expect("runtime");
        Self {
            runtime,
            load,
            second: 0,
        }
    }

    /// One update; the frame it published.
    fn step(&mut self) -> dif::PresentationFrame {
        self.second += 1;
        regional_step(
            &mut self.runtime,
            &self.load.batch(self.second).expect("batch"),
        )
        .expect("step");
        self.runtime.presentation_frame().expect("a frame").clone()
    }

    /// The display's report of the frame just drawn, made `latency_ns` after the frame's time.
    fn report(&mut self, latency_ns: i64) -> Vec<u8> {
        regional_display_report(&mut self.runtime, 1, latency_ns)
            .expect("a report")
            .0
            .to_vec()
    }

    /// The number of the frame the engine matches a report to.
    fn answers(&mut self, bytes: &[u8]) -> u64 {
        self.runtime.display_report_answers(bytes)
    }

    fn accept(&mut self, bytes: &[u8]) -> Result<crate::display_report::Taken, Refusal> {
        regional_accept_report(&mut self.runtime, bytes)
    }
}

fn status_of(frame: &dif::PresentationFrame, kind: u8) -> Option<&dif::StatusRecord> {
    frame.statuses.iter().find(|s| s.kind == kind)
}

/// The numbers of the messages DISPLAY NOT PRESENTING and REQUIRED NOT PRESENTED in
/// `docs/operations/messages.toml`.
const MSG_NOT_PRESENTING: u16 = 564;
const MSG_REQUIRED_NOT_PRESENTED: u16 = 565;
/// The number of ENTRY NOT AUDITED in the same list.
const MSG_ENTRY_NOT_AUDITED: u16 = 827;

// REQ: OA-DIF-017
#[test]
fn a_display_that_reports_every_frame_in_time_raises_nothing() {
    let mut rig = Rig::new(60);
    for _ in 0..12 {
        let frame = rig.step();
        assert!(status_of(&frame, dif::STATUS_DISPLAY_NOT_PRESENTING).is_none());
        assert!(status_of(&frame, dif::STATUS_REQUIRED_NOT_PRESENTED).is_none());
        let bytes = rig.report(10_000_000);
        let taken = rig.accept(&bytes).expect("taken");
        assert!(taken.on_time);
        assert_eq!(taken.not_presented, [0; dif::REASONS]);
        assert_eq!(rig.runtime.display_reports_missed(), 0);
    }
    let counts = rig.runtime.display_report_counts();
    assert_eq!((counts.taken, counts.on_time, counts.late), (12, 12, 0));
    assert_eq!(counts.refused, [0; 4]);
    assert_eq!(counts.not_presented, [0; dif::REASONS]);
}

// REQ: OA-DIF-017
#[test]
fn a_display_that_stops_reporting_is_named_after_the_limit_and_cleared_by_its_first_good_report() {
    let mut rig = Rig::new(60);
    // Reporting for three frames arms the watch.
    for _ in 0..3 {
        rig.step();
        let bytes = rig.report(10_000_000);
        rig.accept(&bytes).expect("taken");
    }
    // Then it goes silent: the status stands in the frame that follows the limit's worth of
    // frames with no good report, and in none before.
    let mut raised_at = None;
    for n in 1..=8u64 {
        let frame = rig.step();
        let standing = status_of(&frame, dif::STATUS_DISPLAY_NOT_PRESENTING);
        if standing.is_some() && raised_at.is_none() {
            raised_at = Some(n);
        }
        assert_eq!(standing.is_some(), n > MISSED_REPORTS_LIMIT, "frame {n}");
        if let Some(status) = standing {
            assert_eq!(status.flags, dif::FLAG_REQUIRED);
            assert_eq!(status.msg, MSG_NOT_PRESENTING);
            assert_eq!(status.next_step, dif::STEP_REPORT_TO_TECHNICIAN);
        }
    }
    assert_eq!(raised_at, Some(MISSED_REPORTS_LIMIT + 1));
    assert_eq!(rig.runtime.display_reports_missed(), 8);
    // A late report is read and counted, and does not clear it.
    let late = rig.report(RESPONSE_LIMIT_NS + 1);
    let taken = rig.accept(&late).expect("taken");
    assert!(!taken.on_time);
    let frame = rig.step();
    assert!(status_of(&frame, dif::STATUS_DISPLAY_NOT_PRESENTING).is_some());
    // The first good report clears it in the next frame.
    let good = rig.report(RESPONSE_LIMIT_NS);
    assert!(rig.accept(&good).expect("taken").on_time);
    let frame = rig.step();
    assert!(status_of(&frame, dif::STATUS_DISPLAY_NOT_PRESENTING).is_none());
    // Only the frame just sent waits for its report.
    assert_eq!(rig.runtime.display_reports_missed(), 1);
}

/// Steps, reporting each frame in full, until the frame holds a conflict alert for which `want`
/// is true of its grade; the frame and the index of that alert.
fn step_to_conflict(rig: &mut Rig, want: impl Fn(u8) -> bool) -> (dif::PresentationFrame, usize) {
    for _ in 0..60 {
        let frame = rig.step();
        if let Some(at) = frame
            .alerts
            .iter()
            .position(|a| a.net == dif::NET_CONFLICT_ALERT && want(a.grade))
        {
            return (frame, at);
        }
        let bytes = rig.report(10_000_000);
        rig.accept(&bytes).expect("taken");
    }
    panic!("no conflict alert of the wanted grade in 60 frames");
}

/// The display's report of the frame just sent with the conflict alert at `index` said to have
/// found the list full; what the engine took of it.
fn report_list_full(
    rig: &mut Rig,
    index: usize,
) -> (
    crate::display_report::Taken,
    crate::display_report::ReportCounts,
) {
    let bytes = rig.report(10_000_000);
    let mut report = dif::decode_report(&bytes).expect("a report");
    let item = report
        .items
        .iter_mut()
        .find(|i| i.section == dif::ITEM_ALERT && usize::from(i.index) == index)
        .expect("the alert is required");
    item.outcome = dif::OUTCOME_NOT_PRESENTED;
    item.reason = dif::REASON_LIST_FULL;
    let mut told = Vec::new();
    dif::encode_report(&report, &mut told).expect("encodes");
    let taken = rig.accept(&told).expect("taken");
    (taken, rig.runtime.display_report_counts())
}

/// The report of the frame just sent, with its item of status kind `class` said to be not presented
/// for `reason`, and every other item presented.
fn report_status_missing(rig: &mut Rig, class: u8, reason: u8) {
    let bytes = rig.report(10_000_000);
    let mut report = dif::decode_report(&bytes).expect("a report");
    let mut marked = 0;
    for item in &mut report.items {
        (item.outcome, item.reason) = (dif::OUTCOME_PRESENTED, 0);
        if item.section == dif::ITEM_STATUS && item.class == class {
            (item.outcome, item.reason) = (dif::OUTCOME_NOT_PRESENTED, reason);
            marked += 1;
        }
    }
    assert_eq!(marked, 1);
    let mut told = Vec::new();
    dif::encode_report(&report, &mut told).expect("encodes");
    rig.accept(&told).expect("taken");
}

// Derivation: a display made before status kind 30 reports it not drawn in every frame, and the
// status stands to the end of the session. Three frames of that raise nothing, and each is counted
// under the kind. A display that knows the line and had no room for it raises the status, and so
// does any other status an old display does not draw.
// REQ: OA-DIF-018, OA-AUDIT-018
#[test]
fn an_older_display_that_does_not_draw_the_missing_records_raises_no_status_for_ever() {
    let mut rig = Rig::new(60);
    crate::runtime::regional_set_entries_unrecorded(&mut rig.runtime, 1);
    let kind = usize::from(dif::STATUS_ENTRY_NOT_AUDITED);
    for n in 1..=3 {
        let frame = rig.step();
        let line = status_of(&frame, dif::STATUS_ENTRY_NOT_AUDITED).expect("the line stands");
        assert_eq!(line.flags, dif::FLAG_REQUIRED);
        assert_eq!(line.next_step, dif::STEP_REPORT_TO_TECHNICIAN);
        assert_eq!(line.msg, MSG_ENTRY_NOT_AUDITED);
        assert!(status_of(&frame, dif::STATUS_REQUIRED_NOT_PRESENTED).is_none());
        report_status_missing(
            &mut rig,
            dif::STATUS_ENTRY_NOT_AUDITED,
            dif::REASON_NOT_DRAWN,
        );
        let counts = rig.runtime.display_report_counts();
        assert_eq!(counts.statuses_by_kind[kind], n);
    }
    let frame = rig.step();
    assert!(status_of(&frame, dif::STATUS_REQUIRED_NOT_PRESENTED).is_none());
    report_status_missing(
        &mut rig,
        dif::STATUS_ENTRY_NOT_AUDITED,
        dif::REASON_OFF_AREA,
    );
    let frame = rig.step();
    assert!(status_of(&frame, dif::STATUS_REQUIRED_NOT_PRESENTED).is_some());
}

// REQ: OA-DIF-018
#[test]
fn a_required_alert_reported_not_presented_for_a_full_list_is_counted_by_its_reason() {
    let mut rig = Rig::new(2500);
    let (_, at) = step_to_conflict(&mut rig, |g| g >= dif::GRADE_WARNING);
    let before = rig.runtime.display_report_counts();
    let (taken, after) = report_list_full(&mut rig, at);
    let list_full = usize::from(dif::REASON_LIST_FULL) - 1;
    assert!(taken.not_presented[list_full] >= 1);
    assert!(after.not_presented[list_full] > before.not_presented[list_full]);
    assert!(after.alerts_by_net[usize::from(dif::NET_CONFLICT_ALERT)] >= 1);
    // The next frame says so, by reason.
    let frame = rig.step();
    let status = status_of(&frame, dif::STATUS_REQUIRED_NOT_PRESENTED).expect("the count stands");
    assert!(status.text.as_str().contains("LIST FULL"));
    assert_eq!(status.flags, dif::FLAG_REQUIRED);
    assert_eq!(status.msg, MSG_REQUIRED_NOT_PRESENTED);
}

// REQ: OA-DIF-018
#[test]
fn pairs_below_warning_past_the_rows_are_counted_and_do_not_raise_the_status() {
    let mut rig = Rig::new(2500);
    let (_, at) = step_to_conflict(&mut rig, |g| g != 0 && g < dif::GRADE_WARNING);
    let before = rig.runtime.display_report_counts();
    let (taken, after) = report_list_full(&mut rig, at);
    let list_full = usize::from(dif::REASON_LIST_FULL) - 1;
    // Counted all the same, in the answer and over the run.
    assert!(taken.not_presented[list_full] >= 1);
    assert!(after.not_presented[list_full] > before.not_presented[list_full]);
    // The status that follows is raised by nothing else of the report.
    let frame = rig.step();
    assert!(status_of(&frame, dif::STATUS_REQUIRED_NOT_PRESENTED).is_none());
}

// Derivation: the alert is presented, by the strip alone: the engine counts it apart, has nothing
// not presented and raises nothing.
// REQ: OA-DIF-054
#[test]
fn an_alert_shown_by_the_strip_alone_is_counted_apart_and_raises_nothing() {
    let mut rig = Rig::new(2500);
    let (_, at) = step_to_conflict(&mut rig, |g| g >= dif::GRADE_WARNING);
    let bytes = rig.report(10_000_000);
    let mut report = dif::decode_report(&bytes).expect("a report");
    for item in &mut report.items {
        (item.outcome, item.reason) = (dif::OUTCOME_PRESENTED, 0);
    }
    report.strip_only = vec![u16::try_from(at).expect("a place")];
    let mut told = Vec::new();
    dif::encode_report(&report, &mut told).expect("encodes");
    let before = rig.runtime.display_report_counts();
    let taken = rig.accept(&told).expect("taken");
    assert_eq!(taken.not_presented, [0; dif::REASONS]);
    let counts = rig.runtime.display_report_counts();
    assert_eq!(counts.strip_only, before.strip_only + 1);
    let frame = rig.step();
    assert!(status_of(&frame, dif::STATUS_REQUIRED_NOT_PRESENTED).is_none());
}

// REQ: OA-DIF-018
#[test]
fn the_two_statuses_not_presented_are_counted_and_do_not_raise_the_status_again() {
    let mut rig = Rig::new(2500);
    let (_, at) = step_to_conflict(&mut rig, |g| g >= dif::GRADE_WARNING);
    report_list_full(&mut rig, at);
    // The status stands in the next frame; the display reports it, and every other item, as not
    // presented only for itself.
    let frame = rig.step();
    assert!(status_of(&frame, dif::STATUS_REQUIRED_NOT_PRESENTED).is_some());
    let bytes = rig.report(10_000_000);
    let mut report = dif::decode_report(&bytes).expect("a report");
    let mut marked = 0;
    for item in &mut report.items {
        if item.section == dif::ITEM_STATUS && item.class == dif::STATUS_REQUIRED_NOT_PRESENTED {
            item.outcome = dif::OUTCOME_NOT_PRESENTED;
            item.reason = dif::REASON_OFF_AREA;
            marked += 1;
        }
    }
    assert_eq!(marked, 1);
    let mut told = Vec::new();
    dif::encode_report(&report, &mut told).expect("encodes");
    rig.accept(&told).expect("taken");
    let counts = rig.runtime.display_report_counts();
    assert_eq!(
        counts.statuses_by_kind[usize::from(dif::STATUS_REQUIRED_NOT_PRESENTED)],
        1
    );
    assert!(counts.not_presented[usize::from(dif::REASON_OFF_AREA) - 1] >= 1);
    // Nothing else was left out, so the status does not stand again.
    let frame = rig.step();
    assert!(status_of(&frame, dif::STATUS_REQUIRED_NOT_PRESENTED).is_none());
}

// REQ: OA-DIF-016
#[test]
fn a_report_for_a_frame_the_engine_never_sent_is_refused_and_counted() {
    let mut rig = Rig::new(60);
    rig.step();
    let good = rig.report(10_000_000);
    let mut report = dif::decode_report(&good).expect("a report");
    report.frame_digest = [0xEE; 32];
    let mut stranger = Vec::new();
    dif::encode_report(&report, &mut stranger).expect("encodes");
    assert_eq!(rig.accept(&stranger), Err(Refusal::FrameUnknown));
    assert_eq!(rig.runtime.display_report_counts().refused, [0, 1, 0, 0]);
    // It does not arm the watch and answers nothing: the frame is still open to its own report.
    assert_eq!(rig.runtime.display_reports_missed(), 0);
    assert!(rig.accept(&good).is_ok());
    // The same report again is a repeat; bytes that are not a report are not one.
    assert_eq!(rig.accept(&good), Err(Refusal::Repeated));
    let mut broken = good.clone();
    broken[0] = b'X';
    assert_eq!(
        rig.accept(&broken),
        Err(Refusal::NotWellFormed(dif::ReportError::BadMagic))
    );
    assert_eq!(rig.runtime.display_report_counts().refused, [1, 1, 1, 0]);
}

// REQ: OA-DIF-019
#[test]
fn the_rows_a_report_states_are_read_and_not_acted_on() {
    let mut rig = Rig::new(60);
    rig.step();
    let good = rig.report(10_000_000);
    // The reference display states its rows (minor 1), and the engine takes the report.
    let mut report = dif::decode_report(&good).expect("a report");
    assert!(report.rows_stated);
    let counts = |rig: &Rig| rig.runtime.display_report_counts();
    // Rows within the room kept for them are taken whatever they say.
    report.rows = (0..8)
        .map(|index| dif::ReportRow {
            list: dif::ROW_LIST_TERRAIN,
            index: 900 + index,
        })
        .collect();
    let mut bytes = Vec::new();
    dif::encode_report(&report, &mut bytes).expect("encodes");
    assert!(rig.accept(&bytes).is_ok());
    assert_eq!(counts(&rig).refused, [0; 4]);
    // Rows are not part of what makes a report good: a report with none, or of minor 0, is taken
    // as one with rows is.
    rig.step();
    let mut report = dif::decode_report(&rig.report(10_000_000)).expect("a report");
    report.rows.clear();
    report.rows_stated = false;
    report.text = None;
    report.aural = None;
    report.rows.clear();
    let mut bytes = Vec::new();
    dif::encode_report(&report, &mut bytes).expect("encodes");
    assert!(rig.accept(&bytes).is_ok());
}

// Derivation: the floors are 240 tenths of a minute for text read quickly (24 minutes) and 160 for
// the rest (16 minutes). Each case is one frame answered by one report: at the floor is not under
// it, one tenth under is, a class with no text drawn (0) is not, both classes under make one
// count not two, and a report of minor 1, which states no text, is taken and is not counted as
// stated. The reference display's own report (24.0 and 16.8) is at or over both floors.
// REQ: OA-DIF-030
#[test]
fn a_frame_drawn_with_text_under_a_floor_is_counted_once_and_a_report_that_states_none_is_not() {
    let mut rig = Rig::new(60);
    // (quick, other, counted under the floor), `None` for a report that states no text.
    let cases = [
        (Some((240, 160)), false),
        (Some((239, 160)), true),
        (Some((240, 159)), true),
        (Some((239, 159)), true),
        (Some((0, 0)), false),
        (Some((0, 159)), true),
        (Some((239, 0)), true),
        (Some((u16::MAX, u16::MAX)), false),
        (None, false),
    ];
    let (mut stated, mut under) = (0u64, 0u64);
    for (case, counted) in cases {
        rig.step();
        let mut report = dif::decode_report(&rig.report(10_000_000)).expect("a report");
        // The reference display states its text at the floors or over them.
        let text = report.text.expect("the reference display states its text");
        assert!(
            text.quick_tenths >= 240 && text.other_tenths >= 160,
            "{text:?}"
        );
        report.text = case.map(|(quick_tenths, other_tenths)| dif::ReportText {
            quick_tenths,
            other_tenths,
        });
        // A report that states no text is of minor 1 and states no aural entries either.
        if case.is_none() {
            report.aural = None;
        }
        let mut bytes = Vec::new();
        dif::encode_report(&report, &mut bytes).expect("encodes");
        assert!(rig.accept(&bytes).is_ok(), "{case:?}");
        stated += u64::from(case.is_some());
        under += u64::from(counted);
        let counts = rig.runtime.display_report_counts();
        assert_eq!(
            (counts.text_stated, counts.text_below_floor_frames),
            (stated, under),
            "{case:?}"
        );
    }
    // A report that is refused counts nothing: the frame was answered, so this is a repeat.
    let before = rig.runtime.display_report_counts();
    let mut report = dif::decode_report(&rig.report(10_000_000)).expect("a report");
    report.text = Some(dif::ReportText {
        quick_tenths: 1,
        other_tenths: 1,
    });
    let mut bytes = Vec::new();
    dif::encode_report(&report, &mut bytes).expect("encodes");
    assert_eq!(rig.accept(&bytes), Err(Refusal::Repeated));
    let after = rig.runtime.display_report_counts();
    assert_eq!(after.text_stated, before.text_stated);
    assert_eq!(
        after.text_below_floor_frames,
        before.text_below_floor_frames
    );
}

// REQ: OA-DIF-016
#[test]
fn a_report_goes_to_the_log_as_its_bytes_and_a_replay_raises_what_the_run_raised() {
    use crate::input_log::{apply_input as apply, decode_input, encode_input, Evidence, LogInput};
    // The run: reports for three frames, silence, then reports again.
    let mut live = Rig::new(60);
    let mut replay = Rig::new(60);
    for n in 1..=12u32 {
        let a = live.step();
        let b = replay.step();
        assert_eq!(
            live.runtime.presentation_digest(),
            replay.runtime.presentation_digest()
        );
        assert_eq!(a, b, "frame {n}");
        if (4..=9).contains(&n) {
            continue;
        }
        let bytes = live.report(10_000_000);
        // The record is the report's own bytes and reads back as itself.
        let answers = live.answers(&bytes);
        assert_eq!(answers, u64::from(n));
        let record = LogInput::DisplayReport {
            answers,
            bytes: bytes.clone(),
        };
        let (kind, body) = encode_input(&record).expect("encodes");
        assert_eq!(kind, 41);
        assert_eq!(body[..8], answers.to_le_bytes());
        assert_eq!(body[8..], bytes);
        let back = decode_input(kind, &body).expect("decodes");
        assert!(
            matches!(&back, LogInput::DisplayReport { answers: a, bytes: b } if *a == answers && *b == bytes)
        );
        // The run takes it through the entry point; the replay applies the record.
        live.accept(&bytes).expect("taken");
        let applied = apply(&mut replay.runtime, &back);
        assert!(
            matches!(&applied.evidence, Evidence::Done(text) if text.starts_with("display report on time")),
            "{:?}",
            applied.evidence.line()
        );
    }
    // The silent frames raised the status in both, in the same frames: the digests above agree.
    assert_eq!(
        live.runtime.display_report_counts(),
        replay.runtime.display_report_counts()
    );
    // Too long a record is refused by the codec.
    let long = LogInput::DisplayReport {
        answers: 1,
        bytes: vec![0; dif::REPORT_MAX_LEN + 1],
    };
    assert!(encode_input(&long).is_err());
    // A refused report is evidence too, not an error of the session.
    let stranger = LogInput::DisplayReport {
        answers: 0,
        bytes: vec![0; 70],
    };
    let applied = apply(&mut replay.runtime, &stranger);
    assert!(
        matches!(&applied.evidence, Evidence::Done(t) if t == "display report refused: report_bad_magic")
    );
}

// REQ: OA-DIF-014
#[test]
fn a_report_lists_the_required_items_of_its_frame_each_once_and_no_others() {
    let mut rig = Rig::new(2500);
    let mut frame = rig.step();
    while !frame
        .alerts
        .iter()
        .any(|a| a.net == dif::NET_CONFLICT_ALERT)
    {
        frame = rig.step();
    }
    // Every alert is required; every status is, but the count of tracks not eligible for reduced
    // separation.
    assert!(frame.alerts.iter().all(|a| a.flags == dif::FLAG_REQUIRED));
    assert!(frame
        .statuses
        .iter()
        .all(|s| s.flags == dif::FLAG_REQUIRED || s.kind == dif::STATUS_ISR));
    let bytes = rig.report(1);
    let report = dif::decode_report(&bytes).expect("a report");
    let required_statuses = frame
        .statuses
        .iter()
        .filter(|s| s.flags & dif::FLAG_REQUIRED != 0)
        .count();
    assert_eq!(report.items.len(), frame.alerts.len() + required_statuses);
    let (alerts, statuses) = report.items.split_at(frame.alerts.len());
    for (item, alert) in alerts.iter().zip(&frame.alerts) {
        assert_eq!(
            (item.section, item.class, item.key_a, item.key_b),
            (dif::ITEM_ALERT, alert.net, alert.key_a, alert.key_b)
        );
    }
    assert!(statuses.iter().all(|i| i.section == dif::ITEM_STATUS));
    // A report that leaves one out, or names another in its place, is refused and counted.
    let mut short = report.clone();
    short.items.remove(0);
    let mut told = Vec::new();
    dif::encode_report(&short, &mut told).expect("encodes");
    assert_eq!(rig.accept(&told), Err(Refusal::ItemsMismatch));
    let mut other = report.clone();
    other.items[0].key_a ^= 1;
    told.clear();
    dif::encode_report(&other, &mut told).expect("encodes");
    assert_eq!(rig.accept(&told), Err(Refusal::ItemsMismatch));
    assert_eq!(rig.runtime.display_report_counts().refused, [0, 0, 0, 2]);
    // Refused, neither answers the frame: its own report is still taken.
    assert!(rig.accept(&bytes).is_ok());
}

// REQ: OA-DIF-015, OA-DIF-018
#[test]
fn open_mode_c_intruder_and_special_use_alerts_are_presented_so_nothing_required_stands() {
    use oa_display_interface::{AlertRecord, FLAG_REQUIRED};
    let mut rig = Rig::new(60);
    let mut frame = rig.step();
    for _ in 0..3 {
        frame = rig.step();
    }
    // The frame as the engine published it, with an open mode C intruder pair, a special use
    // airspace alert and a conflict probe result added. There are fewer pairs than list rows.
    let tracks: Vec<u32> = frame.tracks.iter().map(|t| t.key).take(4).collect();
    assert!(tracks.len() == 4);
    let base = frame.alerts.len();
    let alert = |net: u8, key_a: u32, key_b: u32, flags: u8| AlertRecord {
        net,
        key_a,
        key_b,
        mark_a: key_a,
        flags,
        margin: dif::NO_MARGIN,
        ..AlertRecord::default()
    };
    frame.alerts.extend([
        alert(
            dif::NET_MODE_C_INTRUDER,
            tracks[0],
            tracks[1],
            FLAG_REQUIRED,
        ),
        alert(dif::NET_MODE_C_INTRUDER, tracks[2], 0xABCDEF, FLAG_REQUIRED),
        alert(dif::NET_SPECIAL_USE_AIRSPACE, tracks[3], 7, FLAG_REQUIRED),
        alert(dif::NET_CONFLICT_PROBE, tracks[0], tracks[3], 0),
    ]);
    let report = crate::runtime::regional_draw_and_report(
        &mut rig.runtime,
        &frame,
        &oa_reference_display::report::ReportId {
            frame_digest: [1; 32],
            position: 1,
            display_seq: 1,
            visible_ns: 0,
        },
    )
    .expect("drawn");
    // The probe result is not required: no report names it.
    assert!(report
        .items
        .iter()
        .all(|i| i.section != dif::ITEM_ALERT || i.class != dif::NET_CONFLICT_PROBE));
    let added: Vec<_> = report
        .items
        .iter()
        .filter(|i| i.section == dif::ITEM_ALERT && usize::from(i.index) >= base)
        .collect();
    assert_eq!(added.len(), 3);
    // Every required item of the frame is presented, so REQUIRED NOT PRESENTED does not stand.
    let missed: Vec<_> = report
        .items
        .iter()
        .filter(|i| i.outcome != dif::OUTCOME_PRESENTED)
        .map(|i| (i.section, i.class, i.index, i.reason))
        .collect();
    assert!(missed.is_empty(), "{missed:?}");
}

/// The report of the frame just drawn, every item presented, and its aural entry for the conflict
/// alert at `at` of `frame`, after `change` has had both.
fn told_of_a_sound(
    rig: &mut Rig,
    frame: &dif::PresentationFrame,
    at: usize,
    change: impl Fn(&mut dif::ReportAural, &mut dif::ReportItem),
) -> crate::display_report::ReportCounts {
    let alert = frame.alerts.get(at).expect("the alert");
    let event = frame
        .aural
        .iter()
        .position(|e| (e.key_a, e.key_b) == (alert.key_a, alert.key_b) && e.net == alert.net)
        .expect("the alert sounds");
    let bytes = rig.report(10_000_000);
    let mut report = dif::decode_report(&bytes).expect("a report");
    for item in &mut report.items {
        (item.outcome, item.reason) = (dif::OUTCOME_PRESENTED, 0);
    }
    report.strip_only.clear();
    let entries = report.aural.as_mut().expect("the display states its marks");
    for entry in entries.iter_mut() {
        entry.outcome = dif::AURAL_SHOWN;
    }
    let entry = entries
        .iter_mut()
        .find(|a| usize::from(a.index) == event)
        .expect("an entry for the sound");
    let item = report
        .items
        .iter_mut()
        .find(|i| i.section == dif::ITEM_ALERT && usize::from(i.index) == at)
        .expect("the alert is required");
    change(entry, item);
    let mut told = Vec::new();
    dif::encode_report(&report, &mut told).expect("encodes");
    rig.accept(&told).expect("taken");
    rig.runtime.display_report_counts()
}

// Derivation: a display that states no mark for a sounding conflict alert is counted once for that
// report, and one that marks every sound is not.
// REQ: OA-DIF-067
#[test]
fn a_sound_due_with_no_mark_shown_is_counted() {
    let mut rig = Rig::new(2500);
    let (frame, at) = step_to_conflict(&mut rig, |_| true);
    let before = rig.runtime.display_report_counts().aural_not_shown_frames;
    let counts = told_of_a_sound(&mut rig, &frame, at, |entry, _| {
        entry.outcome = dif::AURAL_NOT_SHOWN;
    });
    assert_eq!(counts.aural_not_shown_frames, before + 1);
    let frame = rig.step();
    let counts = told_of_a_sound(&mut rig, &frame, at, |_, _| {});
    assert_eq!(counts.aural_not_shown_frames, before + 1);
}

// Derivation: the row written at the close is absent before any report and then states the counts.
// REQ: OA-DIF-068
#[test]
fn the_counts_of_the_reports_are_written_as_one_row() {
    let mut rig = Rig::new(2500);
    assert_eq!(rig.runtime.display_report_counts().row(), None);
    let (frame, at) = step_to_conflict(&mut rig, |_| true);
    let counts = told_of_a_sound(&mut rig, &frame, at, |entry, _| {
        entry.outcome = dif::AURAL_NOT_SHOWN;
    });
    let row = counts.row().unwrap();
    assert!(row.starts_with("DISPLAY_COUNTS\ttaken="), "{row}");
    assert!(row.contains("\taural_not_shown_frames=1\t"), "{row}");
}

// Derivation: a mark for a sound whose alert the display states it did not draw is counted, apart
// from a sound with no mark.
// REQ: OA-DIF-067
#[test]
fn a_sound_marked_with_no_alert_drawn_is_counted() {
    let mut rig = Rig::new(2500);
    let (frame, at) = step_to_conflict(&mut rig, |_| true);
    let before = rig.runtime.display_report_counts();
    let counts = told_of_a_sound(&mut rig, &frame, at, |_, item| {
        item.outcome = dif::OUTCOME_NOT_PRESENTED;
        item.reason = dif::REASON_NOT_DRAWN;
    });
    assert_eq!(
        counts.aural_without_alert_frames,
        before.aural_without_alert_frames + 1
    );
    assert_eq!(counts.aural_not_shown_frames, before.aural_not_shown_frames);
}
