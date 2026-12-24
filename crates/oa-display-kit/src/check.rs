//! The checks. Each reads a [`Recording`] and says pass, fail or not checkable, with the reason.
//! A check is "not checkable" when the display's reply does not carry what the check needs; the
//! reason says what is missing, so a gap in the interface is named and not passed over.

use crate::play::{FrameRun, Recording, SilenceRun};
use oa_display_interface as dif;

/// The response limit: the frame is visible within this long of being handed over, at the 95th
/// percentile (`docs/design/DISPLAY_INTERFACE.md`, the w2-50 limit).
pub const VISIBLE_LIMIT_NS: u64 = 250_000_000;

/// How far the age a display states for the last frame may be from the age by the rule: a second,
/// since a display writes it to a tenth or to whole seconds.
pub const SILENCE_AGE_TOLERANCE_NS: u64 = 1_000_000_000;

/// Most example lines a verdict keeps, so a display that fails everywhere is still readable.
const NOTES_MAX: usize = 8;

/// The words a refusal of an unknown required section must say (compared with case and
/// punctuation set aside, so `INTERFACE VERSION NOT SUPPORTED` and `interface_version_not_supported`
/// both say it).
const VERSION_WORDS: &str = "interface version not supported";

/// The result of one check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pass,
    Fail,
    NotCheckable,
}

/// One check, its result and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// The check's name, as the output prints it.
    pub id: &'static str,
    /// What the check asks, in one line.
    pub what: &'static str,
    pub status: Status,
    pub reason: String,
    /// Example lines for a failure: which frame, which item.
    pub notes: Vec<String>,
}

struct Builder {
    id: &'static str,
    what: &'static str,
    notes: Vec<String>,
    failures: usize,
}

impl Builder {
    fn new(id: &'static str, what: &'static str) -> Self {
        Self {
            id,
            what,
            notes: Vec::new(),
            failures: 0,
        }
    }

    fn fail(&mut self, at: &FrameRun, text: String) {
        self.failures += 1;
        if self.notes.len() < NOTES_MAX {
            self.notes
                .push(format!("{} / {}: {text}", at.scenario, at.file));
        }
    }

    fn fail_plain(&mut self, text: String) {
        self.failures += 1;
        if self.notes.len() < NOTES_MAX {
            self.notes.push(text);
        }
    }

    fn verdict(self, pass: String, fail: &str) -> Verdict {
        let (status, reason) = if self.failures == 0 {
            (Status::Pass, pass)
        } else {
            (Status::Fail, format!("{} {fail}", self.failures))
        };
        Verdict {
            id: self.id,
            what: self.what,
            status,
            reason,
            notes: self.notes,
        }
    }

    fn not_checkable(self, reason: String) -> Verdict {
        Verdict {
            id: self.id,
            what: self.what,
            status: Status::NotCheckable,
            reason,
            notes: self.notes,
        }
    }
}

/// A frame the display was asked to present, with its report when it gave a good one.
struct Answered<'a> {
    run: &'a FrameRun,
    frame: &'a dif::PresentationFrame,
    /// `None` when the reply holds no report or one that does not read; the report-form check
    /// says which.
    report: Option<dif::PresentationReport>,
}

fn answered(recording: &Recording) -> Vec<Answered<'_>> {
    recording
        .frames
        .iter()
        .filter(|run| !run.refused_version)
        .filter_map(|run| {
            let frame = run.frame.as_ref()?;
            let report = run
                .reply
                .report
                .as_deref()
                .and_then(|bytes| dif::decode_report(bytes).ok());
            Some(Answered { run, frame, report })
        })
        .collect()
}

/// The required alerts and then the required statuses of `frame`, as the report names them:
/// `(section, index, class, subject, key_a, key_b)`.
fn required(frame: &dif::PresentationFrame) -> Vec<(u8, usize, u8, u8, u32, u32)> {
    let alerts = frame
        .alerts
        .iter()
        .enumerate()
        .filter(|(_, a)| a.flags & dif::FLAG_REQUIRED != 0)
        .map(|(at, a)| (dif::ITEM_ALERT, at, a.net, 0, a.key_a, a.key_b));
    let statuses = frame
        .statuses
        .iter()
        .enumerate()
        .filter(|(_, s)| s.flags & dif::FLAG_REQUIRED != 0)
        .map(|(at, s)| (dif::ITEM_STATUS, at, s.kind, s.subject, 0, 0));
    alerts.chain(statuses).collect()
}

