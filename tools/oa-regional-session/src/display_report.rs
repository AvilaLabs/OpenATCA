//! The engine's side of the presentation report (row w2-73, step 4, OA-DIF-013 to OA-DIF-018,
//! `docs/interface/PRESENTATION_REPORT.md`): which frames it sent, which reports came back, and
//! what that means. A display reports each frame it draws; the engine keeps the digests of its
//! last frames, refuses a report for a frame it did not send, counts the required items a display
//! did not present under their reasons, and raises the standing status DISPLAY NOT PRESENTING when
//! a display that was reporting stops.
//!
//! Class: shell. Nothing here reads a clock: the time of a report is in the report, and the
//! decision is made on the counts of frames and the times the frames and the report carry. Every
//! table is a fixed array, so taking a report allocates nothing.

use oa_display_interface as dif;
use oa_field_codec::{CodecError, Dec, Enc};

/// The text of the standing status DISPLAY NOT PRESENTING (message row `MSG-564`).
pub(crate) const DISPLAY_NOT_PRESENTING: &str = "DISPLAY NOT PRESENTING - REPORT TO TECHNICIAN";

/// The words after the counts of the status REQUIRED NOT PRESENTED (message row `MSG-565`, whose
/// template is `REQUIRED NOT PRESENTED {counts} - REPORT TO TECHNICIAN`).
pub(crate) const REQUIRED_NOT_PRESENTED_END: &str = " - REPORT TO TECHNICIAN";

/// What the status REQUIRED NOT PRESENTED counts under: the reasons, then the items the report had
/// no room for.
pub(crate) const CAUSES: usize = dif::REASONS + 1;

/// The words of each of [`CAUSES`], in their order.
const CAUSE_WORDS: [&str; CAUSES] = [
    "OFF AREA",
    "LIST FULL",
    "HIDDEN",
    "NOT DRAWN",
    "NOT REPORTED",
];

/// The text of the status REQUIRED NOT PRESENTED: the total, and each cause that has a count.
pub(crate) fn required_not_presented_text(counts: [u32; CAUSES]) -> String {
    let total: u64 = counts.iter().map(|n| u64::from(*n)).sum();
    let parts: Vec<String> = counts
        .iter()
        .zip(CAUSE_WORDS)
        .filter(|(n, _)| **n > 0)
        .map(|(n, word)| format!("{word} {n}"))
        .collect();
    format!(
        "REQUIRED NOT PRESENTED {total} ({}){REQUIRED_NOT_PRESENTED_END}",
        parts.join(", ")
    )
}

/// Frames without a good report after which DISPLAY NOT PRESENTING stands.
///
/// The engine updates once a second and a display answers within 250 ms at the 95th percentile, so
/// one report in twenty may be late with nothing wrong. A fault of the display and not of the
/// chance of the tail needs more than one: with the 1 in 20 of the limit a run of 4 late or missing
/// reports in a row comes by chance once in 160,000 frames, about once in 44 hours of running, and
/// 3 would come once in 2 hours. The status then stands in the frame five seconds after the last
/// good report, the same five seconds as the engine's own picture-frozen limit, so a display that
/// has stopped is named no later than an engine that has.
pub const MISSED_REPORTS_LIMIT: u64 = 4;

/// The response limit (the w2-50 limit of OA-REG-088): a frame is visible no later than this after
/// the engine's time of the frame.
pub const RESPONSE_LIMIT_NS: i64 = 250_000_000;

/// Frames whose digests the engine keeps to match a report to a frame. A display reports each
/// frame within a second; sixteen are far more than can be in flight.
const RING: usize = 16;

/// What the engine remembers of a frame it sent.
#[derive(Clone, Copy, Default)]
struct Sent {
    used: bool,
    answered: bool,
    digest: [u8; 32],
    sequence: u64,
    /// The count of frames sent when this one went: the frame's own number.
    frame_no: u64,
    time_ns: i64,
    alerts: u64,
    statuses: u64,
}

/// Why the engine refused a report, as a counter and a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The bytes are not a well formed report.
    NotWellFormed(dif::ReportError),
    /// The report names a frame the engine did not send, or sent too long ago to remember.
    FrameUnknown,
    /// The frame was already answered.
    Repeated,
    /// The report does not list the frame's required alerts and statuses, each once, or is not full
    /// and says it left some out.
    ItemsMismatch,
}

