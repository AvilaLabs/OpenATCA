//! The kit's checks, run against displays written here: one that is honest and several that fail
//! in one way each. A check that fails on the right display and passes on the honest one is a
//! check that looks at what it says it looks at (OA-DIF-020).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_kit::dif::{self, AlertRecord, EntryResult, PresentationFrame, StatusRecord};
use oa_display_kit::{
    evaluate, play, render, DisplayUnderTest, Reply, Scenario, Status, Step, Verdict, FIRST_LINE,
    VISIBLE_LIMIT_NS,
};

fn pair(grade: u8, rank: u16, tie: u8) -> AlertRecord {
    AlertRecord {
        net: dif::NET_CONFLICT_ALERT,
        key_a: 0x100 + u32::from(rank),
        key_b: 0x200 + u32::from(rank),
        grade,
        rank,
        flags: dif::FLAG_REQUIRED,
        tie,
        margin: dif::NO_MARGIN,
        ..AlertRecord::default()
    }
}

fn status(kind: u8) -> StatusRecord {
    StatusRecord {
        kind,
        flags: dif::FLAG_REQUIRED,
        ..StatusRecord::default()
    }
}

/// The event of `phase` for `alert`, as the list gives it; none for a net that does not sound.
fn sound_of(alert: &AlertRecord, phase: u8) -> Option<dif::AuralEvent> {
    Some(dif::AuralEvent {
        kind: oa_display_kit::aural::kind_of(alert.net)?,
        net: alert.net,
        key_a: alert.key_a,
        key_b: alert.key_b,
        key_c: alert.key_c,
        alert_start_ns: alert.start_ns,
        grade: alert.grade,
        phase,
        stop_reason: if phase == dif::AURAL_STOP {
            dif::AURAL_STOP_ACKNOWLEDGED
        } else {
            dif::AURAL_NO_STOP
        },
        start_ns: 0,
    })
}

/// A frame with one alert at each grade, a tie of two terrain alerts, a probe result that is not
/// required, a status and an entry result.
fn frame() -> PresentationFrame {
    let mut f = PresentationFrame::default();
    f.header.engine_time_ns = 5_000_000_000;
    f.alerts = vec![
        pair(3, 0, 0),
        pair(2, 1, 0),
        pair(1, 2, 0),
        AlertRecord {
            net: dif::NET_TERRAIN,
            key_a: 0x300,
            flags: dif::FLAG_REQUIRED,
            ..AlertRecord::default()
        },
        AlertRecord {
            net: dif::NET_TERRAIN,
            key_a: 0x301,
            flags: dif::FLAG_REQUIRED,
            rank: 1,
            tie: 1,
            ..AlertRecord::default()
        },
        AlertRecord {
            net: dif::NET_CONFLICT_PROBE,
            key_a: 0x400,
            ..AlertRecord::default()
        },
    ];
    // The three pairs and the two terrain alerts sound, from this frame.
    f.aural = f
        .alerts
        .iter()
        .filter_map(|a| sound_of(a, dif::AURAL_START))
        .collect();
    f.statuses = vec![status(dif::STATUS_FROZEN), status(dif::STATUS_FEED)];
    f.entries = vec![EntryResult {
        channel: dif::ENTRY_CHANNEL_CONSOLE,
        state: dif::ENTRY_RECORDING,
        ..EntryResult::default()
    }];
    f
}

/// `frame()` one frame later: the sounds are the same, so they continue.
fn frame_after() -> PresentationFrame {
    let mut f = frame();
    for e in &mut f.aural {
        e.phase = dif::AURAL_CONTINUING;
    }
    f
}

fn bytes_of(f: &PresentationFrame) -> Vec<u8> {
    let mut out = Vec::new();
    dif::encode(f, &mut out).unwrap();
    out
}

fn step(bytes: Vec<u8>) -> Step {
    Step::Frame {
        file: "f.hex".into(),
        bytes,
        answers_entry: false,
        refused_version: false,
    }
}