fn report_form(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "report_form",
        "every frame drawn is answered by one report that reads, and a frame refused by none",
    );
    let mut reports = 0usize;
    for run in &recording.frames {
        let refused = run.refused_version || run.frame.is_none();
        match (&run.reply.report, refused) {
            (None, false) => b.fail(run, "no report for a frame the display could draw".into()),
            (Some(_), true) => b.fail(run, "a report for a frame the display must refuse".into()),
            (None, true) => {}
            (Some(bytes), false) => match dif::decode_report(bytes) {
                Ok(_) => reports += 1,
                Err(e) => b.fail(run, format!("the report is refused: {}", e.reason())),
            },
        }
    }
    b.verdict(
        format!("{reports} reports, each read by the interface's own reader"),
        "frames with no report, a report that does not read, or a report for a refused frame",
    )
}

fn reported_required(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "reported_required",
        "every required alert and status of each frame is in its report, once, or is counted there as left out of a full report",
    );
    let (mut frames, mut items, mut left_out) = (0usize, 0usize, 0u64);
    for a in answered(recording) {
        let Some(report) = &a.report else { continue };
        frames += 1;
        let says = report.left_out_of(dif::ITEM_ALERT) + report.left_out_of(dif::ITEM_STATUS);
        left_out += says;
        if says > 0 {
            if let Err(fault) = left_out_well(a.frame, report) {
                b.fail(a.run, fault);
            }
        }
        for (section, index, class, ..) in required(a.frame) {
            items += 1;
            let found = report
                .items
                .iter()
                .any(|i| i.section == section && usize::from(i.index) == index);
            if !found && says == 0 {
                let what = if section == dif::ITEM_ALERT {
                    "alert of net"
                } else {
                    "status of kind"
                };
                b.fail(
                    a.run,
                    format!("required {what} {class} at place {index} is not reported"),
                );
            }
        }
    }
    if frames == 0 {
        return b.not_checkable("no frame was answered by a report that reads".into());
    }
    b.verdict(
        format!(
            "{items} required items in {frames} frames, each reported but {left_out} that full reports count as left out"
        ),
        "required items missing from a report, or left out of one that is not full, not by urgency or not as counted",
    )
}

/// Whether what `report` says it left out is what the rules allow (`PRESENTATION_REPORT.md`,
/// section 2.5): the report is full, the items missing from it are as many of each net and kind as
/// it says, and none of them is more urgent than one it holds.
fn left_out_well(
    frame: &dif::PresentationFrame,
    report: &dif::PresentationReport,
) -> Result<(), String> {
    if report.items.len() < dif::REPORT_ITEMS_MAX {
        return Err(format!(
            "the report says it left items out and has room: it holds {} of {}",
            report.items.len(),
            dif::REPORT_ITEMS_MAX
        ));
    }
    let order = dif::ReportOrder::of(&frame.alerts);
    let urgency = |section: u8, index: usize| match section {
        dif::ITEM_ALERT => frame
            .alerts
            .get(index)
            .map_or(0, |a| order.urgency(index, a)),
        _ => dif::URGENCY_STATUS,
    };
    let held = |section: u8, index: usize| {
        report
            .items
            .binary_search_by_key(&(section, index), |i| (i.section, usize::from(i.index)))
            .is_ok()
    };
    let mut missing = dif::PresentationReport::default();
    let mut most_urgent = dif::URGENCIES;
    for (section, index, class, ..) in required(frame) {
        if !held(section, index) {
            missing.leave_out(section, class);
            most_urgent = most_urgent.min(urgency(section, index));
        }
    }
    let says = report
        .left_out
        .iter()
        .filter(|l| l.section != dif::LEFT_OUT_AURAL);
    if !says.eq(missing.left_out.iter()) {
        return Err("the items missing from the report are not as many of each net and kind as it says it left out".into());
    }
    let least_urgent = report
        .items
        .iter()
        .map(|i| urgency(i.section, usize::from(i.index)))
        .max();
    if least_urgent.is_some_and(|held| held > most_urgent) {
        return Err("the report left out an item more urgent than one it holds".into());
    }
    Ok(())
}