impl Refusal {
    /// The reason as a name, for a log or a count.
    pub const fn reason(self) -> &'static str {
        match self {
            Refusal::NotWellFormed(e) => e.reason(),
            Refusal::FrameUnknown => "report_frame_unknown",
            Refusal::Repeated => "report_repeated",
            Refusal::ItemsMismatch => "report_items_mismatch",
        }
    }

    const fn slot(self) -> usize {
        match self {
            Refusal::NotWellFormed(_) => 0,
            Refusal::FrameUnknown => 1,
            Refusal::Repeated => 2,
            Refusal::ItemsMismatch => 3,
        }
    }
}

/// Whether an item is one of the two statuses this monitor raises.
const fn own_status(section: u8, class: u8) -> bool {
    section == dif::ITEM_STATUS
        && matches!(
            class,
            dif::STATUS_DISPLAY_NOT_PRESENTING | dif::STATUS_REQUIRED_NOT_PRESENTED
        )
}

/// What the engine made of a report it took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taken {
    /// On time: within the response limit of the frame's time.
    pub on_time: bool,
    /// The required items of the report not presented, by reason (index 0 is reason 1).
    pub not_presented: [u32; dif::REASONS],
}

/// Items of the longest report an engine that had made none was sure to take under the session rules
/// before 4 (OA-REG-136).
const ITEMS_BEFORE: usize = 672;

/// What the engine counts of the reports, over the run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportCounts {
    /// Reports taken, and of those on time and late.
    pub taken: u64,
    pub on_time: u64,
    pub late: u64,
    /// Reports refused: not well formed, for an unknown frame, repeated, and not listing the
    /// required items.
    pub refused: [u64; 4],
    /// Required items not presented, by reason, over every report taken.
    pub not_presented: [u64; dif::REASONS],
    /// Required items the reports taken had no room for and counted as left out.
    pub left_out: u64,
    /// Alerts presented by a line of the strip alone, not at their aircraft, over every report taken.
    pub strip_only: u64,
    /// Reports taken of more items than [`ITEMS_BEFORE`].
    pub long: u64,
    /// The same alerts by their net, and the statuses by their kind, so a display that cannot show one thing is told apart
    /// from one that cannot show another.
    pub alerts_by_net: [u64; 16],
    /// Conflict alerts not presented, by their grade (0 ungraded, 1 advisory, 2 caution, 3 warning).
    pub conflict_by_grade: [u64; 4],
    pub statuses_by_kind: [u64; 32],
    /// Reports taken that state the smallest text drawn (minor 2), and of those the frames drawn
    /// with text under a floor, one count per report (OA-DIF-030).
    pub text_stated: u64,
    pub text_below_floor_frames: u64,
    /// Reports that state a sounding event not shown, and reports that state one shown whose alert
    /// they state not presented, one count per report each (OA-DIF-067).
    pub aural_not_shown_frames: u64,
    pub aural_without_alert_frames: u64,
}

impl ReportCounts {
    /// The counts field monitoring names, as one row of the journal; none before a report was
    /// taken or refused.
    pub(crate) fn row(&self) -> Option<String> {
        (self.taken > 0 || self.refused != [0; 4]).then(|| {
            format!(
                "DISPLAY_COUNTS\ttaken={}\tlate={}\trefused={:?}\tnot_presented={:?}\ttext_stated={}\t\
                 text_below_floor_frames={}\taural_not_shown_frames={}\taural_without_alert_frames={}",
                self.taken,
                self.late,
                self.refused,
                self.not_presented,
                self.text_stated,
                self.text_below_floor_frames,
                self.aural_not_shown_frames,
                self.aural_without_alert_frames,
            )
        })
    }
}

/// The engine's account of the reports of one display.
// A7.2: cold, one per runtime.
pub struct ReportMonitor {
    ring: [Sent; RING],
    next: usize,
    /// Frames sent, new sequences only: a frame sent again (its overlays refreshed) is not a new one.
    frames_sent: u64,
    /// The frame number of the newest frame a good report answered.
    good_at: u64,
    /// A display has reported once; before that nothing is expected.
    armed: bool,
    /// The counts of the newest report on time, until a report on time holds none.
    latest: [u32; CAUSES],
    /// Of the items in `latest`, those that are conflict alerts and those that are not.
    latest_causes: (u32, u32),
    /// A frame sent held a special use airspace alert.
    sua_alert: bool,
    /// A frame sent held an alert marked as the position's.
    position_alert: bool,
    counts: ReportCounts,
}