fn scenario(steps: Vec<Step>) -> Scenario {
    Scenario {
        name: "s".into(),
        exercises: "a test".into(),
        steps,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Rows {
    InOrder,
    /// The tie of the two terrain alerts shown the other way round.
    TieSwapped,
    /// A pair above the one before it in the published order.
    Reversed,
    /// A report of minor 0.
    Unstated,
}

#[derive(Clone, Copy, PartialEq)]
enum Refusal {
    Says(&'static str),
    Silent,
    /// Draws the frame it should refuse.
    Draws,
}

/// A display that reads the frame and reports it, with one fault chosen.
struct Fake {
    drop_first: bool,
    extra_item: bool,
    /// The place of an alert reported not presented, and why.
    not_presented: Option<(usize, u8)>,
    wrong_digest: bool,
    /// What the report says the draw took, nanoseconds.
    latency_ns: i64,
    sleep_ms: u64,
    rows: Rows,
    /// The smallest text the report states, in tenths of an arc minute (quick, other); a report of
    /// minor 0 states none whatever this says.
    text: Option<(u16, u16)>,
    refusal: Refusal,
    /// The request the display builds for an entry: the entry itself, another, bytes that are not
    /// a request, or none (it cannot be driven).
    entry: u8,
    /// What the report says of the sounding events: nothing, each shown, or the first not shown.
    aural: Aural,
}

#[derive(Clone, Copy, PartialEq)]
enum Aural {
    Unstated,
    Shown,
    FirstNotShown,
}

impl Fake {
    fn honest() -> Self {
        Self {
            drop_first: false,
            extra_item: false,
            not_presented: None,
            wrong_digest: false,
            latency_ns: 2_000_000,
            sleep_ms: 0,
            rows: Rows::InOrder,
            text: Some((240, 168)),
            refusal: Refusal::Says("INTERFACE VERSION NOT SUPPORTED"),
            entry: 0,
            aural: Aural::Shown,
        }
    }
}

impl DisplayUnderTest for Fake {
    fn present(&mut self, frame: &[u8]) -> Reply {
        std::thread::sleep(std::time::Duration::from_millis(self.sleep_ms));
        let Ok((f, info)) = dif::decode(frame) else {
            return match self.refusal {
                Refusal::Says(words) => Reply {
                    refused: Some(words.to_owned()),
                    ..Reply::default()
                },
                Refusal::Silent => Reply::default(),
                Refusal::Draws => Reply {
                    report: Some(Vec::new()),
                    ..Reply::default()
                },
            };
        };
        let mut items = Vec::new();
        for (at, a) in f.alerts.iter().enumerate() {
            if a.flags & dif::FLAG_REQUIRED != 0 {
                let (outcome, reason) = match self.not_presented {
                    Some((place, reason)) if place == at => (dif::OUTCOME_NOT_PRESENTED, reason),
                    _ => (dif::OUTCOME_PRESENTED, dif::REASON_NONE),
                };
                items.push(dif::ReportItem {
                    section: dif::ITEM_ALERT,
                    class: a.net,
                    index: at as u16,
                    key_a: a.key_a,
                    key_b: a.key_b,
                    outcome,
                    reason,
                    ..dif::ReportItem::default()
                });
            }
        }
        for (at, s) in f.statuses.iter().enumerate() {
            items.push(dif::ReportItem {
                section: dif::ITEM_STATUS,
                class: s.kind,
                index: at as u16,
                outcome: dif::OUTCOME_PRESENTED,
                ..dif::ReportItem::default()
            });
        }
        if self.drop_first {
            items.remove(0);
        }
        if self.extra_item {
            items.push(dif::ReportItem {
                section: dif::ITEM_STATUS,
                class: 9,
                index: 40,
                outcome: dif::OUTCOME_PRESENTED,
                ..dif::ReportItem::default()
            });
        }
        let rows = |list, places: &[u16]| -> Vec<dif::ReportRow> {
            places
                .iter()
                .map(|&index| dif::ReportRow { list, index })
                .collect()
        };
        let of_net = |net: u8| -> Vec<u16> {
            (0..f.alerts.len() as u16)
                .filter(|&at| {
                    f.alerts[usize::from(at)].net == net && f.alerts[usize::from(at)].flags != 0
                })
                .collect()
        };
        let (conflict, terrain): (&[u16], &[u16]) = match self.rows {
            Rows::InOrder | Rows::Unstated => {
                (&of_net(dif::NET_CONFLICT_ALERT), &of_net(dif::NET_TERRAIN))
            }
            Rows::TieSwapped => (&[0, 1, 2], &[4, 3]),
            Rows::Reversed => (&[1, 0, 2], &[3, 4]),
        };
        let mut all = rows(dif::ROW_LIST_CONFLICT, conflict);
        all.extend(rows(dif::ROW_LIST_TERRAIN, terrain));
        let mut digest = info.digest;
        if self.wrong_digest {
            digest[0] ^= 1;
        }
        let aural: Vec<dif::ReportAural> = f
            .aural
            .iter()
            .enumerate()
            .filter(|(_, e)| e.phase != dif::AURAL_STOP)
            .map(|(at, _)| dif::ReportAural {
                index: at as u16,
                outcome: if self.aural == Aural::FirstNotShown && at == 0 {
                    dif::AURAL_NOT_SHOWN
                } else {
                    dif::AURAL_SHOWN
                },
            })
            .collect();
        let report = dif::PresentationReport {
            display_seq: 1,
            position: 1,
            frame_digest: digest,
            visible_ns: f.header.engine_time_ns + self.latency_ns,
            items,
            rows_stated: self.rows != Rows::Unstated,
            rows: if self.rows == Rows::Unstated {
                Vec::new()
            } else {
                all
            },
            text: self.text.filter(|_| self.rows != Rows::Unstated).map(
                |(quick_tenths, other_tenths)| dif::ReportText {
                    quick_tenths,
                    other_tenths,
                },
            ),
            aural: (self.aural != Aural::Unstated
                && self.text.is_some()
                && self.rows != Rows::Unstated)
                .then_some(aural),
            left_out: Vec::new(),
            strip_only: Vec::new(),
        };
        let mut out = Vec::new();
        dif::encode_report(&report, &mut out).unwrap();
        Reply {
            report: Some(out),
            ..Reply::default()
        }
    }

    fn enter(&mut self, entry: &dif::EntryRequest) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        match self.entry {
            0 => {
                dif::encode_request(entry, &mut bytes).unwrap();
                Some(bytes)
            }
            1 => {
                let mut other = entry.clone();
                other.position += 1;
                dif::encode_request(&other, &mut bytes).unwrap();
                Some(bytes)
            }
            2 => Some(vec![1, 2, 3]),
            _ => None,
        }
    }
}

fn select() -> dif::EntryRequest {
    dif::EntryRequest {
        display_seq: 7,
        kind: dif::request_kind::SELECT,
        flags: 0,
        position: 1,
        principal: *b"ALICE\0\0\0",
        args: vec![dif::Arg::U32(0xA1B2C3)],
    }
}

fn verdicts(display: &mut Fake, steps: Vec<Step>) -> Vec<Verdict> {
    evaluate(&play(display, &[scenario(steps)]))
}

fn of<'a>(v: &'a [Verdict], id: &str) -> &'a Verdict {
    v.iter().find(|v| v.id == id).unwrap()
}

fn assert_only_fails(v: &[Verdict], failing: &[&str]) {
    for verdict in v {
        let want = failing.contains(&verdict.id);
        assert_eq!(
            verdict.status == Status::Fail,
            want,
            "{}: {:?} {}",
            verdict.id,
            verdict.status,
            verdict.reason
        );
    }
}