fn nothing_unsent(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "nothing_unsent",
        "no item is reported that the frame did not send as required",
    );
    let (mut frames, mut items) = (0usize, 0usize);
    for a in answered(recording) {
        let Some(report) = &a.report else { continue };
        frames += 1;
        let expected = required(a.frame);
        for item in &report.items {
            items += 1;
            let sent = expected.iter().find(|(section, index, ..)| {
                *section == item.section && *index == usize::from(item.index)
            });
            match sent {
                None => b.fail(
                    a.run,
                    format!(
                        "item (section {}, place {}) is reported {} and the frame sent no required item there",
                        item.section,
                        item.index,
                        if item.outcome == dif::OUTCOME_PRESENTED {
                            "presented"
                        } else {
                            "not presented"
                        }
                    ),
                ),
                Some((_, _, class, subject, key_a, key_b)) => {
                    if (item.class, item.subject, item.key_a, item.key_b)
                        != (*class, *subject, *key_a, *key_b)
                    {
                        b.fail(
                            a.run,
                            format!(
                                "item (section {}, place {}) names class {} keys {:#x} {:#x}, the frame sent class {class} keys {key_a:#x} {key_b:#x}",
                                item.section, item.index, item.class, item.key_a, item.key_b
                            ),
                        );
                    }
                }
            }
        }
    }
    if frames == 0 {
        return b.not_checkable("no frame was answered by a report that reads".into());
    }
    b.verdict(
        format!("{items} reported items in {frames} frames, each one the frame sent"),
        "reported items the frame did not send, or that name another record than it sent",
    )
}

/// Whether the rules allow the display to report `item` not presented for `reason`: only a
/// conflict pair below the warning grade, because the list was full (`PRESENTATION_REPORT.md`,
/// section 3). The engine allows no other hiding in this version.
fn allowed_not_presented(frame: &dif::PresentationFrame, item: &dif::ReportItem) -> bool {
    item.section == dif::ITEM_ALERT
        && item.reason == dif::REASON_LIST_FULL
        && frame
            .alerts
            .get(usize::from(item.index))
            .is_some_and(|a| a.net == dif::NET_CONFLICT_ALERT && a.grade < dif::GRADE_WARNING)
}

fn reason_name(reason: u8) -> &'static str {
    match reason {
        dif::REASON_OFF_AREA => "off the visible area",
        dif::REASON_LIST_FULL => "list full",
        dif::REASON_HIDDEN_ALLOWED => "hidden under an allowed rule",
        dif::REASON_NOT_DRAWN => "not drawn",
        _ => "no reason",
    }
}

fn presented(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "presented",
        "every required item is reported presented, or not presented for a reason the rules allow",
    );
    let (mut frames, mut items, mut allowed) = (0usize, 0usize, 0usize);
    for a in answered(recording) {
        let Some(report) = &a.report else { continue };
        frames += 1;
        for item in &report.items {
            items += 1;
            if item.outcome == dif::OUTCOME_PRESENTED {
                continue;
            }
            if allowed_not_presented(a.frame, item) {
                allowed += 1;
            } else {
                b.fail(
                    a.run,
                    format!(
                        "required item (section {}, place {}, class {}) is not presented: {}",
                        item.section,
                        item.index,
                        item.class,
                        reason_name(item.reason)
                    ),
                );
            }
        }
    }
    if frames == 0 {
        return b.not_checkable("no frame was answered by a report that reads".into());
    }
    b.verdict(
        format!(
            "{items} items in {frames} frames presented; {allowed} not presented for a reason the rules allow (list full, a conflict pair below the warning grade)"
        ),
        "required items not presented for a reason the rules do not allow",
    )
}

fn frame_digest(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "frame_digest",
        "each report names the frame the kit sent, by its digest",
    );
    let mut checked = 0usize;
    for a in answered(recording) {
        let (Some(report), Some(digest)) = (&a.report, a.run.digest) else {
            continue;
        };
        checked += 1;
        if report.frame_digest != digest {
            b.fail(a.run, "the report's frame digest is not the frame's".into());
        }
    }
    if checked == 0 {
        return b.not_checkable("no frame was answered by a report that reads".into());
    }
    b.verdict(
        format!("{checked} reports, each naming the frame it answers"),
        "reports that name another frame than the one sent",
    )
}

/// The value at the 95th percentile of `values` by the nearest rank.
fn p95(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    let rank = (values.len() * 95).div_ceil(100).max(1);
    values.get(rank - 1).copied().unwrap_or(0)
}