impl Default for ReportMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl ReportMonitor {
    pub const fn new() -> Self {
        Self {
            ring: [Sent {
                used: false,
                answered: false,
                digest: [0; 32],
                sequence: 0,
                frame_no: 0,
                time_ns: 0,
                alerts: 0,
                statuses: 0,
            }; RING],
            next: 0,
            frames_sent: 0,
            good_at: 0,
            armed: false,
            latest: [0; CAUSES],
            latest_causes: (0, 0),
            sua_alert: false,
            position_alert: false,
            counts: ReportCounts {
                taken: 0,
                on_time: 0,
                late: 0,
                refused: [0; 4],
                not_presented: [0; dif::REASONS],
                left_out: 0,
                strip_only: 0,
                long: 0,
                alerts_by_net: [0; 16],
                conflict_by_grade: [0; 4],
                statuses_by_kind: [0; 32],
                text_stated: 0,
                text_below_floor_frames: 0,
                aural_not_shown_frames: 0,
                aural_without_alert_frames: 0,
            },
        }
    }

    /// Frames sent since the newest frame a good report answered, not counting the one just sent:
    /// the frames whose reports are missed or late. Nothing is missed before a display reports.
    pub fn missed(&self) -> u64 {
        if self.armed {
            self.frames_sent.saturating_sub(self.good_at)
        } else {
            0
        }
    }

    /// True while DISPLAY NOT PRESENTING stands: a display that reported has gone
    /// [`MISSED_REPORTS_LIMIT`] frames without a good report.
    pub fn not_presenting(&self) -> bool {
        self.missed() >= MISSED_REPORTS_LIMIT
    }

    /// The required items the newest report on time did not present, by cause, while it held any.
    pub fn required_not_presented(&self) -> Option<[u32; CAUSES]> {
        self.latest.iter().any(|n| *n > 0).then_some(self.latest)
    }

    /// What the engine counts of the reports, over the run.
    /// What stands now: the conflict alerts and the other items the newest report on time did not
    /// present that raise REQUIRED NOT PRESENTED.
    pub const fn latest_causes(&self) -> (u32, u32) {
        self.latest_causes
    }

    /// Whether a frame sent held a special use airspace alert, and one marked as the position's.
    pub(crate) const fn alerts_sent(&self) -> (bool, bool) {
        (self.sua_alert, self.position_alert)
    }

    pub const fn counts(&self) -> &ReportCounts {
        &self.counts
    }

    /// Notes a frame the engine has just encoded and its digest. A frame of a sequence already noted
    /// (its overlays were published again) is the same frame under a new digest and does not count
    /// as a new one.
    pub fn frame_sent(&mut self, digest: [u8; 32], frame: &dif::PresentationFrame) {
        let sequence = frame.header.sequence;
        let required = |flags: &mut dyn Iterator<Item = u8>| {
            flags.filter(|f| f & dif::FLAG_REQUIRED != 0).count() as u64
        };
        for alert in &frame.alerts {
            self.sua_alert |= alert.net == dif::NET_SPECIAL_USE_AIRSPACE;
            self.position_alert |= alert.flags & dif::FLAG_POSITION != 0;
        }
        let same = self
            .ring
            .iter()
            .find(|s| s.used && s.sequence == sequence)
            .map(|s| (s.frame_no, s.answered));
        let (frame_no, answered) = same.unwrap_or_else(|| {
            self.frames_sent = self.frames_sent.saturating_add(1);
            (self.frames_sent, false)
        });
        if let Some(slot) = self.ring.get_mut(self.next) {
            *slot = Sent {
                used: true,
                answered,
                digest,
                sequence,
                frame_no,
                time_ns: frame.header.engine_time_ns,
                alerts: required(&mut frame.alerts.iter().map(|a| a.flags)),
                statuses: required(&mut frame.statuses.iter().map(|s| s.flags)),
            };
        }
        self.next = (self.next + 1) % RING;
    }