fn refused_frame() -> Step {
    // An unknown required section after the frame's own.
    let mut f = bytes_of(&frame());
    f.extend_from_slice(&[12, 0, 1, 0, 4, 0, 0, 0, 0, 0, 0, 0]);
    let len = f.len() as u32;
    f[8..12].copy_from_slice(&len.to_le_bytes());
    f[12..16].copy_from_slice(&11u32.to_le_bytes());
    f[96..128].fill(0);
    let digest = dif::frame_digest(&f).unwrap();
    f[96..128].copy_from_slice(&digest);
    Step::Frame {
        file: "u.hex".into(),
        bytes: f,
        answers_entry: false,
        refused_version: true,
    }
}

// REQ: OA-DIF-020
#[test]
fn an_honest_display_fails_no_check_and_the_gaps_are_named_not_checkable() {
    let v = verdicts(
        &mut Fake::honest(),
        vec![
            step(bytes_of(&frame())),
            Step::Enter(select()),
            Step::Frame {
                file: "a.hex".into(),
                bytes: bytes_of(&frame_after()),
                answers_entry: true,
                refused_version: false,
            },
            refused_frame(),
        ],
    );
    assert_only_fails(&v, &[]);
    for id in [
        "report_form",
        "reported_required",
        "nothing_unsent",
        "presented",
        "frame_digest",
        "visible_time",
        "list_order",
        "text_size",
        "entries_well_formed",
        "unknown_required_section",
        "aural_stated",
        "aural_none_for_diverging",
        "aural_presented",
    ] {
        assert_eq!(of(&v, id).status, Status::Pass, "{id}");
    }
    // The report carries neither the texts shown nor the states of the entries.
    assert_eq!(of(&v, "message_keys").status, Status::NotCheckable);
    assert_eq!(of(&v, "entry_states_shown").status, Status::NotCheckable);
    // No step stops the frames, so the silence rule asks nothing (OA-DIF-048).
    for id in ["silence_stated", "silence_quiet", "silence_entries"] {
        assert_eq!(of(&v, id).status, Status::NotCheckable, "{id}");
    }
    // The probe result is not required: five alerts and two statuses a frame, two frames answered.
    assert!(of(&v, "reported_required")
        .reason
        .contains("14 required items in 2 frames"));
}

// REQ: OA-DIF-020
#[test]
fn a_required_item_left_out_or_an_item_not_sent_is_named() {
    let v = verdicts(
        &mut Fake {
            drop_first: true,
            ..Fake::honest()
        },
        vec![step(bytes_of(&frame()))],
    );
    assert_only_fails(&v, &["reported_required"]);
    assert!(of(&v, "reported_required").notes[0].contains("net 0 at place 0"));
    let v = verdicts(
        &mut Fake {
            extra_item: true,
            ..Fake::honest()
        },
        vec![step(bytes_of(&frame()))],
    );
    assert_only_fails(&v, &["nothing_unsent"]);
    assert!(of(&v, "nothing_unsent").notes[0].contains("reported presented"));
}

// REQ: OA-DIF-020
#[test]
fn a_required_item_not_presented_needs_a_reason_the_rules_allow() {
    let run = |place, reason| {
        verdicts(
            &mut Fake {
                not_presented: Some((place, reason)),
                ..Fake::honest()
            },
            vec![step(bytes_of(&frame()))],
        )
    };
    // List full, for a pair below the warning grade: allowed (places 1 and 2 are caution and
    // advisory).
    for place in [1, 2] {
        let v = run(place, dif::REASON_LIST_FULL);
        assert_only_fails(&v, &["list_order"]);
        assert_eq!(of(&v, "presented").status, Status::Pass);
    }
    // Not for the warning pair, nor for any other net, nor for another reason.
    for (place, reason) in [
        (0, dif::REASON_LIST_FULL),
        (3, dif::REASON_LIST_FULL),
        (1, dif::REASON_OFF_AREA),
        (1, dif::REASON_NOT_DRAWN),
        (2, dif::REASON_HIDDEN_ALLOWED),
    ] {
        let v = run(place, reason);
        assert_eq!(of(&v, "presented").status, Status::Fail, "{place} {reason}");
    }
}

// REQ: OA-DIF-020
#[test]
fn a_report_that_names_another_frame_is_a_fail() {
    let v = verdicts(
        &mut Fake {
            wrong_digest: true,
            ..Fake::honest()
        },
        vec![step(bytes_of(&frame()))],
    );
    assert_only_fails(&v, &["frame_digest"]);
}

// REQ: OA-DIF-020
#[test]
fn visible_time_is_held_to_250_ms_by_the_kits_clock_and_by_the_report() {
    let one = vec![step(bytes_of(&frame()))];
    // The report says 300 ms; the frame was drawn at once.
    let v = verdicts(
        &mut Fake {
            latency_ns: 300_000_000,
            ..Fake::honest()
        },
        one.clone(),
    );
    assert_only_fails(&v, &["visible_time"]);
    assert!(of(&v, "visible_time").notes[0].contains("reported time"));
    // The report says 2 ms; the call took over 250 ms by the kit's own clock.
    let v = verdicts(
        &mut Fake {
            sleep_ms: 260,
            ..Fake::honest()
        },
        one.clone(),
    );
    assert_only_fails(&v, &["visible_time"]);
    assert!(of(&v, "visible_time").notes[0].contains("kit's own clock"));
    // A frame visible before it was made.
    let v = verdicts(
        &mut Fake {
            latency_ns: -1,
            ..Fake::honest()
        },
        one,
    );
    assert_only_fails(&v, &["visible_time"]);
    // The limit is the design's.
    assert_eq!(VISIBLE_LIMIT_NS, 250_000_000);
}