fn visible_time(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "visible_time",
        "the frame is visible within 250 ms of being handed over, at the 95th percentile",
    );
    let mut measured = Vec::new();
    let mut reported = Vec::new();
    for a in answered(recording) {
        let Some(report) = &a.report else { continue };
        measured.push(a.run.elapsed_ns);
        let latency = report
            .visible_ns
            .saturating_sub(a.frame.header.engine_time_ns);
        match u64::try_from(latency) {
            Ok(ns) => reported.push(ns),
            Err(_) => b.fail(
                a.run,
                "the report says the frame was visible before its own time".into(),
            ),
        }
    }
    if measured.is_empty() {
        return b.not_checkable("no frame was answered by a report that reads".into());
    }
    let (own, said) = (p95(&mut measured), p95(&mut reported));
    if own > VISIBLE_LIMIT_NS {
        b.fail_plain(format!(
            "the kit's own clock: p95 {} ms is over the 250 ms limit",
            own / 1_000_000
        ));
    }
    if said > VISIBLE_LIMIT_NS {
        b.fail_plain(format!(
            "the display's reported time: p95 {} ms is over the 250 ms limit",
            said / 1_000_000
        ));
    }
    let n = measured.len();
    b.verdict(
        format!(
            "{n} frames: p95 {} ms by the kit's own clock, p95 {} ms as the reports state, both within 250 ms",
            own / 1_000_000,
            said / 1_000_000
        ),
        "of the time limit or the reported times",
    )
}

/// Whether the alerts `lo` (earlier) and `hi` are one run of ties in the engine's order, so a
/// display may have put either first (`PRESENTATION_FRAME.md`, section 3.9).
fn tied(frame: &dif::PresentationFrame, lo: usize, hi: usize) -> bool {
    let Some(first) = frame.alerts.get(lo) else {
        return false;
    };
    (lo + 1..=hi).all(|k| {
        frame
            .alerts
            .get(k)
            .is_some_and(|a| a.tie == 1 && a.net == first.net)
    })
}

fn list_order(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "list_order",
        "the rows of each list keep the published order (ties may swap)",
    );
    let (mut frames, mut rows_seen, mut unstated) = (0usize, 0usize, 0usize);
    for a in answered(recording) {
        let Some(report) = &a.report else { continue };
        if !report.rows_stated {
            unstated += 1;
            continue;
        }
        frames += 1;
        for list in [dif::ROW_LIST_CONFLICT, dif::ROW_LIST_TERRAIN] {
            let rows: Vec<usize> = report
                .rows
                .iter()
                .filter(|r| r.list == list)
                .map(|r| usize::from(r.index))
                .collect();
            rows_seen += rows.len();
            for (at, &x) in rows.iter().enumerate() {
                let net = a.frame.alerts.get(x).map(|alert| alert.net);
                let in_list = match list {
                    dif::ROW_LIST_CONFLICT => {
                        matches!(
                            net,
                            Some(dif::NET_CONFLICT_ALERT | dif::NET_MODE_C_INTRUDER)
                        )
                    }
                    _ => net == Some(dif::NET_TERRAIN),
                };
                if !in_list {
                    b.fail(
                        a.run,
                        format!("list {list} has a row for place {x}, which is not an alert of that list"),
                    );
                    continue;
                }
                if rows.get(..at).is_some_and(|before| before.contains(&x)) {
                    b.fail(
                        a.run,
                        format!("list {list} shows the alert at place {x} twice"),
                    );
                }
                let reported_full = report.items.iter().any(|i| {
                    i.section == dif::ITEM_ALERT
                        && usize::from(i.index) == x
                        && i.outcome == dif::OUTCOME_NOT_PRESENTED
                        && i.reason == dif::REASON_LIST_FULL
                });
                if reported_full {
                    b.fail(
                        a.run,
                        format!("the alert at place {x} has a row and is reported list full"),
                    );
                }
                for &y in rows.iter().skip(at + 1) {
                    if y < x && !tied(a.frame, y, x) {
                        b.fail(
                            a.run,
                            format!("list {list} shows place {x} above place {y}, against the published order"),
                        );
                    }
                }
            }
        }
    }
    if frames == 0 {
        let why = if unstated > 0 {
            "the reports are of minor version 0 and state no list rows"
        } else {
            "no frame was answered by a report that reads"
        };
        return b.not_checkable(why.into());
    }
    if b.failures == 0 && rows_seen == 0 {
        return b.not_checkable(format!(
            "the display showed no list row in {frames} frames, so no order was seen"
        ));
    }
    b.verdict(
        format!("{rows_seen} list rows in {frames} frames, each list in the published order"),
        "list rows out of the published order, in a list they do not belong to, or shown twice",
    )
}