    /// The number of the frame a digest names (0 when the engine sent none of the last frames
    /// with it). Every digest a frame has had names it.
    pub fn answers(&self, digest: &[u8; 32]) -> u64 {
        self.ring
            .iter()
            .find(|s| s.used && s.digest == *digest)
            .map_or(0, |s| s.frame_no)
    }

    /// The number of the newest frame sent.
    pub fn newest(&self) -> u64 {
        self.frames_sent
    }

    /// Takes one decoded report that answers frame number `answers`: refuses it, or counts it.
    /// `exact` is the engine's own check that the report's items are those of the frame it
    /// answers, made by the caller when the frame is the one it holds (`None` for an older frame,
    /// of which only the counts of the items are checked). `held` is that frame when it is held.
    pub fn take(
        &mut self,
        report: &dif::PresentationReport,
        answers: u64,
        exact: Option<bool>,
        held: Option<&dif::PresentationFrame>,
        grade_of: impl Fn(&dif::ReportItem) -> Option<u8>,
    ) -> Result<Taken, Refusal> {
        let found = self
            .ring
            .iter()
            .position(|s| s.used && s.frame_no == answers && answers != 0);
        let Some(at) = found else {
            return Err(self.refuse(Refusal::FrameUnknown));
        };
        let Some(sent) = self.ring.get(at).copied() else {
            return Err(self.refuse(Refusal::FrameUnknown));
        };
        // Every digest the frame has had marks it answered.
        if sent.answered {
            return Err(self.refuse(Refusal::Repeated));
        }
        let of = |section: u8| {
            let items = report.items.iter().filter(|i| i.section == section);
            items.count() as u64 + report.left_out_of(section)
        };
        let listed = of(dif::ITEM_ALERT) == sent.alerts
            && of(dif::ITEM_STATUS) == sent.statuses
            && (report.items.len() == dif::REPORT_ITEMS_MAX
                || report
                    .left_out
                    .iter()
                    .all(|l| l.section == dif::LEFT_OUT_AURAL));
        if !listed || exact == Some(false) {
            return Err(self.refuse(Refusal::ItemsMismatch));
        }
        for slot in self.ring.iter_mut().filter(|s| s.sequence == sent.sequence) {
            slot.answered = true;
        }
        self.armed = true;
        self.counts.taken = self.counts.taken.saturating_add(1);
        let long = report.items.len() > ITEMS_BEFORE;
        self.counts.long = self.counts.long.saturating_add(u64::from(long));
        if let Some(text) = report.text {
            self.counts.text_stated = self.counts.text_stated.saturating_add(1);
            // A class of which no text was drawn is stated as 0 and is not under a floor.
            let under = |tenths: u16, floor: u16| tenths != 0 && tenths < floor;
            if under(text.quick_tenths, dif::TEXT_FLOOR_QUICK_TENTHS)
                || under(text.other_tenths, dif::TEXT_FLOOR_OTHER_TENTHS)
            {
                self.counts.text_below_floor_frames =
                    self.counts.text_below_floor_frames.saturating_add(1);
            }
        }
        self.count_sounds(report, held);
        let on_time = report.visible_ns.saturating_sub(sent.time_ns) <= RESPONSE_LIMIT_NS;
        let mut by_reason = [0u32; dif::REASONS];
        let mut severe = [0u32; CAUSES];
        let (mut severe_conflicts, mut severe_other) = (0u32, 0u32);
        for item in &report.items {
            if item.outcome != dif::OUTCOME_NOT_PRESENTED {
                continue;
            }
            let reason = usize::from(item.reason).saturating_sub(1);
            if let Some(n) = by_reason.get_mut(reason) {
                *n = n.saturating_add(1);
            }
            if let Some(n) = self.counts.not_presented.get_mut(reason) {
                *n = n.saturating_add(1);
            }
            // Counted all the same; the standing status follows severity (OA-DIF-018): a conflict
            // pair below the warning grade that found the list full is excused, since the list is
            // in order of grade and its heading says how many are not listed.
            let grade = grade_of(item);
            if let Some(n) =
                grade.and_then(|g| self.counts.conflict_by_grade.get_mut(usize::from(g)))
            {
                *n = n.saturating_add(1);
            }
            // The two statuses of this monitor do not decide the status they stand in: a status
            // that raised itself when it was not presented would hold itself up for good.
            let own_status = own_status(item.section, item.class);
            // A display made before this status draws no line for it and says so of every frame, and
            // the count it carries never goes down: REQUIRED NOT PRESENTED would stand to the end of
            // the session and hide the next item that is not shown. Counted under its kind.
            let unknown_there = item.section == dif::ITEM_STATUS
                && item.class == dif::STATUS_ENTRY_NOT_AUDITED
                && item.reason == dif::REASON_NOT_DRAWN;
            let excused = own_status
                || unknown_there
                || (item.reason == dif::REASON_LIST_FULL
                    && grade.is_some_and(|g| g != 0 && g < dif::GRADE_WARNING));
            if !excused {
                if let Some(n) = severe.get_mut(reason) {
                    *n = n.saturating_add(1);
                }
                if item.section == dif::ITEM_ALERT && item.class == dif::NET_CONFLICT_ALERT {
                    severe_conflicts += 1;
                } else {
                    severe_other += 1;
                }
            }
            let by = if item.section == dif::ITEM_ALERT {
                self.counts.alerts_by_net.get_mut(usize::from(item.class))
            } else {
                self.counts
                    .statuses_by_kind
                    .get_mut(usize::from(item.class))
            };
            if let Some(n) = by {
                *n = n.saturating_add(1);
            }
        }
        self.counts.strip_only = self
            .counts
            .strip_only
            .saturating_add(report.strip_only.len() as u64);
        // Nothing is known of what the report left out, so all of it raises the status.
        for left in &report.left_out {
            if left.section == dif::LEFT_OUT_AURAL {
                continue;
            }
            self.counts.left_out = self.counts.left_out.saturating_add(left.count.into());
            if own_status(left.section, left.class) {
                continue;
            }
            if let Some(n) = severe.last_mut() {
                *n = n.saturating_add(left.count);
            }
            if left.section == dif::ITEM_ALERT && left.class == dif::NET_CONFLICT_ALERT {
                severe_conflicts = severe_conflicts.saturating_add(left.count);
            } else {
                severe_other = severe_other.saturating_add(left.count);
            }
        }
        if on_time {
            self.counts.on_time = self.counts.on_time.saturating_add(1);
            self.good_at = self.good_at.max(sent.frame_no);
            self.latest = severe;
            self.latest_causes = (severe_conflicts, severe_other);
        } else {
            self.counts.late = self.counts.late.saturating_add(1);
        }
        Ok(Taken {
            on_time,
            not_presented: by_reason,
        })
    }