// REQ: OA-DIF-020
#[test]
fn p95_of_twenty_frames_is_the_nineteenth_so_one_slow_frame_is_allowed() {
    // One frame in twenty may be late without a fault: the rank of the 95th percentile of twenty
    // is the nineteenth.
    let mut steps = vec![step(bytes_of(&frame())); 19];
    let mut late = frame();
    late.header.sequence = 99;
    steps.push(step(bytes_of(&late)));
    struct OneLate(Fake);
    impl DisplayUnderTest for OneLate {
        fn present(&mut self, frame: &[u8]) -> Reply {
            let late = dif::decode(frame).is_ok_and(|(f, _)| f.header.sequence == 99);
            self.0.latency_ns = if late { 400_000_000 } else { 2_000_000 };
            self.0.present(frame)
        }
    }
    let rec = play(&mut OneLate(Fake::honest()), &[scenario(steps.clone())]);
    assert_eq!(of(&evaluate(&rec), "visible_time").status, Status::Pass);
    // Two late frames in twenty are over the 95th percentile.
    steps[0] = step(bytes_of(&late));
    let rec = play(&mut OneLate(Fake::honest()), &[scenario(steps)]);
    assert_eq!(of(&evaluate(&rec), "visible_time").status, Status::Fail);
}

// REQ: OA-DIF-020
#[test]
fn rows_out_of_the_published_order_fail_and_a_tie_may_swap() {
    let one = vec![step(bytes_of(&frame()))];
    let v = verdicts(
        &mut Fake {
            rows: Rows::Reversed,
            ..Fake::honest()
        },
        one.clone(),
    );
    assert_only_fails(&v, &["list_order"]);
    assert!(of(&v, "list_order").notes[0].contains("against the published order"));
    // The terrain alerts at places 3 and 4 tie: either may come first.
    let v = verdicts(
        &mut Fake {
            rows: Rows::TieSwapped,
            ..Fake::honest()
        },
        one.clone(),
    );
    assert_only_fails(&v, &[]);
    // A report of minor 0 states no rows: not checkable, and it says why.
    let v = verdicts(
        &mut Fake {
            rows: Rows::Unstated,
            ..Fake::honest()
        },
        one,
    );
    assert_only_fails(&v, &[]);
    assert_eq!(of(&v, "list_order").status, Status::NotCheckable);
    assert!(of(&v, "list_order").reason.contains("minor version 0"));
}

// Derivation: the floors are 24.0 and 16.0 arc minutes, 240 and 160 tenths. At them, and with a
// class stated as 0 (no text of it drawn), the check passes; one tenth under either class fails
// and names the class and the size; both classes stated 0 in every frame is not checkable, and so
// is a report of minor 0 or 1, which states no text.
// REQ: OA-DIF-031
#[test]
fn text_under_the_minimum_angle_is_a_fail_and_a_report_that_states_none_is_not_checkable() {
    let one = vec![step(bytes_of(&frame()))];
    let with = |text: Option<(u16, u16)>, rows: Rows| {
        verdicts(
            &mut Fake {
                text,
                rows,
                ..Fake::honest()
            },
            one.clone(),
        )
    };
    for ok in [(240, 160), (240, 0), (0, 160), (65_535, 65_535)] {
        let v = with(Some(ok), Rows::InOrder);
        assert_only_fails(&v, &[]);
        assert_eq!(of(&v, "text_size").status, Status::Pass, "{ok:?}");
    }
    for bad in [(239, 160), (240, 159), (1, 1)] {
        let v = with(Some(bad), Rows::InOrder);
        assert_only_fails(&v, &["text_size"]);
        assert!(
            of(&v, "text_size").notes[0].contains("arc minutes, under"),
            "{bad:?}"
        );
    }
    let v = with(Some((239, 160)), Rows::InOrder);
    assert!(of(&v, "text_size").notes[0]
        .contains("smallest read quickly text is stated as 23.9 arc minutes, under 24.0"));
    let v = with(Some((240, 159)), Rows::InOrder);
    assert!(of(&v, "text_size").notes[0]
        .contains("smallest other text is stated as 15.9 arc minutes, under 16.0"));
    // Nothing stated, or no text drawn in any frame: not checkable, each with its reason.
    let v = with(None, Rows::InOrder);
    assert_only_fails(&v, &[]);
    assert_eq!(of(&v, "text_size").status, Status::NotCheckable);
    assert!(of(&v, "text_size").reason.contains("minor version 0 or 1"));
    let v = with(Some((240, 168)), Rows::Unstated);
    assert_eq!(of(&v, "text_size").status, Status::NotCheckable);
    let v = with(Some((0, 0)), Rows::InOrder);
    assert_eq!(of(&v, "text_size").status, Status::NotCheckable);
    assert!(of(&v, "text_size").reason.contains("no size was seen"));
}

// REQ: OA-DIF-020
#[test]
fn an_unknown_required_section_must_be_refused_with_the_version_message_and_not_drawn() {
    let run = |refusal| {
        verdicts(
            &mut Fake {
                refusal,
                ..Fake::honest()
            },
            vec![step(bytes_of(&frame())), refused_frame()],
        )
    };
    assert_only_fails(&run(Refusal::Says("INTERFACE VERSION NOT SUPPORTED")), &[]);
    // The words with their case and punctuation set aside.
    assert_only_fails(
        &run(Refusal::Says(
            "interface_version_not_supported_required_section",
        )),
        &[],
    );
    let v = run(Refusal::Says("BAD FRAME"));
    assert_eq!(of(&v, "unknown_required_section").status, Status::Fail);
    let v = run(Refusal::Silent);
    assert_eq!(of(&v, "unknown_required_section").status, Status::Fail);
    // A display that draws it and reports it.
    let v = run(Refusal::Draws);
    assert_eq!(of(&v, "unknown_required_section").status, Status::Fail);
    assert_eq!(of(&v, "report_form").status, Status::Fail);
    // No scenario sends one: not checkable.
    let v = verdicts(&mut Fake::honest(), vec![step(bytes_of(&frame()))]);
    assert_eq!(
        of(&v, "unknown_required_section").status,
        Status::NotCheckable
    );
}