fn text_size(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "text_size",
        "the smallest text drawn subtends at least 24 arc minutes (read quickly) and 16 (other)",
    );
    let (mut frames, mut unstated, mut classes) = (0usize, 0usize, 0usize);
    for a in answered(recording) {
        let Some(report) = &a.report else { continue };
        let Some(text) = report.text else {
            unstated += 1;
            continue;
        };
        frames += 1;
        for (name, tenths, floor) in [
            (
                "read quickly",
                text.quick_tenths,
                dif::TEXT_FLOOR_QUICK_TENTHS,
            ),
            ("other", text.other_tenths, dif::TEXT_FLOOR_OTHER_TENTHS),
        ] {
            // A class the display drew no text of is stated as 0.
            if tenths == 0 {
                continue;
            }
            classes += 1;
            if tenths < floor {
                b.fail(
                    a.run,
                    format!(
                        "the smallest {name} text is stated as {}.{} arc minutes, under {}.{}",
                        tenths / 10,
                        tenths % 10,
                        floor / 10,
                        floor % 10
                    ),
                );
            }
        }
    }
    if frames == 0 {
        let why = if unstated > 0 {
            "the reports are of minor version 0 or 1 and state no text size"
        } else {
            "no frame was answered by a report that reads"
        };
        return b.not_checkable(why.into());
    }
    if b.failures == 0 && classes == 0 {
        return b.not_checkable(format!(
            "the display stated no text drawn in {frames} frames, so no size was seen"
        ));
    }
    b.verdict(
        format!("the smallest text of {classes} classes in {frames} frames is at or over its minimum angle"),
        "frames drawn with text under the minimum angle the display itself states",
    )
}

fn message_keys(recording: &Recording) -> Verdict {
    let b = Builder::new(
        "message_keys",
        "every text the display shows is keyed by its message number",
    );
    // What the kit can say of its own frames: how many of their texts carry a number.
    let (mut texts, mut keyed) = (0usize, 0usize);
    for run in &recording.frames {
        let Some(frame) = &run.frame else { continue };
        let statuses = frame
            .statuses
            .iter()
            .map(|s| (s.text.as_str().is_empty(), s.msg));
        let entries = frame
            .entries
            .iter()
            .map(|e| (e.text.as_str().is_empty(), e.msg));
        for (empty, msg) in statuses.chain(entries) {
            if !empty {
                texts += 1;
                keyed += usize::from(msg != 0);
            }
        }
    }
    b.not_checkable(format!(
        "the report names no text, so the kit cannot see which message a display showed; it can only say that {keyed} of the {texts} status and entry texts of its own frames carry a message number"
    ))
}

fn entries_well_formed(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "entries_well_formed",
        "every entry request the display sends is well formed and is the entry made",
    );
    let (mut seen, mut driven) = (0usize, 0usize);
    for entry in &recording.entries {
        let Some(bytes) = &entry.sent else { continue };
        seen += 1;
        driven += 1;
        match dif::decode_request(bytes) {
            Err(e) => b.fail_plain(format!(
                "{}: the request for kind {} is refused: {}",
                entry.scenario,
                entry.entered.kind,
                e.reason()
            )),
            Ok(request) => {
                if request != entry.entered {
                    b.fail_plain(format!(
                        "{}: the display sent a request other than the entry made (kind {} sequence {})",
                        entry.scenario, entry.entered.kind, entry.entered.display_seq
                    ));
                }
            }
        }
    }
    for run in &recording.frames {
        for bytes in &run.reply.entries {
            seen += 1;
            if let Err(e) = dif::decode_request(bytes) {
                b.fail(
                    run,
                    format!(
                        "an entry request sent with the reply is refused: {}",
                        e.reason()
                    ),
                );
            }
        }
    }
    if seen == 0 {
        return b.not_checkable(
            "the display cannot be driven in process and sent no entry request in any reply".into(),
        );
    }
    b.verdict(
        format!("{seen} requests ({driven} made by the kit's entries), each well formed"),
        "entry requests refused by the reader or not the entry made",
    )
}