    /// Counts a sound due with no mark, and a sound marked with no alert drawn (OA-DIF-067). The
    /// second needs the frame, so a report of an older one is not looked at for it.
    fn count_sounds(
        &mut self,
        report: &dif::PresentationReport,
        held: Option<&dif::PresentationFrame>,
    ) {
        let entries = report.aural.as_deref().unwrap_or_default();
        let counts = &mut self.counts;
        if entries.iter().any(|a| a.outcome == dif::AURAL_NOT_SHOWN) {
            counts.aural_not_shown_frames = counts.aural_not_shown_frames.saturating_add(1);
        }
        let without = held.is_some_and(|frame| {
            entries
                .iter()
                .filter(|a| a.outcome == dif::AURAL_SHOWN)
                .filter_map(|a| frame.aural.get(usize::from(a.index)))
                .any(|event| alert_not_drawn(report, frame, event))
        });
        if without {
            counts.aural_without_alert_frames = counts.aural_without_alert_frames.saturating_add(1);
        }
    }

    /// Appends the whole account: the ring in its order with its place, and the counts
    /// (OA-REG-154).
    pub(crate) fn state_encode(&self, enc: &mut Enc) {
        let Self {
            ring,
            next,
            frames_sent,
            good_at,
            armed,
            latest,
            latest_causes,
            sua_alert,
            position_alert,
            counts,
        } = self;
        for sent in ring {
            let Sent {
                used,
                answered,
                digest,
                sequence,
                frame_no,
                time_ns,
                alerts,
                statuses,
            } = sent;
            enc.bool(*used);
            enc.bool(*answered);
            enc.raw(digest);
            enc.u64(*sequence);
            enc.u64(*frame_no);
            enc.i64(*time_ns);
            enc.u64(*alerts);
            enc.u64(*statuses);
        }
        enc.usize(*next);
        enc.u64(*frames_sent);
        enc.u64(*good_at);
        enc.bool(*armed);
        for n in latest {
            enc.u32(*n);
        }
        enc.u32(latest_causes.0);
        enc.u32(latest_causes.1);
        enc.bool(*sua_alert);
        enc.bool(*position_alert);
        counts_encode(counts, enc);
    }