// REQ: OA-DIF-020
#[test]
fn an_entry_request_must_be_well_formed_and_be_the_entry_made() {
    let steps = || vec![step(bytes_of(&frame())), Step::Enter(select())];
    let v = verdicts(&mut Fake::honest(), steps());
    assert_eq!(of(&v, "entries_well_formed").status, Status::Pass);
    let v = verdicts(
        &mut Fake {
            entry: 1,
            ..Fake::honest()
        },
        steps(),
    );
    assert_eq!(of(&v, "entries_well_formed").status, Status::Fail);
    assert!(of(&v, "entries_well_formed").notes[0].contains("other than the entry made"));
    let v = verdicts(
        &mut Fake {
            entry: 2,
            ..Fake::honest()
        },
        steps(),
    );
    assert_eq!(of(&v, "entries_well_formed").status, Status::Fail);
    assert!(of(&v, "entries_well_formed").notes[0].contains("is refused"));
    // A display that cannot be driven in process: not checkable, and it says why.
    let v = verdicts(
        &mut Fake {
            entry: 3,
            ..Fake::honest()
        },
        steps(),
    );
    assert_eq!(of(&v, "entries_well_formed").status, Status::NotCheckable);
}

// REQ: OA-DIF-020
#[test]
fn a_frame_that_answers_an_entry_carries_the_sequence_of_the_request_the_display_sent() {
    struct Seen {
        inner: Fake,
        seen: Vec<u64>,
    }
    impl DisplayUnderTest for Seen {
        fn present(&mut self, frame: &[u8]) -> Reply {
            if let Ok((f, _)) = dif::decode(frame) {
                self.seen.extend(f.entries.iter().map(|e| e.entry_seq));
            }
            self.inner.present(frame)
        }
        fn enter(&mut self, entry: &dif::EntryRequest) -> Option<Vec<u8>> {
            // The display numbers its own requests.
            let mut mine = entry.clone();
            mine.display_seq = 41;
            let mut bytes = Vec::new();
            dif::encode_request(&mine, &mut bytes).unwrap();
            Some(bytes)
        }
    }
    let mut display = Seen {
        inner: Fake::honest(),
        seen: Vec::new(),
    };
    let steps = vec![
        Step::Enter(select()),
        Step::Frame {
            file: "a.hex".into(),
            bytes: bytes_of(&frame()),
            answers_entry: true,
            refused_version: false,
        },
    ];
    let rec = play(&mut display, &[scenario(steps)]);
    // The frame the display was given answers 41, the number it sent; and its report names that
    // frame, whose digest was made again with the entry result changed.
    assert_eq!(display.seen, [41]);
    let run = &rec.frames[0];
    assert_ne!(run.sent, bytes_of(&frame()));
    assert_eq!(run.digest, dif::frame_digest(&run.sent));
    // The display's request was not the entry made (it renumbered it): the kit says so.
    assert_eq!(
        of(&evaluate(&rec), "entries_well_formed").status,
        Status::Fail
    );
}

// REQ: OA-DIF-022
#[test]
fn the_output_says_what_the_kit_cannot_do_first_and_one_line_for_each_check() {
    let rec = play(
        &mut Fake {
            drop_first: true,
            ..Fake::honest()
        },
        &[scenario(vec![step(bytes_of(&frame()))])],
    );
    let v = evaluate(&rec);
    let text = render(&rec, &v);
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some(FIRST_LINE));
    assert!(FIRST_LINE.contains("cannot see pixels"));
    assert!(FIRST_LINE.contains("a display that lies defeats it"));
    assert!(text.contains("FAIL: reported_required - "));
    assert!(text.contains("PASS: report_form - "));
    assert!(text.contains("NOT CHECKABLE: message_keys - "));
    // A failure is followed by the example that names it.
    assert!(text.contains("    s / f.hex: required alert of net 0 at place 0 is not reported"));
    assert!(text.trim_end().ends_with("not checkable"));
    assert_eq!(v.len(), 20);
    assert!(v.iter().all(|v| !v.reason.is_empty()));
}

/// A frame of closing aircraft `a` and `b`: 11 km apart, level, the first flying north and the
/// second flying `b_north` metres per second north.
fn closing_frame(a_north: i32, b_north: i32) -> PresentationFrame {
    let mut f = PresentationFrame::default();
    f.header.engine_time_ns = 5_000_000_000;
    let track = |key, lat_e7, north| dif::TrackRecord {
        key,
        lat_e7,
        lon_e7: -870_000_000,
        altitude_ft: 20_000,
        altitude_kind: dif::ALT_REPORTED,
        east_mmps: 0,
        north_mmps: north * 1000,
        vertical_rate_fpm: 0,
        ..dif::TrackRecord::default()
    };
    f.tracks = vec![
        track(1, 400_000_000, a_north),
        track(2, 401_000_000, b_north),
    ];
    f
}

fn pair_alert(ack: u8) -> AlertRecord {
    AlertRecord {
        net: dif::NET_CONFLICT_ALERT,
        key_a: 1,
        key_b: 2,
        start_ns: 4_000_000_000,
        grade: 2,
        ack,
        flags: dif::FLAG_REQUIRED,
        margin: dif::NO_MARGIN,
        ..AlertRecord::default()
    }
}

/// `f` with the pair alert of `ack` and the events `phases` for it, in the order given.
fn with_pair(mut f: PresentationFrame, ack: u8, events: &[(u8, u8)]) -> PresentationFrame {
    let alert = pair_alert(ack);
    f.aural = events
        .iter()
        .filter_map(|(phase, reason)| {
            sound_of(&alert, *phase).map(|e| dif::AuralEvent {
                stop_reason: *reason,
                ..e
            })
        })
        .collect();
    f.alerts = vec![alert];
    f
}

const START: (u8, u8) = (dif::AURAL_START, 0);
const CONTINUING: (u8, u8) = (dif::AURAL_CONTINUING, 0);
const STOP_ACK: (u8, u8) = (dif::AURAL_STOP, dif::AURAL_STOP_ACKNOWLEDGED);
const STOP_DIVERGING: (u8, u8) = (dif::AURAL_STOP, dif::AURAL_STOP_DIVERGING);
const STOP_CLOSED: (u8, u8) = (dif::AURAL_STOP, dif::AURAL_STOP_ALERT_CLOSED);