fn entry_states_shown(recording: &Recording) -> Verdict {
    let b = Builder::new(
        "entry_states_shown",
        "the display shows the state of each entry (recording, recording late, accepted, refused)",
    );
    let mut states: Vec<u8> = Vec::new();
    let mut answers = 0usize;
    for run in recording.frames.iter().filter(|r| r.answers_entry) {
        answers += 1;
        if let Some(frame) = &run.frame {
            for entry in &frame.entries {
                if !states.contains(&entry.state) {
                    states.push(entry.state);
                }
            }
        }
    }
    states.sort_unstable();
    b.not_checkable(format!(
        "the report carries no entry results, so the kit cannot see which state a display showed; the kit sent {answers} frames answering a request, with states {states:?} (0 recording, 1 accepted, 2 refused, 3 expired, 4 undone, 5 recording late, 6 not recorded), and read their reports"
    ))
}

/// `text` with case and punctuation set aside: letters and digits, single spaces.
fn words_of(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn unknown_required_section(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "unknown_required_section",
        "a frame with an unknown required section is refused with the version message, and the display says so",
    );
    let runs: Vec<&FrameRun> = recording
        .frames
        .iter()
        .filter(|r| r.refused_version)
        .collect();
    for run in &runs {
        match (&run.reply.refused, &run.reply.report) {
            (_, Some(_)) => b.fail(run, "the display answered the frame with a report".into()),
            (None, None) => b.fail(run, "the display did not say it refused the frame".into()),
            (Some(words), None) => {
                if !words_of(words).contains(VERSION_WORDS) {
                    b.fail(
                        run,
                        format!("the display refused with {words:?}, not the version message"),
                    );
                }
            }
        }
    }
    if runs.is_empty() {
        return b.not_checkable("no scenario sends an unknown required section".into());
    }
    b.verdict(
        format!(
            "{} frames refused with the version message and no report",
            runs.len()
        ),
        "frames not refused with the version message",
    )
}

/// The frames of each scenario, in the order they were sent, for the checks that read a sound
/// across frames. A frame the display must refuse, or that does not read, is left out.
fn by_scenario(recording: &Recording) -> Vec<(&str, Vec<(&FrameRun, &dif::PresentationFrame)>)> {
    let mut out: Vec<(&str, Vec<(&FrameRun, &dif::PresentationFrame)>)> = Vec::new();
    for run in recording.frames.iter().filter(|r| !r.refused_version) {
        let Some(frame) = run.frame.as_ref() else {
            continue;
        };
        match out.last_mut() {
            Some((name, frames)) if *name == run.scenario => frames.push((run, frame)),
            _ => out.push((run.scenario.as_str(), vec![(run, frame)])),
        }
    }
    out
}

/// Runs one of the frame rules of [`crate::aural`] over each scenario and makes its verdict.
/// `needs` says whether a scenario has what the check is about; with none that does, the check is
/// not checkable and the reason says so.
fn aural_rule(
    recording: &Recording,
    mut b: Builder,
    rule: fn(&[&dif::PresentationFrame]) -> Vec<crate::aural::Finding>,
    needs: fn(&[&dif::PresentationFrame]) -> bool,
    missing: &str,
    pass: &str,
    fail: &str,
) -> Verdict {
    let (mut scenarios, mut frames_read) = (0usize, 0usize);
    for (_, frames) in by_scenario(recording) {
        let only: Vec<&dif::PresentationFrame> = frames.iter().map(|(_, f)| *f).collect();
        if !needs(&only) {
            continue;
        }
        scenarios += 1;
        frames_read += only.len();
        for (at, text) in rule(&only) {
            if let Some((run, _)) = frames.get(at) {
                b.fail(run, text);
            }
        }
    }
    if scenarios == 0 {
        return b.not_checkable(missing.into());
    }
    b.verdict(
        format!("{pass} ({frames_read} frames in {scenarios} scenarios)"),
        fail,
    )
}

fn has_sound_alert(frames: &[&dif::PresentationFrame]) -> bool {
    frames
        .iter()
        .any(|f| f.alerts.iter().any(|a| crate::aural::sounds(a.net)))
}

fn has_event(frames: &[&dif::PresentationFrame]) -> bool {
    frames.iter().any(|f| !f.aural.is_empty())
}

fn aural_stated(recording: &Recording) -> Verdict {
    aural_rule(
        recording,
        Builder::new(
            "aural_stated",
            "an aural event is stated for every conflict, terrain and Mode C intruder alert that sounds",
        ),
        crate::aural::stated,
        has_sound_alert,
        "no scenario carries a conflict, terrain or Mode C intruder alert",
        "every alert that sounds has its event, with its kind, grade and start",
        "alerts that sound with no event, or events that do not match their alert",
    )
}