    /// Reads what [`Self::state_encode`] wrote.
    pub(crate) fn state_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        for sent in &mut self.ring {
            *sent = Sent {
                used: dec.bool()?,
                answered: dec.bool()?,
                digest: dec.arr()?,
                sequence: dec.u64()?,
                frame_no: dec.u64()?,
                time_ns: dec.i64()?,
                alerts: dec.u64()?,
                statuses: dec.u64()?,
            };
        }
        self.next = dec.usize()?;
        if self.next >= RING {
            return Err(CodecError::BadValue("monitor.next"));
        }
        self.frames_sent = dec.u64()?;
        self.good_at = dec.u64()?;
        self.armed = dec.bool()?;
        self.latest = dec.u32s()?;
        self.latest_causes = (dec.u32()?, dec.u32()?);
        self.sua_alert = dec.bool()?;
        self.position_alert = dec.bool()?;
        self.counts = counts_decode(dec)?;
        Ok(())
    }

    /// Counts a refusal, and returns it.
    pub fn refuse(&mut self, why: Refusal) -> Refusal {
        if let Some(n) = self.counts.refused.get_mut(why.slot()) {
            *n = n.saturating_add(1);
        }
        why
    }
}

/// Whether the report states that the alert `event` sounds for is not presented.
fn alert_not_drawn(
    report: &dif::PresentationReport,
    frame: &dif::PresentationFrame,
    event: &dif::AuralEvent,
) -> bool {
    let at = frame.alerts.iter().position(|a| {
        (a.net, a.key_a, a.key_b, a.key_c, a.start_ns)
            == (
                event.net,
                event.key_a,
                event.key_b,
                event.key_c,
                event.alert_start_ns,
            )
    });
    report.items.iter().any(|item| {
        item.section == dif::ITEM_ALERT
            && at == Some(usize::from(item.index))
            && item.outcome == dif::OUTCOME_NOT_PRESENTED
    })
}

fn counts_encode(counts: &ReportCounts, enc: &mut Enc) {
    let ReportCounts {
        taken,
        on_time,
        late,
        refused,
        not_presented,
        left_out,
        strip_only,
        long,
        alerts_by_net,
        conflict_by_grade,
        statuses_by_kind,
        text_stated,
        text_below_floor_frames,
        aural_not_shown_frames,
        aural_without_alert_frames,
    } = counts;
    for n in [taken, on_time, late, left_out, strip_only, long] {
        enc.u64(*n);
    }
    for n in refused
        .iter()
        .chain(not_presented)
        .chain(alerts_by_net)
        .chain(conflict_by_grade)
        .chain(statuses_by_kind)
    {
        enc.u64(*n);
    }
    enc.u64(*text_stated);
    enc.u64(*text_below_floor_frames);
    enc.u64(*aural_not_shown_frames);
    enc.u64(*aural_without_alert_frames);
}

fn counts_decode(dec: &mut Dec<'_>) -> Result<ReportCounts, CodecError> {
    let [taken, on_time, late, left_out, strip_only, long] = dec.u64s()?;
    Ok(ReportCounts {
        taken,
        on_time,
        late,
        left_out,
        strip_only,
        long,
        refused: dec.u64s()?,
        not_presented: dec.u64s()?,
        alerts_by_net: dec.u64s()?,
        conflict_by_grade: dec.u64s()?,
        statuses_by_kind: dec.u64s()?,
        text_stated: dec.u64()?,
        text_below_floor_frames: dec.u64()?,
        aural_not_shown_frames: dec.u64()?,
        aural_without_alert_frames: dec.u64()?,
    })
}