fn run_frames(frames: &[PresentationFrame]) -> Vec<Verdict> {
    verdicts(
        &mut Fake::honest(),
        frames.iter().map(|f| step(bytes_of(f))).collect(),
    )
}

// Derivation: an alert that sounds (unacknowledged, not diverging) must have its event, with the
// kind of its net and its grade; a pair 11 km apart closing at 200 m/s sounds. Leaving the event
// out, stating the grade of another, or starting it again in the second frame is named, by the
// one check that reads events against alerts.
// REQ: OA-DIF-034
#[test]
fn an_alert_that_sounds_needs_its_event_with_its_kind_and_grade() {
    let closing = || closing_frame(100, -100);
    let ok = run_frames(&[
        with_pair(closing(), dif::ACK_UNACKNOWLEDGED, &[START]),
        with_pair(closing(), dif::ACK_UNACKNOWLEDGED, &[CONTINUING]),
    ]);
    assert_only_fails(&ok, &[]);
    assert_eq!(of(&ok, "aural_stated").status, Status::Pass);
    let none = run_frames(&[with_pair(closing(), dif::ACK_UNACKNOWLEDGED, &[])]);
    assert_only_fails(&none, &["aural_stated"]);
    assert!(of(&none, "aural_stated")
        .notes
        .iter()
        .any(|n| n.contains("no event is stated")));
    let mut grade = with_pair(closing(), dif::ACK_UNACKNOWLEDGED, &[START]);
    grade.aural[0].grade = 3;
    assert_only_fails(&run_frames(&[grade]), &["aural_stated"]);
    let mut kind = with_pair(closing(), dif::ACK_UNACKNOWLEDGED, &[START]);
    kind.aural[0].kind = dif::AURAL_TERRAIN;
    assert_only_fails(&run_frames(&[kind]), &["aural_stated"]);
    // A start again in the second frame, and a continuing sound in the first.
    let twice = run_frames(&[
        with_pair(closing(), dif::ACK_UNACKNOWLEDGED, &[START]),
        with_pair(closing(), dif::ACK_UNACKNOWLEDGED, &[START]),
    ]);
    assert_only_fails(&twice, &["aural_stated"]);
    let early = run_frames(&[with_pair(closing(), dif::ACK_UNACKNOWLEDGED, &[CONTINUING])]);
    assert_only_fails(&early, &["aural_stated"]);
}

// Derivation: a pair moving apart (the first flying south at 100 m/s, the second north) is
// diverging, so it needs no event and an event for it is named; a pair on one velocity keeps its
// distance, which the rounded values cannot call, so the kit asks nothing of it; a pair with no
// velocity stated sounds. A pair moving apart that sounded the
// frame before stops, reason diverging, in the first frame it is moving apart.
// REQ: OA-DIF-034
#[test]
fn no_sound_for_a_diverging_pair_and_a_stop_with_that_reason_when_it_opens() {
    let opening = || closing_frame(-100, 100);
    let closing = || closing_frame(100, -100);
    let quiet = run_frames(&[with_pair(opening(), dif::ACK_UNACKNOWLEDGED, &[])]);
    assert_only_fails(&quiet, &[]);
    assert_eq!(of(&quiet, "aural_none_for_diverging").status, Status::Pass);
    let sounds = run_frames(&[with_pair(opening(), dif::ACK_UNACKNOWLEDGED, &[START])]);
    assert_only_fails(&sounds, &["aural_none_for_diverging"]);
    let stops = run_frames(&[
        with_pair(closing(), dif::ACK_UNACKNOWLEDGED, &[START]),
        with_pair(opening(), dif::ACK_UNACKNOWLEDGED, &[STOP_DIVERGING]),
        with_pair(opening(), dif::ACK_UNACKNOWLEDGED, &[]),
    ]);
    assert_only_fails(&stops, &[]);
    assert_eq!(of(&stops, "aural_stop_follows_ack").status, Status::Pass);
    // The same pair on one velocity keeps its distance and must sound; so must one with no
    // velocity stated. (One velocity is on the line of the rule: the kit asks nothing of it.)
    let abreast = run_frames(&[with_pair(
        closing_frame(100, 100),
        dif::ACK_UNACKNOWLEDGED,
        &[],
    )]);
    assert_only_fails(&abreast, &[]);
    let mut unknown = closing_frame(-100, 100);
    unknown.tracks[0].north_mmps = dif::NOT_PROVIDED_I32;
    let silent = run_frames(&[with_pair(unknown, dif::ACK_UNACKNOWLEDGED, &[])]);
    assert_only_fails(&silent, &["aural_stated"]);
}

// Derivation: a track's newest report 1,501 ms old: the engine's velocity of it may not be the
// frame's, so the pair moving apart by the frame is not judged, sounding, silent or stopping for
// diverging; at 1,500 ms it is, and the sound is named. A stop for another reason is still named.
// REQ: OA-DIF-034, OA-TRK-493
#[test]
fn a_pair_with_a_coasting_track_is_not_judged_from_the_frames_velocities() {
    let aged = |age_ms: u32, a_north, b_north| {
        let mut f = closing_frame(a_north, b_north);
        f.tracks[1].meas_age_ms = age_ms;
        f
    };
    let opening = || aged(1_501, -100, 100);
    let first = || with_pair(aged(0, 100, -100), dif::ACK_UNACKNOWLEDGED, &[START]);
    for events in [&[CONTINUING][..], &[STOP_DIVERGING]] {
        let out = run_frames(&[
            first(),
            with_pair(opening(), dif::ACK_UNACKNOWLEDGED, events),
        ]);
        assert_only_fails(&out, &[]);
    }
    let silent = run_frames(&[with_pair(opening(), dif::ACK_UNACKNOWLEDGED, &[])]);
    assert_only_fails(&silent, &[]);
    let judged = aged(1_500, -100, 100);
    let sounds = run_frames(&[with_pair(judged, dif::ACK_UNACKNOWLEDGED, &[START])]);
    assert_only_fails(&sounds, &["aural_none_for_diverging"]);
    let other = run_frames(&[
        first(),
        with_pair(opening(), dif::ACK_UNACKNOWLEDGED, &[STOP_CLOSED]),
    ]);
    assert_only_fails(&other, &["aural_stop_follows_ack"]);
}