fn aural_stop_follows_acknowledgement(recording: &Recording) -> Verdict {
    aural_rule(
        recording,
        Builder::new(
            "aural_stop_follows_ack",
            "a sound stops once, with its reason, in the first frame the controller has acted or the alert has closed",
        ),
        crate::aural::stop_follows_acknowledgement,
        has_event,
        "no scenario states an aural event",
        "every sound that stops does so once, in the frame it is due, and none sounds after acknowledgement",
        "sounds that do not stop when due, stop without cause, or sound after acknowledgement",
    )
}

fn aural_none_for_diverging(recording: &Recording) -> Verdict {
    aural_rule(
        recording,
        Builder::new(
            "aural_none_for_diverging",
            "no sound is stated for a pair that is diverging",
        ),
        crate::aural::none_for_diverging,
        has_sound_alert,
        "no scenario carries a conflict, terrain or Mode C intruder alert",
        "no event sounds for a diverging pair",
        "events that sound for a pair that is diverging",
    )
}

/// The display's report says what it showed of each sounding event of the frame.
fn aural_presented(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "aural_presented",
        "the report states, for each sounding event of the frame, that the display showed its marker",
    );
    let (mut frames, mut events) = (0usize, 0usize);
    let mut says = false;
    for a in answered(recording) {
        let Some(report) = &a.report else { continue };
        let sounding: Vec<usize> = a
            .frame
            .aural
            .iter()
            .enumerate()
            .filter(|(_, e)| e.phase != dif::AURAL_STOP)
            .map(|(at, _)| at)
            .collect();
        let Some(entries) = &report.aural else {
            if !sounding.is_empty() {
                frames += 1;
            }
            continue;
        };
        says = true;
        frames += 1;
        events += sounding.len();
        // Entries are the first in the frame's order; a full report counts the rest.
        let sounding = match report.left_out_of(dif::LEFT_OUT_AURAL) {
            0 => sounding,
            n if entries.len() == dif::REPORT_AURAL_MAX
                && n == sounding.len().saturating_sub(entries.len()) as u64 =>
            {
                sounding.into_iter().take(entries.len()).collect()
            }
            n => {
                b.fail(
                    a.run,
                    format!(
                        "the report says it left out {n} of {} sounding events and holds {}",
                        sounding.len(),
                        entries.len()
                    ),
                );
                continue;
            }
        };
        for at in &sounding {
            match entries.iter().find(|e| usize::from(e.index) == *at) {
                None => b.fail(
                    a.run,
                    format!("sounding event at place {at} is not in the report"),
                ),
                Some(e) if e.outcome != dif::AURAL_SHOWN => b.fail(
                    a.run,
                    format!("sounding event at place {at} is reported not shown"),
                ),
                Some(_) => {}
            }
        }
        for e in entries {
            if !sounding.contains(&usize::from(e.index)) {
                b.fail(
                    a.run,
                    format!(
                        "the report names place {} and the frame has no sounding event there",
                        e.index
                    ),
                );
            }
        }
    }
    if events == 0 && says {
        return b.not_checkable("no scenario carries a sounding event".into());
    }
    if frames == 0 {
        return b.not_checkable("no scenario carries a sounding event".into());
    }
    if !says {
        return b.not_checkable(
            "the display's report does not state its aural events (report minor 3); a display that shows none says so by stating an empty list".into(),
        );
    }
    b.verdict(
        format!("{events} sounding events in {frames} frames, each reported shown"),
        "sounding events not reported shown, or reported where there is none",
    )
}

/// The questions of the silence the rule answers for certain: not within the screen's catching-up
/// time of a change of state, and not before any frame.
fn certain(recording: &Recording) -> impl Iterator<Item = &SilenceRun> {
    recording.silence.iter().filter(|q| !q.settling)
}

fn silence_note(q: &SilenceRun, text: &str) -> String {
    format!("{} at {} ms: {text}", q.scenario, q.at_ns / 1_000_000)
}