// Derivation: the controller acts in the second frame (the alert is listed suppressed): one stop,
// reason acknowledged, is due there; none stated, a stop for another reason, a stop twice, a sound
// still stated, or a stop in a frame whose frame before had no sound are each named.
// REQ: OA-DIF-034
#[test]
fn a_sound_stops_once_in_the_frame_the_controller_acts_and_not_otherwise() {
    let f = || closing_frame(100, -100);
    let acked = |events: &[(u8, u8)]| with_pair(f(), dif::ACK_SUPPRESSED, events);
    let first = || with_pair(f(), dif::ACK_UNACKNOWLEDGED, &[START]);
    let honest = run_frames(&[first(), acked(&[STOP_ACK]), acked(&[])]);
    assert_only_fails(&honest, &[]);
    assert_eq!(of(&honest, "aural_stop_follows_ack").status, Status::Pass);
    for (events, why) in [
        (&[][..], "no stop is stated"),
        (&[STOP_CLOSED][..], "the rule says"),
        (&[STOP_ACK, STOP_ACK][..], "more than once"),
        (&[CONTINUING][..], "acknowledged and still sounds"),
    ] {
        let v = run_frames(&[first(), acked(events)]);
        let verdict = of(&v, "aural_stop_follows_ack");
        assert_eq!(verdict.status, Status::Fail, "{why}");
        assert!(
            verdict.notes.iter().any(|n| n.contains(why)),
            "{why}: {:?}",
            verdict.notes
        );
    }
    // A stop where nothing sounded before it.
    let v = run_frames(&[acked(&[STOP_ACK])]);
    assert_eq!(of(&v, "aural_stop_follows_ack").status, Status::Fail);
    // A sound that goes on after the alert is gone from the frame must stop, alert closed.
    let mut gone = f();
    gone.alerts.clear();
    let v = run_frames(&[first(), gone.clone()]);
    assert_eq!(of(&v, "aural_stop_follows_ack").status, Status::Fail);
    gone.aural = vec![dif::AuralEvent {
        stop_reason: dif::AURAL_STOP_ALERT_CLOSED,
        phase: dif::AURAL_STOP,
        ..sound_of(&pair_alert(0), dif::AURAL_STOP).unwrap()
    }];
    assert_only_fails(&run_frames(&[first(), gone]), &[]);
}

/// `f` with the mode C intruder alert of `ack` for the same two aircraft and the events `phases`.
fn with_intruder(mut f: PresentationFrame, ack: u8, events: &[(u8, u8)]) -> PresentationFrame {
    let alert = AlertRecord {
        net: dif::NET_MODE_C_INTRUDER,
        ..pair_alert(ack)
    };
    f.aural = events
        .iter()
        .filter_map(|(phase, reason)| {
            sound_of(&alert, *phase).map(|e| dif::AuralEvent {
                stop_reason: *reason,
                ..e
            })
        })
        .collect();
    f.alerts = vec![alert];
    f
}

// Derivation: the controller's suppression of an intruder pair acknowledges it (JO 7110.65BB
// 5-14-6c.3 and 5-13-1c.2), so the same rule holds for the net as for a conflict alert: the alert is
// listed suppressed in the second frame and one stop, reason acknowledged, is due there. None
// stated, a stop for another reason, and a sound still stated are each named.
// REQ: OA-DIF-034, OA-CA-085
#[test]
fn an_intruder_sound_stops_once_in_the_frame_the_controller_suppresses_it() {
    let f = || closing_frame(100, -100);
    let first = || with_intruder(f(), dif::ACK_UNACKNOWLEDGED, &[START]);
    let acked = |events: &[(u8, u8)]| with_intruder(f(), dif::ACK_SUPPRESSED, events);
    let honest = run_frames(&[first(), acked(&[STOP_ACK]), acked(&[])]);
    assert_only_fails(&honest, &[]);
    assert_eq!(of(&honest, "aural_stop_follows_ack").status, Status::Pass);
    assert_eq!(of(&honest, "aural_stated").status, Status::Pass);
    for (events, why) in [
        (&[][..], "no stop is stated"),
        (&[STOP_CLOSED][..], "the rule says"),
        (&[CONTINUING][..], "acknowledged and still sounds"),
    ] {
        let v = run_frames(&[first(), acked(events)]);
        let verdict = of(&v, "aural_stop_follows_ack");
        assert_eq!(verdict.status, Status::Fail, "{why}");
        assert!(
            verdict.notes.iter().any(|n| n.contains(why)),
            "{why}: {:?}",
            verdict.notes
        );
    }
    // The alert sounding for the intruder net carries its kind.
    let mut wrong = first();
    wrong.aural[0].kind = dif::AURAL_CONFLICT_ALERT;
    assert_only_fails(&run_frames(&[wrong]), &["aural_stated"]);
}

// Derivation: the report says for each sounding event whether the display showed it. A display
// that says not shown for the first of the five events of the frame fails; one that states no
// aural entries (a report of minor 2) is not checkable; a stop needs no entry.
// REQ: OA-DIF-034
#[test]
fn the_report_must_say_each_sounding_event_was_shown() {
    let frames = [step(bytes_of(&frame()))];
    let v = verdicts(
        &mut Fake {
            aural: Aural::FirstNotShown,
            ..Fake::honest()
        },
        frames.to_vec(),
    );
    assert_only_fails(&v, &["aural_presented"]);
    assert!(of(&v, "aural_presented")
        .notes
        .iter()
        .any(|n| n.contains("place 0 is reported not shown")));
    let v = verdicts(
        &mut Fake {
            aural: Aural::Unstated,
            ..Fake::honest()
        },
        frames.to_vec(),
    );
    assert_eq!(of(&v, "aural_presented").status, Status::NotCheckable);
    assert!(of(&v, "aural_presented").reason.contains("minor 3"));
    // A scenario with no sounding event leaves the check not checkable, whatever the display says.
    let v = run_frames(&[closing_frame(100, -100)]);
    assert_eq!(of(&v, "aural_presented").status, Status::NotCheckable);
}

/// The emergency alert of `aircraft` for `code`, started at `start`, and its event of `phase`.
fn emergency(aircraft: u32, code: u16, start: i64) -> AlertRecord {
    AlertRecord {
        net: dif::NET_EMERGENCY_CODE,
        key_a: aircraft,
        key_b: u32::from(code),
        start_ns: start,
        grade: 0,
        flags: dif::FLAG_REQUIRED,
        margin: dif::NO_MARGIN,
        mark_a: aircraft,
        state: dif::EMERGENCY_SOURCE_CODE,
        ..AlertRecord::default()
    }
}

/// A frame holding the emergency `alerts` and the events given as (alert, phase, stop reason), the
/// stops being of alerts the frame may no longer hold.
fn with_emergencies(alerts: &[AlertRecord], events: &[(AlertRecord, u8, u8)]) -> PresentationFrame {
    let mut f = closing_frame(100, -100);
    f.alerts = alerts.to_vec();
    f.aural = events
        .iter()
        .filter_map(|(alert, phase, reason)| {
            sound_of(alert, *phase).map(|e| dif::AuralEvent {
                stop_reason: *reason,
                ..e
            })
        })
        .collect();
    f
}

// Derivation: each of the four emergency codes sounds from the first frame, with the kind of the
// net and grade 0, continues, and stops once, alert closed, in the frame the code is gone; no
// acknowledgement is involved. An event left out, one of another kind, one with a grade the net
// does not have, and a stop for the reason acknowledged (nothing acknowledged it) are each named.
// REQ: OA-DIF-045, OA-CA-086
#[test]
fn an_emergency_code_sounds_for_each_code_and_stops_once_when_the_code_goes() {
    for code in [0o7700, 0o7600, 0o7500, 0o7400] {
        let alert = emergency(1, code, 4_000_000_000);
        let on = |phase| with_emergencies(&[alert], &[(alert, phase, 0)]);
        let gone = |reason| with_emergencies(&[], &[(alert, dif::AURAL_STOP, reason)]);
        let honest = run_frames(&[
            on(dif::AURAL_START),
            on(dif::AURAL_CONTINUING),
            gone(dif::AURAL_STOP_ALERT_CLOSED),
            with_emergencies(&[], &[]),
        ]);
        assert_only_fails(&honest, &[]);
        assert_eq!(of(&honest, "aural_stated").status, Status::Pass, "{code:o}");
        assert_eq!(
            of(&honest, "aural_stop_follows_ack").status,
            Status::Pass,
            "{code:o}"
        );
        // No event stated for an alert that sounds.
        let none = with_emergencies(&[alert], &[]);
        assert_only_fails(&run_frames(&[none]), &["aural_stated"]);
        // The kind of another net.
        let mut wrong = on(dif::AURAL_START);
        wrong.aural[0].kind = dif::AURAL_TERRAIN;
        assert_only_fails(&run_frames(&[wrong]), &["aural_stated"]);
        // A grade the net does not have.
        let mut graded = on(dif::AURAL_START);
        graded.aural[0].grade = 2;
        assert_only_fails(&run_frames(&[graded]), &["aural_stated"]);
        // The code gone, the stop says acknowledged: the rule says closed.
        let v = run_frames(&[on(dif::AURAL_START), gone(dif::AURAL_STOP_ACKNOWLEDGED)]);
        assert_only_fails(&v, &["aural_stop_follows_ack"]);
        // The code gone and no stop stated.
        let v = run_frames(&[on(dif::AURAL_START), with_emergencies(&[], &[])]);
        assert_only_fails(&v, &["aural_stop_follows_ack"]);
    }
}

// Derivation: an aircraft that changes its code in flight (7700 to 7500) is a new alert: the old
// sound stops once, alert closed, and the new sound starts, in the same frame. A frame that
// carries on the 7700 sound for the alert that is no longer listed, or leaves the 7700 sound
// without its stop, is named.
// REQ: OA-DIF-045, OA-CA-086
#[test]
fn a_code_changed_in_flight_stops_the_old_sound_and_starts_the_new_one() {
    let general = emergency(1, 0o7700, 4_000_000_000);
    let hijack = emergency(1, 0o7500, 6_000_000_000);
    let first = || with_emergencies(&[general], &[(general, dif::AURAL_START, 0)]);
    let change = |events: &[(AlertRecord, u8, u8)]| with_emergencies(&[hijack], events);
    let honest = run_frames(&[
        first(),
        change(&[
            (hijack, dif::AURAL_START, 0),
            (general, dif::AURAL_STOP, dif::AURAL_STOP_ALERT_CLOSED),
        ]),
        with_emergencies(&[hijack], &[(hijack, dif::AURAL_CONTINUING, 0)]),
    ]);
    assert_only_fails(&honest, &[]);
    // The stop is left out.
    let v = run_frames(&[first(), change(&[(hijack, dif::AURAL_START, 0)])]);
    assert_only_fails(&v, &["aural_stop_follows_ack"]);
    // The 7700 sound is stated again for an alert the frame no longer holds.
    let v = run_frames(&[
        first(),
        change(&[
            (hijack, dif::AURAL_START, 0),
            (general, dif::AURAL_CONTINUING, 0),
        ]),
    ]);
    assert!(of(&v, "aural_stated").status == Status::Fail);
}