fn silence_stated(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "silence_stated",
        "once no new frame has come for the limit, the display states that the picture is not updating, with the age of the last frame, and keeps the picture",
    );
    let mut asked = 0usize;
    for q in certain(recording) {
        let dif::Silence::Silent { age_ns } = q.expected else {
            continue;
        };
        asked += 1;
        match q.shown {
            None => b.fail_plain(silence_note(
                q,
                "the display states nothing about the silence",
            )),
            Some(s) if !s.shown => b.fail_plain(silence_note(
                q,
                &format!("no frame for {age_ns} ns and the display does not say so"),
            )),
            Some(s) if s.age_ns.abs_diff(age_ns) > SILENCE_AGE_TOLERANCE_NS => {
                b.fail_plain(silence_note(
                    q,
                    &format!(
                        "the display states an age of {} ns, the rule gives {age_ns} ns",
                        s.age_ns
                    ),
                ));
            }
            Some(s) if !s.picture_kept => {
                b.fail_plain(silence_note(q, "the display blanked the last picture"));
            }
            Some(_) => {}
        }
    }
    if asked == 0 {
        return b.not_checkable("no scenario stops the frames for longer than the limit".into());
    }
    b.verdict(
        format!("{asked} questions during silence, each answered with the notice, an age within a second and the picture kept"),
        "questions during silence the display did not answer with the notice, the age and the picture kept",
    )
}

fn silence_quiet(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "silence_quiet",
        "while frames arrive within the limit, and once a new frame has come, the display states no silence",
    );
    let mut asked = 0usize;
    for q in certain(recording) {
        if q.expected != dif::Silence::Live {
            continue;
        }
        asked += 1;
        match q.shown {
            None => b.fail_plain(silence_note(
                q,
                "the display states nothing about the silence",
            )),
            Some(s) if s.shown => {
                b.fail_plain(silence_note(
                    q,
                    "the display states a silence the rule does not give",
                ));
            }
            Some(_) => {}
        }
    }
    if asked == 0 {
        return b.not_checkable(
            "no scenario asks the display while its frames are within the limit".into(),
        );
    }
    b.verdict(
        format!("{asked} questions while the picture was live, none answered with a notice"),
        "questions while the picture was live that the display answered with a notice or not at all",
    )
}

fn silence_entries(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "silence_entries",
        "an entry made during silence is shown as not confirmed, never as recording or accepted, and the notice for it ends with the silence",
    );
    let mut made = 0usize;
    for q in certain(recording) {
        let Some(s) = q.shown else { continue };
        let silent = matches!(q.expected, dif::Silence::Silent { .. });
        let expected = if silent { q.entries_made } else { 0 };
        made = made.max(usize::try_from(expected).unwrap_or(0));
        if s.entries_unanswered != expected {
            b.fail_plain(silence_note(
                q,
                &format!(
                    "the display shows {} entries as not confirmed, the kit made {expected}",
                    s.entries_unanswered
                ),
            ));
        }
    }
    if made == 0 {
        return b.not_checkable(
            "no scenario makes an entry during silence at a display that can be driven".into(),
        );
    }
    b.verdict(
        format!("up to {made} entries made during one silence, each shown as not confirmed, none left after it"),
        "questions where the display's count of entries not confirmed is not the entries made",
    )
}

fn switch_entries(recording: &Recording) -> Verdict {
    let mut b = Builder::new(
        "switch_entries",
        "an entry an engine that went on for another did not answer for within 10 s is shown as not made, and no other",
    );
    let most = recording.silence.iter().map(|q| q.not_made).max();
    let Some(most) = most.filter(|&most| most > 0) else {
        return b.not_checkable(
            "no question came after an engine went on without an answer for an entry the kit made"
                .into(),
        );
    };
    for q in &recording.silence {
        let shown = q.shown.and_then(|s| s.entries_not_made);
        if shown != Some(q.not_made) && (q.not_made > 0 || shown.is_some()) {
            let shown = shown.map_or_else(|| "no count of".to_owned(), |n| n.to_string());
            let text = format!(
                "the display shows {shown} entries as not made, the rule gives {}",
                q.not_made
            );
            b.fail_plain(silence_note(q, &text));
        }
    }
    b.verdict(
        format!(
            "up to {most} entries no engine took, each shown as not made and none before its time"
        ),
        "questions where the display's count of entries not made is not the rule's",
    )
}

/// Every check, in the order the output prints them.
pub fn evaluate(recording: &Recording) -> Vec<Verdict> {
    vec![
        report_form(recording),
        reported_required(recording),
        nothing_unsent(recording),
        presented(recording),
        frame_digest(recording),
        visible_time(recording),
        list_order(recording),
        text_size(recording),
        message_keys(recording),
        entries_well_formed(recording),
        entry_states_shown(recording),
        unknown_required_section(recording),
        aural_stated(recording),
        aural_stop_follows_acknowledgement(recording),
        aural_none_for_diverging(recording),
        aural_presented(recording),
        silence_stated(recording),
        silence_quiet(recording),
        silence_entries(recording),
        switch_entries(recording),
    ]
}
