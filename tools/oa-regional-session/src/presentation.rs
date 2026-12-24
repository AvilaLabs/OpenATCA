//! The presentation frame (row w2-73, step 1a): what the engine publishes to a display each update
//! (`docs/interface/PRESENTATION_FRAME.md`), assembled from what the engine holds.
//!
//! The engine decides and the display draws. Every decision the scope's renderer makes about what
//! is alerted, against which aircraft, at what grade, in what order, which statuses stand and
//! whether the picture is frozen is made here by calling the code the renderer calls, never a
//! copy: the list order is `oa_ca::grade::list_order_cmp`, the grade `oa_ca::grade::grade_now`, the marks
//! `block_marks::scene_marks_into`, the status lines `oa_display::core::safety::status_lines` and
//! the frozen decision `picture_state`. The picture is unchanged: nothing here is read back by
//! the renderer, the frame is not in `RegionalFrame`'s text and in no existing digest.
//!
//! Nothing in the frame states what the engine does not hold. A field the engine has no source for
//! carries its explicit not-provided value (`oa_display_interface::*_NOT_PROVIDED`), never a
//! default that reads as a fact.
//!
//! The buffers are reserved when the runtime starts, sized from its profile, so a frame within the
//! profile allocates nothing (OA-REG-081). Class: shell, a child of `runtime` for its private
//! tables.

use super::{regional_signin_holder, RegionalFrame, RegionalRuntime};
use crate::aural_events::{AuralBook, AURAL_ROOM};
use crate::emergency_alerts;
use crate::emergency_marks::name_text;
use crate::emergency_marks::{DetailText, Stated};
use crate::surveillance::{self as surv, CaPairState, ObservedTrack, Surveillance};
use oa_display::core::ownership::{OwnershipLine, OwnershipStatus};
use oa_display::core::safety::{BannerKind, StatusLines};
use oa_display_interface as dif;
use oa_display_interface::{Capacity, PresentationFrame, Text};
use oa_track_core::emergency::{emergency_of_code, with_stated, Emergency, EmergencyState};
use std::fmt::Write;

/// The messages of `docs/operations/messages.toml`, compiled in: the number of each text.
pub(crate) const MESSAGES: &str = include_str!("../../../docs/operations/messages.toml");

/// Most open alerts the frame is given room for; more are still published, by growing the frame.
const ALERT_ROOM: usize = 512;
const STATUS_ROOM: usize = 160;
const LIST_ROOM: usize = 256;
const ENTRY_ROOM: usize = 64;
/// Rows of lists a report states: the conflict list's and the terrain list's rows, with room over.
const REPORT_ROW_ROOM: usize = 32;
/// Entries whose display sequence is kept until their result is published: the recordings that
/// can be waiting on the disk at once are far fewer.
const DISPLAY_SEQ_ROOM: usize = 256;
/// Route points the frame holds in all; a route past the room is cut and says how long it was.
const ROUTE_POINT_ROOM: usize = 8192;
/// Alerts whose start time the engine does not hold, remembered between frames.
const START_ROOM: usize = 1024;
/// Overlays a frame is given room for: the wake cues and converging runway ghosts at their most,
/// the interference areas, and the rings, sectors and strip pieces of a profile.
const OVERLAY_ROOM: usize = 256;

/// The numbered texts of `messages.toml`. The texts are one string and the rows its spans, two
/// buffers.
pub(crate) struct MessageTable {
    pool: String,
    rows: Vec<(u16, u32, u32)>,
}

/// Whether `text` is the message `message` exactly, or fits it as a template: the message's own
/// `{...}` placeholders each stand for one or more characters and the words between them are
/// found in order, the first at the start and the last at the end (a placeholder written
/// `{name?}` may be empty). A template with fewer than four
/// characters of its own words fits nothing.
fn fits(message: &str, text: &str) -> bool {
    if !message.contains('{') {
        return message == text;
    }
    // The words of the template: the one before the first placeholder, then the one after each.
    let mut pieces = message.split('{');
    let first = pieces.next().unwrap_or("");
    let mut literal = first.len();
    let mut last = first;
    let mut open = 0usize;
    for piece in pieces.clone() {
        let Some((_, word)) = piece.split_once('}') else {
            return false;
        };
        literal += word.len();
        last = word;
        open += 1;
    }
    if literal < 4 {
        return false;
    }
    let Some(rest) = text.strip_prefix(first) else {
        return false;
    };
    let Some(body) = rest.strip_suffix(last) else {
        return false;
    };
    // `body` is what lies between the first and the last word; each placeholder takes one or more
    // characters of it and the words between them are found in order.
    let mut at = 0usize;
    for (n, piece) in pieces.enumerate() {
        let Some((name, word)) = piece.split_once('}') else {
            return false;
        };
        if n + 1 == open {
            // The last placeholder takes the rest of the body: at least one character, unless it
            // is written `{name?}`.
            return at < body.len() || name.ends_with('?');
        }
        let from = at + usize::from(!name.ends_with('?'));
        let Some(found) = body.get(from..).and_then(|r| r.find(word)) else {
            return false;
        };
        at = from + found + word.len();
    }
    false
}

impl MessageTable {
    /// Reads the `id` and `text` of every message of the file.
    pub(crate) fn parse(toml: &str) -> Self {
        let mut pool = String::with_capacity(toml.len() / 4);
        let mut rows: Vec<(u16, u32, u32)> = Vec::with_capacity(toml.len() / 200);
        let mut id: Option<u16> = None;
        for line in toml.lines() {
            if let Some(rest) = line.strip_prefix("id = \"MSG-") {
                id = rest.trim_end_matches('"').parse().ok();
            } else if let (Some(template), Some(row)) =
                (line.strip_prefix("template = \""), rows.last_mut())
            {
                // The words of the row's text with a `{name}` where the engine's variable part
                // goes: this is what the row's number is matched against.
                if let (Some(template), Ok(start)) =
                    (template.strip_suffix('"'), u32::try_from(pool.len()))
                {
                    if let Ok(len) = u32::try_from(template.len()) {
                        pool.push_str(template);
                        row.1 = start;
                        row.2 = len;
                    }
                }
            } else if let (Some(number), Some(text)) = (id, line.strip_prefix("text = \"")) {
                if let Some(text) = text.strip_suffix('"') {
                    let (Ok(start), Ok(len)) =
                        (u32::try_from(pool.len()), u32::try_from(text.len()))
                    else {
                        break;
                    };
                    pool.push_str(text);
                    rows.push((number, start, len));
                    id = None;
                }
            }
        }
        Self { pool, rows }
    }

    fn message(&self, start: u32, len: u32) -> &str {
        let start = start as usize;
        self.pool.get(start..start + len as usize).unwrap_or("")
    }

    /// The number of the message `text` is, or 0. Only the exact identity gives a number: the text
    /// equals the message's text, or fits its template. A text that fits two messages of different
    /// numbers (or none) is sent as 0: a wrong number is worse than none.
    pub(crate) fn number(&self, text: &str) -> u16 {
        let mut found = 0u16;
        for exact in [true, false] {
            for &(number, start, len) in &self.rows {
                let message = self.message(start, len);
                // A cheap refusal first: a message that does not start with a placeholder starts
                // with the same byte as every text it fits.
                if message.as_bytes().first() != text.as_bytes().first()
                    && !message.starts_with('{')
                {
                    continue;
                }
                if message.contains('{') == exact || !fits(message, text) {
                    continue;
                }
                if found != 0 && found != number {
                    return 0;
                }
                found = number;
            }
            // An exact match decides; templates are looked at only when no text is equal.
            if found != 0 {
                return found;
            }
        }
        0
    }
}

/// Alerts of the nets that keep no start time of their own, remembered from frame to frame so
/// that an alert's start is the engine time of the first update that published it. Two sorted
/// tables, reserved once; the one for the frame being made is sorted when the frame is done.
struct StartBook {
    old: Vec<(u8, u32, u32, u32, i64)>,
    new: Vec<(u8, u32, u32, u32, i64)>,
}

impl StartBook {
    fn new() -> Self {
        Self {
            old: Vec::with_capacity(START_ROOM),
            new: Vec::with_capacity(START_ROOM),
        }
    }

    fn begin(&mut self) {
        self.new.clear();
    }

    fn start(&mut self, net: u8, a: u32, b: u32, c: u32, now_ns: i64) -> i64 {
        let at = self
            .old
            .binary_search_by(|e| (e.0, e.1, e.2, e.3).cmp(&(net, a, b, c)));
        let ns = at
            .ok()
            .and_then(|at| self.old.get(at))
            .map_or(now_ns, |e| e.4);
        self.new.push((net, a, b, c, ns));
        ns
    }

    fn finish(&mut self) {
        self.new.sort_unstable();
        std::mem::swap(&mut self.old, &mut self.new);
    }
}

/// The presentation frame of the last update, its bytes and what the assembler counts.
// A7.2: cold, one per runtime, reserved at start.
pub(crate) struct Presentation {
    /// The frame: assembled here, encoded, then read back from its own bytes into this same
    /// buffer, so that what the display draws from is what the wire carries and no second copy
    /// of the frame is held.
    frame: PresentationFrame,
    bytes: Vec<u8>,
    digest: [u8; 32],
    build_id: [u8; 32],
    adaptation: [u8; 32],
    messages: MessageTable,
    marks: crate::block_marks::SceneMarks,
    /// The conflict pairs in list order, for a frame that did not draw the list.
    pairs: Vec<(oa_ca::Alert, CaPairState)>,
    /// The tracks' held codes, sorted by track key, and the addresses held to the radius cap.
    codes: Vec<crate::plan_join::TrackCode>,
    clamped: Vec<u32>,
    /// The open terrain alerts in the list's order.
    terrain: Vec<surv::MsawListEntry>,
    /// The emergency alerts of this frame.
    emergencies: Vec<EmergencyRow>,
    starts: StartBook,
    /// What sounded in the last frame, from which the aural events of this one are made.
    aural: AuralBook,
    /// The sequence and state of the entry result last published for the scope.
    last_entry: Option<(u64, u8)>,
    /// Entry results the operator console made since the last frame.
    console_entries: Vec<dif::EntryResult>,
    /// The display sequence of the newest entries by the console's number of them, written round a
    /// fixed ring: a result is published under the sequence of the request it answers (OA-DIF-011).
    display_seqs: [(u64, u64); DISPLAY_SEQ_ROOM],
    display_seq_at: usize,
    /// Texts cut to the limit of the wire, over the run.
    clipped_texts: u64,
    /// What the overlays were last published from, that a selection or an entry can change between
    /// two updates: the ownership line, and the status of the special use areas.
    published_ownership: Option<oa_display::core::ownership::OwnershipLine>,
    published_sua: u64,
    /// The reports the display made of the frames sent: which frames are answered, and what the
    /// answers say (OA-DIF-016 to OA-DIF-018).
    monitor: crate::display_report::ReportMonitor,
    /// The digest of the frame the monitor was last told of.
    noted: [u8; 32],
    /// The report being made, or read: its items are reserved for the most a frame holds.
    report: dif::PresentationReport,
    report_bytes: Vec<u8>,
    /// The display's own number of the last report it made.
    report_seq: u64,
}

impl Presentation {
    pub(crate) fn new(
        max_tracks: usize,
        max_flights: usize,
        overlay_points: usize,
        weather_overlays: usize,
        adaptation: [u8; 32],
    ) -> Self {
        let capacity = Capacity {
            // Confirmed tracks and the first reports of aircraft not yet confirmed.
            tracks: max_tracks.saturating_mul(2),
            flights: max_flights,
            alerts: ALERT_ROOM,
            statuses: STATUS_ROOM,
            lists: LIST_ROOM,
            entries: ENTRY_ROOM,
            routes: max_flights,
            route_points: ROUTE_POINT_ROOM,
            // The history dots of each track, and the areas of the inhibitions in force.
            trail_points: max_tracks.saturating_mul(oa_display::core::traffic::MAX_TRAIL),
            inhibits: dif::INHIBIT_AREAS_MAX,
            overlays: OVERLAY_ROOM + weather_overlays,
            overlay_points,
            aural: AURAL_ROOM,
        };
        Self {
            frame: PresentationFrame::with_capacity(capacity),
            bytes: Vec::with_capacity(capacity.max_encoded_len()),
            digest: [0; 32],
            build_id: oa_sha256::sha256(oa_build_info::BUILD.as_bytes()),
            adaptation,
            messages: MessageTable::parse(MESSAGES),
            marks: crate::block_marks::SceneMarks::default(),
            pairs: Vec::with_capacity(64),
            codes: Vec::with_capacity(max_tracks),
            clamped: Vec::with_capacity(max_tracks),
            terrain: Vec::with_capacity(64),
            emergencies: Vec::with_capacity(max_tracks),
            starts: StartBook::new(),
            aural: AuralBook::new(),
            last_entry: None,
            console_entries: Vec::with_capacity(ENTRY_ROOM),
            display_seqs: [(0, 0); DISPLAY_SEQ_ROOM],
            display_seq_at: 0,
            clipped_texts: 0,
            published_ownership: None,
            published_sua: 0,
            monitor: crate::display_report::ReportMonitor::new(),
            noted: [0; 32],
            report: dif::PresentationReport {
                items: Vec::with_capacity(ALERT_ROOM + STATUS_ROOM),
                rows: Vec::with_capacity(REPORT_ROW_ROOM),
                ..dif::PresentationReport::default()
            },
            report_bytes: Vec::with_capacity(
                dif::REPORT_HEADER_LEN
                    + (ALERT_ROOM + STATUS_ROOM) * dif::REPORT_ITEM_LEN
                    + 2
                    + REPORT_ROW_ROOM * dif::REPORT_ROW_LEN
                    + dif::REPORT_TEXT_LEN,
            ),
            report_seq: 0,
        }
    }

    /// Tells the monitor of the frame just encoded, once for each digest.
    fn note_sent(&mut self) {
        if self.noted == self.digest {
            return;
        }
        self.noted = self.digest;
        let required = |flags: &mut dyn Iterator<Item = u8>| {
            flags.filter(|f| f & dif::FLAG_REQUIRED != 0).count() as u64
        };
        let alerts = required(&mut self.frame.alerts.iter().map(|a| a.flags));
        let statuses = required(&mut self.frame.statuses.iter().map(|s| s.flags));
        self.monitor.frame_sent(
            self.digest,
            self.frame.header.sequence,
            self.frame.header.engine_time_ns,
            (alerts, statuses),
        );
    }

    /// The last assembled frame as the display has it: its bytes, decoded.
    pub(super) fn decoded_frame(&self) -> &PresentationFrame {
        &self.frame
    }

    /// The buffers, for the memory report.
    pub(crate) fn memory_rows(&self, rows: &mut crate::scale_memory::Rows) {
        use crate::scale_memory::RUNTIME;
        rows.vec(RUNTIME, "presentation: encoded frame", &self.bytes);
        rows.vec(RUNTIME, "presentation: report items", &self.report.items);
        rows.vec(RUNTIME, "presentation: report rows", &self.report.rows);
        rows.vec(RUNTIME, "presentation: report bytes", &self.report_bytes);
        rows.vec(
            RUNTIME,
            "presentation: trail points",
            &self.frame.trail_points,
        );
        rows.vec(RUNTIME, "presentation: inhibits", &self.frame.inhibits);
        rows.vec(
            RUNTIME,
            "presentation: inhibit points",
            &self.frame.inhibit_points,
        );
        rows.vec(RUNTIME, "presentation: overlays", &self.frame.overlays);
        rows.vec(
            RUNTIME,
            "presentation: overlay points",
            &self.frame.overlay_points,
        );
        rows.vec(RUNTIME, "presentation: tracks", &self.frame.tracks);
        rows.vec(RUNTIME, "presentation: flights", &self.frame.flights);
        rows.vec(RUNTIME, "presentation: alerts", &self.frame.alerts);
        rows.vec(RUNTIME, "presentation: statuses", &self.frame.statuses);
        rows.vec(RUNTIME, "presentation: lists", &self.frame.lists);
        rows.vec(RUNTIME, "presentation: entry results", &self.frame.entries);
        rows.vec(RUNTIME, "presentation: routes", &self.frame.routes);
        rows.vec(
            RUNTIME,
            "presentation: route points",
            &self.frame.route_points,
        );
        rows.vec(RUNTIME, "presentation: conflict pairs", &self.pairs);
        rows.vec(RUNTIME, "presentation: held codes", &self.codes);
        rows.vec(RUNTIME, "presentation: clamped addresses", &self.clamped);
        rows.vec(RUNTIME, "presentation: terrain rows", &self.terrain);
        rows.vec(RUNTIME, "presentation: emergency tracks", &self.emergencies);
        rows.vec(RUNTIME, "presentation: alert starts", &self.starts.old);
        rows.vec(RUNTIME, "presentation: alert starts next", &self.starts.new);
        self.aural.memory_rows(rows);
        rows.vec(RUNTIME, "presentation: aural events", &self.frame.aural);
        rows.vec(
            RUNTIME,
            "presentation: console entries",
            &self.console_entries,
        );
        rows.vec(RUNTIME, "presentation: message rows", &self.messages.rows);
        rows.string(RUNTIME, "presentation: message texts", &self.messages.pool);
        rows.vec(RUNTIME, "presentation: block marks", &self.marks.alerts);
    }
}

impl RegionalRuntime {
    /// The encoded presentation frame of the last update; empty before the first.
    pub fn presentation_bytes(&self) -> &[u8] {
        self.presentation
            .as_deref()
            .map_or(&[], |p| p.bytes.as_slice())
    }

    /// The digest of the last presentation frame (the one in its header).
    pub fn presentation_digest(&self) -> [u8; 32] {
        self.presentation.as_deref().map_or([0; 32], |p| p.digest)
    }

    /// The presentation frame of the last update as data.
    pub fn presentation_frame(&self) -> Option<&PresentationFrame> {
        self.presentation.as_deref().map(|p| &p.frame)
    }

    /// Texts cut to the limit of the wire, over the run.
    pub fn presentation_clipped_texts(&self) -> u64 {
        self.presentation.as_deref().map_or(0, |p| p.clipped_texts)
    }

    /// The presentation of this runtime, made when first needed.
    fn presentation_mut(&mut self) -> &mut Presentation {
        let (tracks, flights, adaptation) = (
            self.profile.surveillance.max_tracks,
            self.profile.max_flights,
            self.adaptation_sha256,
        );
        let points = surv::surveillance_overlay_point_room(&self.surveillance);
        let weather = surv::surveillance_overlay_room(&self.surveillance);
        self.presentation.get_or_insert_with(|| {
            Box::new(Presentation::new(
                tracks, flights, points, weather, adaptation,
            ))
        })
    }

    /// Makes the presentation frame of `frame`, the update just made. An error means the frame
    /// could not be encoded, which no frame within the profile does.
    pub(crate) fn assemble_presentation(&mut self, frame: &RegionalFrame) -> Result<(), String> {
        self.presentation_mut();
        let Some(mut p) = self.presentation.take() else {
            return Err("presentation missing".into());
        };
        let result = assemble(&mut p, self, frame);
        if result.is_ok() {
            p.note_sent();
        }
        self.presentation = Some(p);
        result
    }

    /// Publishes the overlays again, with the frame's other sections as they were, when the
    /// followed flight's ownership line or the status of a special use area is not what the frame
    /// was made from. Nothing is encoded when neither changed.
    pub(crate) fn refresh_presentation(&mut self) -> Result<(), String> {
        let Some(mut p) = self.presentation.take() else {
            return Ok(());
        };
        let ownership = surv::surveillance_ownership(&self.surveillance);
        let sua = surv::surveillance_sua_fingerprint(&self.surveillance);
        let result = if p.published_ownership == ownership && p.published_sua == sua {
            Ok(())
        } else {
            p.frame.overlays.clear();
            p.frame.overlay_points.clear();
            scope_overlays(&mut p, &self.surveillance);
            final_monitor_overlays(&mut p, self);
            publish_overlays_done(&mut p, &self.surveillance);
            dif::encode(&p.frame, &mut p.bytes)
                .map(|digest| p.digest = digest)
                .map_err(|e| e.reason().to_owned())
                .and_then(|()| {
                    dif::decode_into_encoded(&p.bytes, &mut p.frame, &p.digest)
                        .map(|_| ())
                        .map_err(|e| e.reason().to_owned())
                })
        };
        if result.is_ok() {
            p.note_sent();
        }
        self.presentation = Some(p);
        result
    }

    /// The report of the display on the draw just made, as the bytes of
    /// `docs/interface/PRESENTATION_REPORT.md`, made from what the reference display placed
    /// (OA-DIF-015). `position` is the unit the display is (0 for none) and `latency_ns` what it
    /// took to put the frame on the screen after the engine's time of it; the caller measures that.
    /// The bytes are the runtime's own buffer, which the next report overwrites.
    pub(crate) fn display_report(
        &mut self,
        position: u32,
        latency_ns: i64,
    ) -> Result<(&[u8], u64), String> {
        self.presentation_mut();
        let Some(mut p) = self.presentation.take() else {
            return Err("presentation missing".into());
        };
        p.report_seq = p.report_seq.saturating_add(1);
        let id = oa_reference_display::report::ReportId {
            frame_digest: p.digest,
            position,
            display_seq: p.report_seq,
            visible_ns: p
                .decoded_frame()
                .header
                .engine_time_ns
                .saturating_add(latency_ns),
        };
        // The report's buffer is taken out for the build, and put back: nothing is allocated.
        let mut report = std::mem::take(&mut p.report);
        surv::surveillance_build_report(&self.surveillance, p.decoded_frame(), &id, &mut report);
        p.report_bytes.clear();
        let made =
            dif::encode_report(&report, &mut p.report_bytes).map_err(|e| e.reason().to_owned());
        p.report = report;
        let answers = p.monitor.answers(&p.digest);
        self.presentation = Some(p);
        made?;
        Ok((self.presentation_bytes_of_report(), answers))
    }

    fn presentation_bytes_of_report(&self) -> &[u8] {
        self.presentation
            .as_deref()
            .map_or(&[], |p| p.report_bytes.as_slice())
    }

    /// The one entry point of the engine for a presentation report, from any display (OA-DIF-016):
    /// the bytes are read, matched to a frame the engine sent and counted. A report that cannot be
    /// taken is refused by its named reason and counted; what the engine does about reports
    /// (DISPLAY NOT PRESENTING, the count of items not presented) follows from what it has taken.
    pub(crate) fn accept_display_report(
        &mut self,
        bytes: &[u8],
    ) -> Result<crate::display_report::Taken, crate::display_report::Refusal> {
        let answers = self.display_report_answers(bytes);
        self.accept_display_report_answering(answers, bytes)
    }

    /// The number of the frame the report names by its digest, 0 when the bytes are not a report
    /// or name none of the frames the engine has sent. It counts nothing.
    pub(crate) fn display_report_answers(&mut self, bytes: &[u8]) -> u64 {
        let p = self.presentation_mut();
        match dif::decode_report_into(bytes, &mut p.report) {
            Ok(()) => p.monitor.answers(&p.report.frame_digest),
            Err(_) => 0,
        }
    }

    /// Takes a report for the frame the caller has matched it to (`answers`, from
    /// [`Self::display_report_answers`]). The input log records that number beside the bytes:
    /// the digest of a frame covers the results of the entries typed on the console, which a
    /// replay does not make again, so a replay cannot find a frame by its digest and takes the
    /// verdict the run reached.
    pub(crate) fn accept_display_report_answering(
        &mut self,
        answers: u64,
        bytes: &[u8],
    ) -> Result<crate::display_report::Taken, crate::display_report::Refusal> {
        use crate::display_report::Refusal;
        let p = self.presentation_mut();
        if let Err(e) = dif::decode_report_into(bytes, &mut p.report) {
            return Err(p.monitor.refuse(Refusal::NotWellFormed(e)));
        }
        // The frame the engine holds can be checked item by item.
        let exact = (answers != 0 && answers == p.monitor.newest())
            .then(|| required_items_match(p.decoded_frame(), &p.report));
        let newest = answers != 0 && answers == p.monitor.newest();
        let Presentation {
            monitor,
            report,
            frame,
            ..
        } = p;
        // A conflict pair the list had no row for, below the warning grade, is counted but does not
        // raise REQUIRED NOT PRESENTED: the list is in order of grade, so a full list drops the
        // least urgent pairs, and its heading says how many are not listed.
        monitor.take(report, answers, exact, |item| {
            (newest && item.section == dif::ITEM_ALERT && item.class == dif::NET_CONFLICT_ALERT)
                .then(|| frame.alerts.get(usize::from(item.index)).map(|a| a.grade))
                .flatten()
        })
    }

    /// Whether DISPLAY NOT PRESENTING and REQUIRED NOT PRESENTED stand in the frame last published.
    pub fn display_report_statuses_stand(&self) -> (bool, bool) {
        let stands = |kind: u8| {
            self.presentation_frame()
                .is_some_and(|f| f.statuses.iter().any(|s| s.kind == kind))
        };
        (
            stands(dif::STATUS_DISPLAY_NOT_PRESENTING),
            stands(dif::STATUS_REQUIRED_NOT_PRESENTED),
        )
    }

    /// The conflict alerts and the other items that raise REQUIRED NOT PRESENTED in the newest
    /// report on time.
    pub fn display_report_causes(&self) -> (u32, u32) {
        self.presentation
            .as_deref()
            .map_or((0, 0), |p| p.monitor.latest_causes())
    }

    /// What the engine counts of the reports it has taken and refused.
    pub fn display_report_counts(&self) -> crate::display_report::ReportCounts {
        self.presentation
            .as_deref()
            .map_or_else(Default::default, |p| *p.monitor.counts())
    }

    /// Frames sent since the newest frame a good report answered, while a display that reports is
    /// watched: the frame just sent waits for its report and counts.
    pub fn display_reports_missed(&self) -> u64 {
        self.presentation
            .as_deref()
            .map_or(0, |p| p.monitor.missed())
    }

    /// Binds the console's number of an entry to the display sequence of its request, so the
    /// result of the entry is published under the sequence the display gave it.
    pub(crate) fn bind_display_seq(&mut self, ordinal: u64, display_seq: u64) {
        let p = self.presentation_mut();
        if let Some(slot) = p.display_seqs.get_mut(p.display_seq_at) {
            *slot = (ordinal, display_seq);
        }
        p.display_seq_at = (p.display_seq_at + 1) % DISPLAY_SEQ_ROOM;
    }

    /// Records what became of an entry made on the operator console, for the next frame:
    /// `ordinal` is the console's number of the command and `state` one of `ENTRY_*`. A text that
    /// does not fit the wire is cut and counted. Entries past the room of a frame are dropped and
    /// counted as cut texts: the console makes far fewer between two updates.
    pub(crate) fn note_console_entry(&mut self, ordinal: u64, state: u8, text: &str) {
        let p = self.presentation_mut();
        // The result carries the display sequence of the request it answers; an entry made without
        // one is numbered by the console's own number.
        let mut newest_first = p
            .display_seqs
            .iter()
            .skip(p.display_seq_at)
            .chain(p.display_seqs.iter().take(p.display_seq_at))
            .rev();
        let entry_seq = newest_first
            .find(|(o, _)| *o == ordinal && ordinal != 0)
            .map_or(ordinal, |(_, d)| *d);
        if p.console_entries.len() >= ENTRY_ROOM {
            p.clipped_texts = p.clipped_texts.saturating_add(1);
            return;
        }
        let mut entry = dif::EntryResult {
            entry_seq,
            channel: dif::ENTRY_CHANNEL_CONSOLE,
            state,
            msg: p.messages.number(text),
            next_step: next_step(text),
            ..dif::EntryResult::default()
        };
        set_text(&mut p.clipped_texts, &mut entry.text, text);
        p.console_entries.push(entry);
    }
}

/// True when the items of `report` are the required alerts and then the required statuses of
/// `frame`, each once, in the frame's order, and name them as the frame does, but for those the
/// report says it left out, which are as many of each net and kind as it says.
fn required_items_match(frame: &PresentationFrame, report: &dif::PresentationReport) -> bool {
    let alerts = frame
        .alerts
        .iter()
        .enumerate()
        .filter(|(_, a)| a.flags & dif::FLAG_REQUIRED != 0)
        .map(|(at, a)| (dif::ITEM_ALERT, a.net, 0, at, a.key_a, a.key_b));
    let statuses = frame
        .statuses
        .iter()
        .enumerate()
        .filter(|(_, s)| s.flags & dif::FLAG_REQUIRED != 0)
        .map(|(at, s)| (dif::ITEM_STATUS, s.kind, s.subject, at, 0, 0));
    let mut items = report.items.iter().peekable();
    // What each entry of the report's own account still has to account for.
    let mut left_out = report.left_out.clone();
    for (section, class, subject, at, key_a, key_b) in alerts.chain(statuses) {
        let named = items.next_if(|item| {
            (
                item.section,
                item.class,
                item.subject,
                usize::from(item.index),
                item.key_a,
                item.key_b,
            ) == (section, class, subject, at, key_a, key_b)
        });
        if named.is_some() {
            continue;
        }
        let entry = left_out
            .iter_mut()
            .find(|l| (l.section, l.class) == (section, class));
        match entry.and_then(|l| l.count.checked_sub(1).map(|n| l.count = n)) {
            Some(()) => {}
            None => return false,
        }
    }
    // That nothing is left of the account follows from the totals, which the monitor compares.
    items.next().is_none()
}

fn next_step(text: &str) -> u8 {
    if text.contains("REPORT TO TECHNICIAN") {
        dif::STEP_REPORT_TO_TECHNICIAN
    } else {
        dif::STEP_NONE
    }
}

/// What the scope's part of the frame is made from: the update's tracks and open alerts, whether
/// they are from the frame that has surveillance, and the terrain net's frame.
// A7.2: cold struct, one per frame, borrows only.
pub(crate) struct ScopeIn<'a> {
    pub time_ns: i64,
    pub include_surveillance: bool,
    pub tracks: &'a [ObservedTrack],
    /// The tracker's flags of each of `tracks`.
    pub flags: &'a [u16],
    /// The conflict pairs the frame shows.
    pub ca_open: &'a [oa_ca::Alert],
    pub msaw: Option<&'a crate::msaw_bridge::RegionalMsawFrame>,
    pub feeds: &'a [oa_display::core::safety::FeedStatus],
}

impl<'a> ScopeIn<'a> {
    fn of(frame: &'a RegionalFrame) -> Self {
        let sf = &frame.surveillance;
        Self {
            time_ns: sf.time_ns,
            include_surveillance: !sf.surveillance_withheld,
            tracks: &sf.tracks,
            flags: &sf.flags,
            ca_open: &sf.ca_open,
            msaw: sf.msaw.as_ref(),
            feeds: &sf.feeds,
        }
    }
}

fn assemble(
    p: &mut Presentation,
    rt: &mut RegionalRuntime,
    frame: &RegionalFrame,
) -> Result<(), String> {
    let input = ScopeIn::of(frame);
    p.frame.clear();
    p.frame.header = dif::Header {
        build_id: p.build_id,
        adaptation: p.adaptation,
        sequence: rt.host_faults.frame_number(frame.sequence),
        engine_time_ns: frame.surveillance.time_ns,
        ..dif::Header::default()
    };
    p.starts.begin();
    flights(p, rt, frame);
    routes(p, rt, frame);
    tracks(p, &rt.surveillance, &input);
    alerts(p, rt, frame, &input);
    p.aural.update(
        input.time_ns,
        &p.frame.alerts,
        &p.frame.tracks,
        &mut p.frame.aural,
    );
    p.starts.finish();
    // The word of a training session comes first, so it is the first line of the banner.
    training_status(p, rt);
    statuses(
        p,
        &rt.surveillance,
        &input,
        super::automation_status_label(frame.automation),
    );
    host_statuses(p, rt, input.time_ns);
    shed_statuses(p, rt);
    emergency_statuses(p, rt);
    emergency_records(p, rt, frame);
    lists(p, rt, frame);
    entries(p, rt, frame);
    scope_facts(p, &rt.surveillance, &input);
    scope_overlays(p, &rt.surveillance);
    final_monitor_overlays(p, rt);
    publish_overlays_done(p, &rt.surveillance);
    p.digest = dif::encode(&p.frame, &mut p.bytes).map_err(|e| e.reason().to_owned())?;
    dif::decode_into_encoded(&p.bytes, &mut p.frame, &p.digest)
        .map_err(|e| e.reason().to_owned())?;
    Ok(())
}

/// The presentation of a session with no runtime around it (a test, a tool): the picture of its
/// scope alone, published and decoded for the display to draw. The runtime assembles the whole
/// frame; this is the same code for the parts the scope draws.
pub(crate) struct StandalonePresentation {
    p: Presentation,
    sequence: u64,
}

impl StandalonePresentation {
    pub(crate) fn new(s: &Surveillance) -> Result<Box<Self>, String> {
        let max_tracks = surv::surveillance_max_tracks(s);
        Ok(Box::new(Self {
            p: Presentation::new(
                max_tracks,
                0,
                surv::surveillance_overlay_point_room(s),
                surv::surveillance_overlay_room(s),
                [0; 32],
            ),
            sequence: 0,
        }))
    }

    /// Publishes the scope's picture of the frame just prepared and decodes it.
    pub(crate) fn publish(
        &mut self,
        s: &mut Surveillance,
        input: &ScopeIn<'_>,
        base_ownership: Option<&OwnershipStatus>,
    ) -> Result<(), String> {
        let p = &mut self.p;
        self.sequence += 1;
        p.frame.clear();
        p.frame.header = dif::Header {
            build_id: p.build_id,
            adaptation: p.adaptation,
            sequence: self.sequence,
            engine_time_ns: input.time_ns,
            ..dif::Header::default()
        };
        p.starts.begin();
        tracks(p, s, input);
        scope_alerts_before_other_nets(p, s, input);
        scope_alerts_after_other_nets(p, s, input);
        rank_alerts(p);
        p.starts.finish();
        statuses(
            p,
            s,
            input,
            oa_display::core::status_strip::regional_operator_mode_label(
                oa_display::core::status_strip::RegionalOperatorMode::Surveillance,
            ),
        );
        scope_lists(p, s);
        scope_facts(p, s, input);
        scope_overlays(p, s);
        if let Some(status) = base_ownership {
            surv::ownership_piece(
                &mut overlay_out(p),
                dif::OVERLAY_BASE_OWNERSHIP,
                &OwnershipLine::from(*status),
            );
        }
        p.digest = dif::encode(&p.frame, &mut p.bytes).map_err(|e| e.reason().to_owned())?;
        dif::decode_into_encoded(&p.bytes, &mut p.frame, &p.digest)
            .map_err(|e| e.reason().to_owned())?;
        Ok(())
    }

    /// Publishes the overlays again, keeping the base's own, when the followed flight's ownership
    /// line or the status of a special use area is not what the frame was made from.
    pub(crate) fn refresh(&mut self, s: &Surveillance) -> Result<(), String> {
        let p = &mut self.p;
        if p.published_ownership == surv::surveillance_ownership(s)
            && p.published_sua == surv::surveillance_sua_fingerprint(s)
        {
            return Ok(());
        }
        let kept: Vec<dif::Overlay> = p
            .frame
            .overlays
            .iter()
            .filter(|o| o.kind == dif::OVERLAY_BASE_OWNERSHIP)
            .copied()
            .collect();
        p.frame.overlays.clear();
        p.frame.overlay_points.clear();
        scope_overlays(p, s);
        for mut o in kept {
            o.first_point = u32::try_from(p.frame.overlay_points.len()).unwrap_or(u32::MAX);
            p.frame.overlays.push(o);
        }
        publish_overlays_done(p, s);
        p.digest = dif::encode(&p.frame, &mut p.bytes).map_err(|e| e.reason().to_owned())?;
        dif::decode_into_encoded(&p.bytes, &mut p.frame, &p.digest)
            .map_err(|e| e.reason().to_owned())?;
        Ok(())
    }

    /// The frame as the display has it.
    pub(crate) fn decoded(&self) -> &PresentationFrame {
        &self.p.frame
    }
}

fn set_text(clipped: &mut u64, out: &mut Text, text: &str) {
    if out.set(text) {
        *clipped += 1;
    }
}

// ---- tracks ----

/// The tracker's flags that are doubts of the interface: each is one of the tracker's own flags,
/// none is decided here.
fn tracker_doubt(flags: u16) -> u32 {
    use oa_track_core::{
        O_COAST, O_CODE_CONFLICT, O_IDENTITY_UNCONFIRMED, O_LOW_QUALITY, O_MOVE_UNCONFIRMED,
        O_RADARS_SPLIT, O_RADAR_DISAGREES, O_REACQUIRED, O_UNCERTAIN,
    };
    [
        (O_COAST, dif::DOUBT_COAST),
        (O_UNCERTAIN, dif::DOUBT_UNCERTAIN),
        (O_RADAR_DISAGREES, dif::DOUBT_RADAR_DISAGREES),
        (O_MOVE_UNCONFIRMED, dif::DOUBT_MOVE_UNCONFIRMED),
        (O_IDENTITY_UNCONFIRMED, dif::DOUBT_IDENTITY_UNCONFIRMED),
        (O_LOW_QUALITY, dif::DOUBT_LOW_QUALITY),
        (O_CODE_CONFLICT, dif::DOUBT_TWO_AIRCRAFT),
        (O_RADARS_SPLIT, dif::DOUBT_RADARS_SPLIT),
        (O_REACQUIRED, dif::DOUBT_REACQUIRED),
    ]
    .iter()
    .filter(|(flag, _)| flags & flag != 0)
    .fold(0, |doubt, (_, bit)| doubt | bit)
}

/// The scope's own target flags (`T_*`), which the interface's low 16 doubt bits are, bit for bit.
const SCOPE_BITS: u32 = 0xFFFF;

fn tracks(p: &mut Presentation, s: &Surveillance, input: &ScopeIn<'_>) {
    use oa_track_core::{NONE_I32, O_HAS_ALT, RADAR_KEY_BASE};
    let drawn = surv::surveillance_coast(s).is_some();
    let targets = surv::surveillance_published_targets(s);
    let policies = surv::surveillance_published_policies(s);
    // The held code of each track does not come from the scope: it is the tracker's.
    surv::surveillance_track_codes(s, input.time_ns, &mut p.codes);
    p.codes.sort_unstable_by_key(|c| c.key);
    p.clamped.clear();
    p.clamped.extend(surv::surveillance_clamped(s));
    // The raw picture (tracking failed) publishes the bare positions and none of the tracker's.
    let raw = surv::surveillance_raw_drawn(s);
    if raw {
        raw_tracks(p, targets, policies);
    }
    let tracker_tracks = if raw { 0 } else { usize::MAX };
    for (track, &flags) in input.tracks.iter().zip(input.flags).take(tracker_tracks) {
        let (beacon_code, beacon_state) = p
            .codes
            .binary_search_by_key(&track.address, |c| c.key)
            .ok()
            .and_then(|at| p.codes.get(at))
            .map_or((dif::NO_BEACON_CODE, dif::BEACON_NONE), |c| {
                use crate::plan_join::CodeState;
                match c.state {
                    CodeState::None => (dif::NO_BEACON_CODE, dif::BEACON_NONE),
                    CodeState::Current => (c.code, dif::BEACON_CURRENT),
                    CodeState::Stale => (c.code, dif::BEACON_STALE),
                    // Two sources at odds: no code is held as known.
                    CodeState::Conflict => (dif::NO_BEACON_CODE, dif::BEACON_CONFLICT),
                }
            });
        let mut doubt = tracker_doubt(flags);
        let mut scope = None;
        if drawn {
            // The scope's own target of the track, as it draws it, and its flags.
            if let Some(target) = targets.find(track.address) {
                doubt |= u32::from(target.flags) & SCOPE_BITS;
                let policy = policies
                    .binary_search_by_key(&track.address, |p| p.address)
                    .ok()
                    .and_then(|at| policies.get(at));
                let mut columns = scope_target(&mut p.frame.trail_points, &target, policy);
                if surv::ring_eligible(s, track.address) {
                    columns.ring = dif::RING_ELIGIBLE;
                }
                scope = Some(columns);
            }
        } else {
            doubt |= dif::DOUBT_SCOPE_BITS_NOT_PROVIDED;
        }
        if p.clamped.binary_search(&track.address).is_ok() {
            doubt |= dif::DOUBT_RCAP;
        }
        if surv::position_doubtful(s, track.address) {
            doubt |= dif::DOUBT_POSITION;
        }
        if surv::surveillance_control(s).is_suspended(track.address) {
            doubt |= dif::DOUBT_BLOCK_SUSPENDED;
        }
        let age_ms = input.time_ns.saturating_sub(track.newest_source_ns) / 1_000_000;
        let reported = flags & O_HAS_ALT != 0 && track.altitude_ft != NONE_I32;
        let velocity =
            oa_track_core::published_velocity_mmps(flags, track.east_mmps, track.north_mmps);
        p.frame.tracks.push(dif::TrackRecord {
            key: track.address,
            key_kind: if track.address >= RADAR_KEY_BASE {
                dif::KEY_RADAR_HANDLE
            } else {
                dif::KEY_ADDRESS
            },
            lat_e7: track.lat_e7,
            lon_e7: track.lon_e7,
            altitude_ft: if reported {
                track.altitude_ft
            } else {
                dif::NO_ALTITUDE
            },
            altitude_kind: if reported {
                dif::ALT_REPORTED
            } else {
                dif::ALT_UNKNOWN
            },
            // A track with no velocity report and too few reports to have measured one has no speed
            // to give (OA-TRK-453): not provided, never the filter's start value.
            east_mmps: velocity.0,
            north_mmps: velocity.1,
            vertical_rate_fpm: if reported {
                track.vertical_rate_fpm
            } else {
                dif::NOT_PROVIDED_I32
            },
            callsign: callsign_field(surv::current_callsign(s, track)),
            beacon_code,
            beacon_state,
            // The tracker keeps no per-track source set.
            source_mix: dif::SOURCE_MIX_NOT_PROVIDED,
            doubt,
            r95_mm: track.r95_mm,
            meas_age_ms: u32::try_from(age_ms).unwrap_or(dif::AGE_UNKNOWN),
            scope,
        });
    }
    // An aircraft the tracker has not confirmed is published as the first report the scope draws
    // for it: a position and a time, and nothing it does not hold.
    let confirmed = p.frame.tracks.len();
    let tracks_sorted = p.frame.tracks.is_sorted_by_key(|t| t.key);
    for (address, lat_e7, lon_e7, source_ns) in surv::surveillance_first_reports(s) {
        let confirmed_tracks = p.frame.tracks.get(..confirmed).unwrap_or(&[]);
        let known = if tracks_sorted {
            confirmed_tracks
                .binary_search_by_key(&address, |t| t.key)
                .is_ok()
        } else {
            confirmed_tracks.iter().any(|t| t.key == address)
        };
        if known {
            continue;
        }
        let age_ms = input.time_ns.saturating_sub(source_ns) / 1_000_000;
        p.frame.tracks.push(dif::TrackRecord {
            key: address,
            key_kind: if address >= RADAR_KEY_BASE {
                dif::KEY_RADAR_HANDLE
            } else {
                dif::KEY_ADDRESS
            },
            lat_e7,
            lon_e7,
            altitude_ft: dif::NO_ALTITUDE,
            altitude_kind: dif::ALT_UNKNOWN,
            east_mmps: dif::NOT_PROVIDED_I32,
            north_mmps: dif::NOT_PROVIDED_I32,
            vertical_rate_fpm: dif::NOT_PROVIDED_I32,
            callsign: [b' '; 8],
            beacon_code: dif::NO_BEACON_CODE,
            beacon_state: dif::BEACON_NONE,
            source_mix: dif::SOURCE_MIX_NOT_PROVIDED,
            doubt: dif::DOUBT_FIRST_REPORT,
            r95_mm: dif::R95_NOT_PROVIDED,
            meas_age_ms: u32::try_from(age_ms).unwrap_or(dif::AGE_UNKNOWN),
            scope: None,
        });
    }
}

/// The raw positions of a frame whose tracking failed, as tracks that state a position and the
/// columns of a bare symbol, and nothing else the engine does not hold.
fn raw_tracks(
    p: &mut Presentation,
    targets: surv::PublishedTargets<'_>,
    policies: &[oa_display::core::traffic::TrafficBlockPolicy],
) {
    use oa_track_core::RADAR_KEY_BASE;
    let room = p.frame.tracks.capacity();
    for target in targets.iter().take(room) {
        let policy = policies
            .binary_search_by_key(&target.addr, |p| p.address)
            .ok()
            .and_then(|at| policies.get(at));
        let scope = scope_target(&mut p.frame.trail_points, &target, policy);
        p.frame.tracks.push(dif::TrackRecord {
            key: target.addr,
            key_kind: if target.addr >= RADAR_KEY_BASE {
                dif::KEY_RADAR_HANDLE
            } else {
                dif::KEY_ADDRESS
            },
            lat_e7: target.lat_e7,
            lon_e7: target.lon_e7,
            altitude_ft: dif::NO_ALTITUDE,
            altitude_kind: dif::ALT_UNKNOWN,
            east_mmps: dif::NOT_PROVIDED_I32,
            north_mmps: dif::NOT_PROVIDED_I32,
            vertical_rate_fpm: dif::NOT_PROVIDED_I32,
            callsign: [b' '; 8],
            beacon_code: dif::NO_BEACON_CODE,
            beacon_state: dif::BEACON_NONE,
            source_mix: dif::SOURCE_MIX_NOT_PROVIDED,
            doubt: 0,
            r95_mm: dif::R95_NOT_PROVIDED,
            meas_age_ms: dif::AGE_UNKNOWN,
            scope: Some(scope),
        });
    }
}

/// What the scope draws of one track as the interface carries it: the columns of its target, its
/// history dots (put in `trail`, newest first) and the block policy the engine chose for it.
fn scope_target(
    trail: &mut Vec<dif::TrailPoint>,
    target: &oa_display::core::traffic::Target,
    policy: Option<&oa_display::core::traffic::TrafficBlockPolicy>,
) -> dif::ScopeTarget {
    use oa_display::core::traffic::{TrafficBlockDetail, TrafficGround};
    let first_trail = u32::try_from(trail.len()).unwrap_or(u32::MAX);
    let len = usize::from(target.trail_len).min(target.trail.len());
    trail.extend(
        target
            .trail
            .iter()
            .take(len)
            .map(|&(lat_e7, lon_e7)| dif::TrailPoint { lat_e7, lon_e7 }),
    );
    let mut scope = dif::ScopeTarget {
        alt_ft: target.alt_ft,
        ident_age_s: target.ident_age_s,
        r95_m_bits: target.r95_m.to_bits(),
        callsign: target.callsign,
        track_ddeg: target.track_ddeg,
        gs_dkt: target.gs_dkt,
        reacq_age_s: target.reacq_age_s,
        ident: target.ident,
        flags: target.flags,
        vrate_fpm: target.vrate_fpm,
        ident_state: target.ident_state,
        meas_age_s: target.meas_age_s,
        trail_len: u8::try_from(len).unwrap_or(u8::MAX),
        first_trail,
        ..dif::ScopeTarget::default()
    };
    if let Some(policy) = policy {
        scope.detail = match policy.detail {
            TrafficBlockDetail::Full => dif::DETAIL_FULL,
            TrafficBlockDetail::AltitudeOnly => dif::DETAIL_ALTITUDE_ONLY,
            TrafficBlockDetail::SymbolOnly => dif::DETAIL_SYMBOL_ONLY,
        };
        scope.ground = match policy.ground {
            TrafficGround::NotReported => dif::GROUND_NOT_REPORTED,
            TrafficGround::Airborne => dif::GROUND_AIRBORNE,
            TrafficGround::OnGround => dif::GROUND_ON,
            TrafficGround::Unknown => dif::GROUND_UNKNOWN,
        };
        scope.claims = policy.identity_claims;
        if let Some(callsign) = policy.flight_callsign {
            scope.held |= dif::HELD_CALLSIGN;
            scope.flight_callsign = callsign;
        }
        if let Some(feet) = policy.assigned_ft {
            scope.held |= dif::HELD_ASSIGNED;
            scope.assigned_ft = feet;
        }
        if let Some(feet) = policy.interim_ft {
            scope.held |= dif::HELD_INTERIM;
            scope.interim_ft = feet;
        }
        if let Some(owner) = policy.owner_unit {
            scope.held |= dif::HELD_OWNER;
            scope.owner = owner;
        }
        if policy.flight_plan_in_doubt {
            scope.held |= dif::HELD_PLAN_DOUBT;
        }
    }
    scope
}

/// A callsign as the interface carries it: eight bytes padded with spaces.
fn callsign_field(callsign: Option<[u8; 8]>) -> [u8; 8] {
    let mut out = [b' '; 8];
    for (dst, src) in out.iter_mut().zip(callsign.unwrap_or([0; 8])) {
        *dst = if (0x21..=0x7E).contains(&src) {
            src
        } else {
            b' '
        };
    }
    out
}

// ---- flights ----

/// How the plan of `view` is joined to a track, and the track's key: by the address the plan
/// states, by its assigned beacon code with the position check confirming it, or by the code
/// with the check not (yet) confirming it. None joined has no key.
fn join_of(rt: &RegionalRuntime, view: &crate::flight::SharedFlightView) -> (u8, u32) {
    use crate::plan_join::NO_SLOT;
    let Some(buffers) = rt.frame_buffers.as_ref() else {
        return (dif::JOIN_NONE, 0);
    };
    if view.address != 0 {
        let by_address = buffers
            .join
            .row(view.address)
            .is_some_and(|row| row.address_claims == 1 && row.by_address != NO_SLOT);
        if by_address {
            return (dif::JOIN_ADDRESS, view.address);
        }
    }
    match buffers
        .join
        .code_joins()
        .iter()
        .find(|join| join.gufi == view.gufi)
    {
        Some(join) => {
            let confirmed = buffers
                .confirm
                .find(join.key)
                .and_then(|(_, row)| row.judged)
                .is_some_and(|judged| judged.outcome.confirmed());
            let kind = if confirmed {
                dif::JOIN_CODE_CONFIRMED
            } else {
                dif::JOIN_CODE_UNCONFIRMED
            };
            (kind, join.key)
        }
        None => (dif::JOIN_NONE, 0),
    }
}

fn flights(p: &mut Presentation, rt: &RegionalRuntime, frame: &RegionalFrame) {
    let pointouts = surv::surveillance_pointouts(&rt.surveillance);
    for view in &frame.flight_data {
        let (assigned, interim) = super::conformance_levels(view);
        let (join, key) = join_of(rt, view);
        p.frame.flights.push(dif::FlightRecord {
            key,
            gufi: view.gufi.to_be_bytes(),
            callsign: callsign_field(Some(view.callsign)),
            join,
            plan_state: view.plan_state,
            assigned_ft: assigned.unwrap_or(dif::NO_ALTITUDE),
            interim_ft: interim.unwrap_or(dif::NO_ALTITUDE),
            departure: view.departure,
            destination: view.arrival,
            owner: super::stated_owner(view).unwrap_or([0; 8]),
            handoff_state: view.handoff_state,
            handoff_from: view.handoff_from,
            handoff_to: view.handoff_to,
            handoff_accepted_by: view.handoff_accepted_by,
            pointout: u8::from(
                view.address != 0 && pointouts.iter().any(|open| open.address == view.address),
            ),
            doubt: view.doubt,
        });
    }
}

/// The route of each flight as the engine holds it, and its estimate: the points of the stored
/// route revision of the flight and the estimate of its trajectory, each marked not provided when
/// the engine holds none.
fn routes(p: &mut Presentation, rt: &RegionalRuntime, frame: &RegionalFrame) {
    use oa_flight::trajectory::Availability;
    for view in &frame.flight_data {
        let key = crate::route::flight_key(view);
        let eta = frame
            .flights
            .iter()
            .find(|row| row.view.as_ref().is_some_and(|v| v.gufi == view.gufi))
            .and_then(|row| row.trajectory.as_deref())
            .map(|trajectory| trajectory.eta);
        let revision = rt.routes.revisions.iter().find(|r| r.evidence.key == key);
        if revision.is_none() && eta.is_none() {
            continue;
        }
        let mut record = dif::RouteRecord {
            key: view.address,
            gufi: view.gufi.to_be_bytes(),
            first_point: u32::try_from(p.frame.route_points.len()).unwrap_or(u32::MAX),
            ..dif::RouteRecord::default()
        };
        if let Some(eta) = eta {
            record.eta_state = match eta.available {
                Availability::Available => dif::ETA_STATED,
                Availability::Degraded => dif::ETA_DEGRADED,
                Availability::Unavailable => dif::ETA_NOT_PROVIDED,
            };
            if record.eta_state != dif::ETA_NOT_PROVIDED {
                record.eta_ns = eta.eta_ms.saturating_mul(1_000_000);
                let fix = eta.fix.ident;
                for (dst, src) in record
                    .eta_fix
                    .iter_mut()
                    .zip(fix.bytes.iter().take(usize::from(fix.len)))
                {
                    *dst = *src;
                }
            }
        }
        if let Some(revision) = revision {
            let route = &revision.converted;
            let total = usize::from(route.len);
            record.total_points = route.len;
            let room = p
                .frame
                .route_points
                .capacity()
                .saturating_sub(p.frame.route_points.len());
            for at in 0..total.min(room) {
                let (Some(&lat_e7), Some(&lon_e7), Some(label)) = (
                    route.lat_e7.get(at),
                    route.lon_e7.get(at),
                    route.ident.get(at),
                ) else {
                    break;
                };
                let mut ident = [0u8; 8];
                for (dst, src) in ident
                    .iter_mut()
                    .zip(label.bytes.iter().take(usize::from(label.len)))
                {
                    *dst = *src;
                }
                p.frame.route_points.push(dif::RoutePoint {
                    lat_e7,
                    lon_e7,
                    ident,
                });
                record.point_count += 1;
            }
        }
        p.frame.routes.push(record);
    }
}

// ---- alerts ----

/// An alert record with the fields every net sets.
fn alert(net: u8, key_a: u32, key_b: u32, start_ns: i64) -> dif::AlertRecord {
    dif::AlertRecord {
        net,
        key_a,
        key_b,
        start_ns,
        ack: dif::ACK_UNACKNOWLEDGED,
        flags: dif::FLAG_REQUIRED,
        margin: dif::NO_MARGIN,
        ..dif::AlertRecord::default()
    }
}

fn ack_of(state: oa_display::core::traffic::AlertState) -> u8 {
    use oa_display::core::traffic::AlertState;
    match state {
        AlertState::Acknowledged => dif::ACK_ACKNOWLEDGED,
        _ => dif::ACK_UNACKNOWLEDGED,
    }
}

/// The aircraft an alert marks, from the block marks the scope is drawn with: the address when
/// the aircraft's entry carries the mark `pick` reads, else 0.
fn marked(
    marks: &crate::block_marks::SceneMarks,
    address: u32,
    pick: fn(&oa_display::core::traffic::BlockAlertMark) -> oa_display::core::traffic::AlertState,
) -> (u32, u8) {
    use oa_display::core::traffic::AlertState;
    marks
        .alerts
        .binary_search_by_key(&address, |entry| entry.address)
        .ok()
        .and_then(|at| marks.alerts.get(at))
        .map(pick)
        .filter(|state| *state != AlertState::None)
        .map_or((0, dif::ACK_UNACKNOWLEDGED), |state| {
            (address, ack_of(state))
        })
}

/// Time to loss for the list key, tenths of a second: the most urgent prediction of the alert.
fn ttl_tenths(alert: &oa_ca::Alert) -> i32 {
    let ttl = alert.ttl_first_s.min(alert.ttl_peak_s);
    if ttl.is_nan() {
        dif::NO_MARGIN
    } else {
        (ttl.max(0.0) * 10.0).round() as i32
    }
}

fn alerts(
    p: &mut Presentation,
    rt: &mut RegionalRuntime,
    frame: &RegionalFrame,
    input: &ScopeIn<'_>,
) {
    let now = input.time_ns;
    scope_alerts_before_other_nets(p, &mut rt.surveillance, input);
    let first = p.frame.alerts.len();
    for row in &frame.final_monitor.alerts {
        let id = row.pair_id;
        let mut a = alert(dif::NET_FINAL_MONITOR, row.address, id.first_runway_id, 0);
        a.start_ns = p
            .starts
            .start(a.net, a.key_a, a.key_b, id.second_runway_id, now);
        a.key_c = id.second_runway_id;
        a.grade = match row.severity {
            oa_runway::final_monitor::FinalSeverity::Caution => 2,
            oa_runway::final_monitor::FinalSeverity::Warning => 3,
        };
        a.mark_a = row.address;
        a.margin = i32::try_from(row.seconds_to_entry_milli / 100).unwrap_or(dif::NO_MARGIN);
        let names = [
            id.first_end_name.as_slice(),
            b"/".as_slice(),
            id.second_end_name.as_slice(),
        ]
        .concat();
        let name = String::from_utf8_lossy(&names);
        set_text(&mut p.clipped_texts, &mut a.text, name.trim_matches('\0'));
        p.frame.alerts.push(a);
    }
    // The final monitor orders its alerts by the time left to the entry.
    sort_net(p, first, |a| (a.margin, a.key_a));
    let first = p.frame.alerts.len();
    if let Some(mci) = rt.mci.as_deref() {
        for row in &mci.frame().alerts {
            let mut a = alert(dif::NET_MODE_C_INTRUDER, row.controlled, row.untracked, 0);
            a.start_ns = p.starts.start(a.net, a.key_a, a.key_b, 0, now);
            a.mark_a = row.controlled;
            a.mark_b = row.untracked;
            a.margin = row.h_miss_m.round() as i32;
            // The controller's suppression of the alert acknowledges it (JO 7110.65BB 5-14-6c.3).
            if surv::surveillance_mci_suppressed(
                &rt.surveillance,
                row.controlled,
                row.untracked,
                now,
            ) {
                a.ack = dif::ACK_SUPPRESSED;
            }
            p.frame.alerts.push(a);
        }
    }
    sort_net(p, first, |a| (0, a.key_a));
    scope_alerts_after_other_nets(p, &rt.surveillance, input);
    let first = p.frame.alerts.len();
    if let Some(wake) = rt.wake.as_deref() {
        for cue in &wake.frame().cues {
            use oa_display::core::wake_cue::CueState;
            let grade = match cue.state {
                CueState::Normal => continue,
                CueState::Caution => 2,
                CueState::Alert => 3,
            };
            let mut a = alert(dif::NET_WAKE_CUE, cue.follower, cue.leader, 0);
            a.start_ns = p.starts.start(a.net, a.key_a, a.key_b, 0, now);
            a.grade = grade;
            a.mark_a = cue.follower;
            a.mark_b = cue.leader;
            a.margin = (cue.gap_m - cue.required_m).round() as i32;
            p.frame.alerts.push(a);
        }
    }
    sort_net(p, first, |a| (0, a.key_a));
    let first = p.frame.alerts.len();
    if let Some(crda) = rt.crda.as_deref() {
        for ghost in &crda.frame().ghosts {
            let mut a = alert(
                dif::NET_CONVERGING_RUNWAY,
                ghost.address,
                u32::from(ghost.pair),
                0,
            );
            a.start_ns = p.starts.start(a.net, a.key_a, a.key_b, 0, now);
            a.mark_a = ghost.address;
            p.frame.alerts.push(a);
        }
    }
    sort_net(p, first, |a| (0, a.key_a));
    probe_alerts(p, frame, now);
    emergency_alerts(p, &mut rt.surveillance, input);
    rank_alerts(p);
}

/// One emergency alert to be listed: a track whose emergency state is not none, or a marked
/// emergency that is on no track of the frame.
// A7.2: cold struct, size guard waived; one per emergency of a frame.
#[derive(Clone, Copy)]
struct EmergencyRow {
    /// The track's key, or [`dif::EMERGENCY_UNATTACHED_KEY`] with the mark's number.
    key: u32,
    state: EmergencyState,
    /// The emergency the held code alone states, for the words.
    held: Emergency,
    /// [`ROW_ACKNOWLEDGED`] and [`ROW_MARKED`].
    flags: u8,
}

const ROW_ACKNOWLEDGED: u8 = 1;
/// The row is the mark's own: it says who marked it.
const ROW_MARKED: u8 = 2;

fn row_flags(acknowledged: bool, marked: bool) -> u8 {
    (u8::from(acknowledged) * ROW_ACKNOWLEDGED) | (u8::from(marked) * ROW_MARKED)
}

// One row is reserved for every track the session can hold: a mark's words are read from the mark.
const _: () = assert!(core::mem::size_of::<EmergencyRow>() == 8);

/// The emergency-code alerts, one for each confirmed track whose held Mode 3/A code states an
/// emergency (7400, 7500, 7600, 7700) or whose ADS-B emergency status does, in address order
/// (OA-CA-086). The raw picture has no tracker to hold a code and states none. The status is the
/// newest the aircraft's transponder sent through an `EmergencyStatus` input event, while it is
/// recent (`surveillance_adsb_emergency`); the two sources are combined by
/// `oa_track_core::emergency::combine`.
fn emergency_alerts(p: &mut Presentation, s: &mut Surveillance, input: &ScopeIn<'_>) {
    let raw = surv::surveillance_raw_drawn(s);
    if raw && surv::surveillance_emergency_marks(s).is_empty() {
        return;
    }
    p.emergencies.clear();
    for track in input.tracks.iter().filter(|_| !raw) {
        let code_or_status = surv::surveillance_emergency_of(s, track.address, input.time_ns);
        let (held_code, status) =
            surv::surveillance_emergency_parts(s, track.address, input.time_ns);
        let mark = surv::surveillance_emergency_marks(s).on(track.address);
        let marked = mark.is_some();
        let Some((state, held, acknowledged)) =
            emergency_alerts::standing(code_or_status, mark.is_some(), |code| {
                surv::surveillance_emergency_acknowledged(s, track.address, code)
            })
        else {
            continue;
        };
        p.emergencies.push(EmergencyRow {
            key: track.address,
            state,
            held,
            flags: row_flags(acknowledged, marked),
        });
        // A mark absorbs no radio failure or lost link: its own alert stays beside the mark's.
        let unheard = emergency_alerts::unheard(held_code, status)
            .filter(|_| mark.is_some() && state.kind == Emergency::General);
        if let Some((state, held)) = unheard {
            let acknowledged =
                surv::surveillance_emergency_acknowledged(s, track.address, state.kind.code());
            p.emergencies.push(EmergencyRow {
                key: track.address,
                state,
                held,
                flags: row_flags(acknowledged, false),
            });
        }
    }
    // A mark on no track is still an emergency, listed with its number for its key (OA-CA-097).
    for mark in surv::surveillance_emergency_marks(s).rows() {
        let on_scope = !raw
            && mark
                .on
                .is_some_and(|k| input.tracks.iter().any(|t| t.address == k));
        if on_scope {
            continue;
        }
        if let Some(state) = with_stated(None, true) {
            p.emergencies.push(EmergencyRow {
                key: dif::EMERGENCY_UNATTACHED_KEY | mark.id,
                state,
                held: Emergency::None,
                flags: row_flags(true, true),
            });
        }
        // The radio failure or lost link last heard from it stays, as last known.
        let code = emergency_of_code(mark.unheard);
        if let Some((state, held)) = emergency_alerts::unheard(code, Emergency::None) {
            p.emergencies.push(EmergencyRow {
                key: dif::EMERGENCY_UNATTACHED_KEY | mark.id,
                state,
                held,
                flags: row_flags(true, false),
            });
        }
    }
    if p.emergencies.is_empty() {
        return;
    }
    let (names, marks) = surv::surveillance_ca_names_and_marks(s, input.tracks);
    emergency_rows(p, names, marks, input.time_ns);
}

/// The alerts of `p.emergencies`, appended to the frame in key order. One a controller has
/// acknowledged is listed acknowledged: its sound stops and the alert and its words stay.
fn emergency_rows(
    p: &mut Presentation,
    names: &surv::CaNames,
    marks: &crate::emergency_marks::EmergencyTable,
    now: i64,
) {
    let first = p.frame.alerts.len();
    let mut rows = std::mem::take(&mut p.emergencies);
    for &EmergencyRow {
        key,
        state,
        held,
        flags,
    } in &rows
    {
        let code = u32::from(state.kind.code());
        let mut a = alert(dif::NET_EMERGENCY_CODE, key, code, 0);
        a.start_ns = p.starts.start(a.net, a.key_a, a.key_b, 0, now);
        let unattached = key & dif::EMERGENCY_UNATTACHED_KEY != 0;
        a.mark_a = if unattached { 0 } else { key };
        a.state = emergency_alerts::alert_sources(state);
        if flags & ROW_ACKNOWLEDGED != 0 {
            a.ack = dif::ACK_ACKNOWLEDGED;
        }
        let mut row = Text::EMPTY;
        let mut number = Text::EMPTY;
        let held_who;
        let mark = if unattached {
            marks.get(key & !dif::EMERGENCY_UNATTACHED_KEY)
        } else {
            marks.on(key)
        };
        let callsign = mark.map_or([0; 8], |m| m.callsign);
        let who = if unattached && callsign == [0; 8] {
            // No callsign and no track: the mark's number names it.
            if write!(number, "E{}", key & !dif::EMERGENCY_UNATTACHED_KEY).is_err() {
                p.clipped_texts += 1;
            }
            number.as_str()
        } else {
            held_who = if unattached {
                oa_display::core::alert_markers::identity_label(&callsign, 0)
            } else {
                surv::ca_identity_label(names, key)
            };
            oa_display::core::text::text_str(&held_who)
        };
        let position = mark
            .filter(|_| flags & ROW_MARKED != 0)
            .and_then(|m| emergency_alerts::stated_position(state, held, &m.marked_by));
        let written = match position {
            Some(by) => write!(row, "{who} {} {by}", emergency_alerts::STATED_WORDS),
            None => write!(row, "{who} {}", emergency_alerts::alert_words(state, held)),
        };
        if written.is_err() {
            p.clipped_texts += 1;
        }
        a.msg = p.messages.number(row.as_str());
        a.text = row;
        p.frame.alerts.push(a);
    }
    rows.clear();
    p.emergencies = rows;
    sort_net(p, first, |a| (0, a.key_a));
}

/// Section 13: the marked emergencies with their details, in the order of their numbers.
fn emergency_records(p: &mut Presentation, rt: &RegionalRuntime, frame: &RegionalFrame) {
    let marks = surv::surveillance_emergency_marks(&rt.surveillance);
    let withheld = frame.surveillance.surveillance_withheld;
    let selected = frame.controller_selected_address.filter(|a| *a != 0);
    for mark in marks.rows() {
        let on = mark.on;
        // The alert is under the track's key only where the frame shows the track.
        let shown = on.filter(|k| frame.surveillance.tracks.iter().any(|t| t.address == *k));
        let is_selected = selected.is_some_and(|address| {
            on == Some(address)
                || frame
                    .flight_data
                    .iter()
                    .any(|v| v.address == address && Some(v.gufi) == mark.flight)
        });
        // The first pass still due, and how many more.
        let mut due = marks.due().filter(|p| p.mark == mark.id);
        let voice = due.next();
        let more = u8::try_from(due.count()).unwrap_or(u8::MAX);
        let flags = [
            (mark.flight.is_some(), dif::EMERGENCY_OF_FLIGHT),
            (on.is_some(), dif::EMERGENCY_ON_TRACK),
            (mark.position.known(), dif::EMERGENCY_HAS_POSITION),
            (withheld, dif::EMERGENCY_WITHHELD),
            (is_selected, dif::EMERGENCY_SELECTED),
            (mark.was.is_some(), dif::EMERGENCY_LABEL_CHANGED),
            (voice.is_some(), dif::EMERGENCY_VOICE_DUE),
            (
                mark.first && mark.found_ns.is_some(),
                dif::EMERGENCY_FIRST_TRACK,
            ),
            (
                on.is_none() && mark.waits && mark.found_ns.is_none(),
                dif::EMERGENCY_WAITS,
            ),
        ]
        .iter()
        .filter(|(set, _)| *set)
        .fold(0, |bits, (_, bit)| bits | bit);
        let unstated = dif::EmergencyText {
            at_ns: i64::MIN,
            ..dif::EmergencyText::default()
        };
        let text = |stated: Option<Stated<DetailText>>| {
            stated.map_or(unstated, |s| dif::EmergencyText {
                at_ns: s.at_ns,
                by: s.by,
                text: Text::from_str_clipped(s.value.as_str()).0,
            })
        };
        let number = |stated: Option<Stated<u32>>| {
            stated.map_or(
                dif::EmergencyNumber {
                    value: dif::NOT_OBTAINED,
                    at_ns: i64::MIN,
                    by: [0; 8],
                },
                |s| dif::EmergencyNumber {
                    value: s.value,
                    at_ns: s.at_ns,
                    by: s.by,
                },
            )
        };
        let aircraft_type = mark.aircraft_type.map_or_else(
            || {
                let held = mark
                    .flight
                    .and_then(|gufi| crate::flight::flight_aircraft_type(&rt.flights, gufi));
                held.map_or(unstated, |code| dif::EmergencyText {
                    text: Text::from_str_clipped(crate::emergency_marks::name_text(&code)).0,
                    ..unstated
                })
            },
            |s| dif::EmergencyText {
                at_ns: s.at_ns,
                by: s.by,
                text: Text::from_str_clipped(s.value.as_str()).0,
            },
        );
        p.frame.emergencies.push(dif::EmergencyRecord {
            id: mark.id,
            flags,
            // Off a track, the one it may be.
            key: on.or(mark.may_be).unwrap_or(0),
            alert_key: shown.unwrap_or(dif::EMERGENCY_UNATTACHED_KEY | mark.id),
            gufi: mark.flight.map_or([0; 16], u128::to_be_bytes),
            callsign: mark.callsign,
            marked_by: mark.marked_by,
            marked_ns: mark.marked_ns,
            lat_e7: mark.position.lat_e7,
            lon_e7: mark.position.lon_e7,
            position_ns: mark.position.at_ns,
            alt_ft: mark.position.alt_ft,
            was: mark.was.unwrap_or([0; 8]),
            found_ns: mark.found_ns.unwrap_or(i64::MIN),
            possible: if on.is_some() { 0 } else { mark.possible },
            to: voice.map_or([0; 8], |p| p.to),
            pass: voice.map_or([0; 8], |p| p.callsign),
            more_passes: more,
            plans: mark.plans,
            aircraft_type,
            nature: text(mark.nature),
            wishes: text(mark.wishes),
            fuel_minutes: number(mark.fuel),
            persons: number(mark.persons),
        });
    }
}

/// What a controller is told of a marked emergency in the status lines: a flight handed to another
/// facility, which the link does not give the mark or the details, so that the sending position
/// and controller pass them by voice (OA-CA-099); and a changed or dropped label, so that the
/// aircraft is checked; and a mark off its track, several of those in one line (OA-CA-097).
fn emergency_statuses(p: &mut Presentation, rt: &RegionalRuntime) {
    let marks = surv::surveillance_emergency_marks(&rt.surveillance);
    let mut off = String::new();
    let together = marks.write_off_tracks(&mut off);
    if let Some(first) = together {
        let subject = u8::try_from(first).unwrap_or(u8::MAX);
        push_status(
            p,
            dif::STATUS_EMERGENCY_CHECK,
            subject,
            dif::FLAG_REQUIRED,
            &off,
        );
    }
    for pass in marks.due() {
        let subject = u8::try_from(pass.mark).unwrap_or(u8::MAX);
        let controller = crate::commands::UNITS
            .iter()
            .position(|u| *u == pass.sender)
            .and_then(|at| u32::try_from(at + 1).ok())
            .and_then(|unit| regional_signin_holder(rt, unit));
        let holder = controller.unwrap_or([0; 8]);
        let (space, holder) = match name_text(&holder) {
            "" => ("", ""),
            name => (" ", name),
        };
        let callsign = match name_text(&pass.callsign) {
            "" => "NO CALLSIGN",
            name => name,
        };
        let full = if marks.is_unheld(pass) {
            " (PASS LIST FULL)"
        } else {
            ""
        };
        let mut text = Text::EMPTY;
        if write!(
            text,
            "EMERGENCY E{} {callsign} NOT SENT TO {}: {}{space}{holder} PASS IT BY VOICE{full}",
            pass.mark,
            name_text(&pass.to),
            name_text(&pass.sender),
        )
        .is_err()
        {
            p.clipped_texts += 1;
        }
        push_status(
            p,
            dif::STATUS_EMERGENCY_NOT_PASSED,
            subject,
            dif::FLAG_REQUIRED,
            text.as_str(),
        );
    }
    for mark in marks.rows() {
        let subject = u8::try_from(mark.id).unwrap_or(u8::MAX);
        let mut notice = Text::EMPTY;
        // A change of label that was still up is said on its own line, off with the others or
        // not.
        let grouped = together.is_some() && mark.off_ns.is_some() && mark.was.is_none();
        if !grouped && mark.write_notice(&mut notice) {
            push_status(
                p,
                dif::STATUS_EMERGENCY_CHECK,
                subject,
                dif::FLAG_REQUIRED,
                notice.as_str(),
            );
        }
    }
}

/// The alerts of the conflict alert and terrain nets: the first the scope has. The marks the scope
/// puts on the blocks are made first, as the alerts name the aircraft they mark from them.
fn scope_alerts_before_other_nets(p: &mut Presentation, s: &mut Surveillance, input: &ScopeIn<'_>) {
    // The aircraft each alert marks: the scene marks the scope build makes, from the same inputs.
    crate::block_marks::scene_marks_into(
        &mut p.marks,
        input.ca_open,
        input
            .msaw
            .into_iter()
            .flat_map(|m| m.open.iter().map(|alert| alert.addr)),
        surv::surveillance_altitude_marks(s),
        &[],
        None,
    );
    ca_alerts(p, s, input);
    terrain_alerts(p, s, input);
}

/// The level bust and route conformance alerts, which the scope marks on the blocks.
fn scope_alerts_after_other_nets(p: &mut Presentation, _s: &Surveillance, input: &ScopeIn<'_>) {
    let now = input.time_ns;
    let marks = std::mem::take(&mut p.marks.alerts);
    for entry in &marks {
        if entry.altitude != oa_display::core::traffic::AlertState::None {
            let mut a = alert(dif::NET_LEVEL_BUST, entry.address, 0, 0);
            a.start_ns = p.starts.start(a.net, a.key_a, 0, 0, now);
            a.ack = ack_of(entry.altitude);
            a.mark_a = entry.address;
            p.frame.alerts.push(a);
        }
    }
    for entry in &marks {
        if entry.route != oa_display::core::traffic::AlertState::None {
            let mut a = alert(dif::NET_ROUTE_CONFORMANCE, entry.address, 0, 0);
            a.start_ns = p.starts.start(a.net, a.key_a, 0, 0, now);
            a.ack = ack_of(entry.route);
            a.mark_a = entry.address;
            p.frame.alerts.push(a);
        }
    }
    p.marks.alerts = marks;
}

/// The rank of an alert is its place among the alerts of its own net. The engine imposes no order
/// across nets.
fn rank_alerts(p: &mut Presentation) {
    let mut next = [0u16; 16];
    for a in &mut p.frame.alerts {
        if let Some(n) = next.get_mut(usize::from(a.net)) {
            a.rank = *n;
            *n = n.saturating_add(1);
        }
    }
}

/// Sorts the alerts from `first` on, the records of one net, by `key` (a stable sort).
fn sort_net(p: &mut Presentation, first: usize, key: impl Fn(&dif::AlertRecord) -> (i32, u32)) {
    if let Some(slice) = p.frame.alerts.get_mut(first..) {
        slice.sort_by_key(|a| key(a));
    }
}

/// Conflict alerts, in the order of the engine's list: grade, sooner time to loss, longer open. A
/// pair that ties with the one before it in all three is marked, so that a display that cannot draw
/// a pair may list it first among the pairs it ties with and the order is otherwise the engine's.
/// The row of a pair is the engine's text; what a display could not draw of it is the display's to
/// add.
fn ca_alerts(p: &mut Presentation, s: &mut Surveillance, input: &ScopeIn<'_>) {
    surv::surveillance_ca_pairs_into(s, input.ca_open, &mut p.pairs);
    if p.pairs.is_empty() {
        return;
    }
    let names = surv::surveillance_ca_names(s, input.tracks);
    let mut before: Option<&oa_ca::Alert> = None;
    for (alert_row, state) in &p.pairs {
        let mut a = alert(
            dif::NET_CONFLICT_ALERT,
            alert_row.addr_a,
            alert_row.addr_b,
            alert_row.start_ns,
        );
        a.grade = oa_ca::grade::grade_now(alert_row).rank();
        a.margin = ttl_tenths(alert_row);
        a.doubt = u8::from(surv::ca_doubt(alert_row.flags));
        a.tie = u8::from(before.is_some_and(|b| {
            oa_ca::grade::list_order_cmp(b, alert_row) == core::cmp::Ordering::Equal
        }));
        before = Some(alert_row);
        if *state == CaPairState::Suppressed {
            a.ack = dif::ACK_SUPPRESSED;
        } else {
            let (mark_a, ack_a) = marked(&p.marks, alert_row.addr_a, |e| e.conflict);
            let (mark_b, _) = marked(&p.marks, alert_row.addr_b, |e| e.conflict);
            a.mark_a = mark_a;
            a.mark_b = mark_b;
            a.ack = ack_a;
        }
        let mut row = Text::EMPTY;
        if surv::ca_list_row_into(&mut row, alert_row, *state, names).is_err() {
            p.clipped_texts += 1;
        }
        // The row is the engine's own text for the alert; it is no message of the table.
        a.msg = p.messages.number(row.as_str());
        a.text = row;
        p.frame.alerts.push(a);
    }
}

/// Terrain alerts, in the order of the terrain list: warnings and protection losses before
/// cautions, then the sooner time to impact, the longer open and the lower address. Where a marker
/// stands is the display's to say and is no key of the order.
fn terrain_alerts(p: &mut Presentation, s: &mut Surveillance, input: &ScopeIn<'_>) {
    let Some(msaw) = input.msaw else {
        return;
    };
    surv::surveillance_terrain_rows(msaw, &mut p.terrain);
    if p.terrain.is_empty() {
        return;
    }
    let names = surv::surveillance_ca_names(s, input.tracks);
    for entry in &p.terrain {
        let Some(open) = msaw.open.iter().find(|open| open.addr == entry.address) else {
            continue;
        };
        let mut a = alert(dif::NET_TERRAIN, open.addr, 0, open.start_ns);
        // Caution is the second grade of the interface, warning the third; a protection that was
        // lost keeps the grade it peaked at.
        a.grade = match open.peak {
            oa_msaw::Grade::Caution => 2,
            oa_msaw::Grade::Warning => 3,
        };
        a.state = match entry.state {
            oa_display::core::alert_markers::MarkerState::Caution => dif::MARK_CAUTION,
            oa_display::core::alert_markers::MarkerState::Warning => dif::MARK_WARNING,
            oa_display::core::alert_markers::MarkerState::ProtectionLost => {
                dif::MARK_PROTECTION_LOST
            }
        };
        a.doubt = u8::from(entry.doubt);
        let (mark, ack) = marked(&p.marks, open.addr, |e| e.terrain);
        a.mark_a = mark;
        a.ack = ack;

        a.margin = open.worst_margin_ft.round() as i32;
        let mut row = Text::EMPTY;
        if surv::msaw_list_row_into(&mut row, entry, names).is_err() {
            p.clipped_texts += 1;
        }
        a.msg = p.messages.number(row.as_str());
        a.text = row;
        p.frame.alerts.push(a);
    }
    // An inhibit of the aircraft's terrain warning is the controller's act on it and counts as
    // acknowledging it (OA-CA-062): the alert stays listed until it closes, and is silent.
    for a in p
        .frame
        .alerts
        .iter_mut()
        .filter(|a| a.net == dif::NET_TERRAIN)
    {
        if surv::surveillance_aircraft_inhibited(s, a.key_a) {
            a.ack = dif::ACK_ACKNOWLEDGED;
        }
    }
}

/// Conflict probe and special use airspace alerts of the last probe cycle: the predicted losses of
/// separation and the predicted entries into a volume, each with the time left, soonest first.
fn probe_alerts(p: &mut Presentation, frame: &RegionalFrame, now: i64) {
    use crate::probe_cycle::{AlertStatus, ProbeTarget};
    let Some(cycle) = frame.conflict_probe.as_ref() else {
        return;
    };
    let first = p.frame.alerts.len();
    for aircraft in &cycle.aircraft {
        for row in &aircraft.alerts {
            if !matches!(
                row.status,
                AlertStatus::Predicted | AlertStatus::ScheduleUnknown
            ) {
                continue;
            }
            let own = aircraft.key.aircraft_address;
            let (net, other, text) = match &row.target {
                ProbeTarget::Aircraft(other) => {
                    (dif::NET_CONFLICT_PROBE, other.aircraft_address, "")
                }
                ProbeTarget::Airspace { index, designation } => (
                    dif::NET_SPECIAL_USE_AIRSPACE,
                    u32::from(*index),
                    designation.as_str(),
                ),
                ProbeTarget::DeferredPairs { .. } => continue,
            };
            let mut a = alert(net, own, other, 0);
            a.start_ns = p.starts.start(net, own, other, 0, now);
            a.mark_a = own;
            if net == dif::NET_CONFLICT_PROBE {
                a.mark_b = other;
                // A planning aid: its results are listed, not alarmed (OA-DIF-014).
                a.flags &= !dif::FLAG_REQUIRED;
            }
            a.margin = row
                .time_to_loss_ms
                .and_then(|ms| i32::try_from(ms / 100).ok())
                .unwrap_or(dif::NO_MARGIN);
            set_text(&mut p.clipped_texts, &mut a.text, text);
            p.frame.alerts.push(a);
        }
    }
    // Each net's alerts are in order of the time left, the ones with none last.
    if let Some(slice) = p.frame.alerts.get_mut(first..) {
        slice.sort_by_key(|a| {
            (
                a.net,
                if a.margin == dif::NO_MARGIN {
                    i32::MAX
                } else {
                    a.margin
                },
                a.key_a,
                a.key_b,
            )
        });
    }
}

// ---- status ----

fn push_status(p: &mut Presentation, kind: u8, subject: u8, flags: u8, text: &str) {
    let mut record = dif::StatusRecord {
        rank: u16::try_from(p.frame.statuses.len()).unwrap_or(u16::MAX),
        kind,
        subject,
        flags,
        msg: p.messages.number(text),
        next_step: next_step(text),
        ..dif::StatusRecord::default()
    };
    set_text(&mut p.clipped_texts, &mut record.text, text);
    p.frame.statuses.push(record);
}

/// The interface's status kind of a banner line, or `None` for a line only a drawn picture has.
fn status_kind(kind: BannerKind) -> Option<(u8, u8)> {
    use oa_safety::net::net_index;
    Some(match kind {
        BannerKind::Frozen => (dif::STATUS_FROZEN, 0),
        BannerKind::TimeInconsistent => (dif::STATUS_TIME_INCONSISTENT, 0),
        BannerKind::Record => (dif::STATUS_RECORD_INCOMPLETE, 0),
        BannerKind::Net(net) => (
            dif::STATUS_NET,
            u8::try_from(net_index(net)).unwrap_or(u8::MAX),
        ),
        BannerKind::NetAlso(net) => (
            dif::STATUS_NET_ALSO,
            u8::try_from(net_index(net)).unwrap_or(u8::MAX),
        ),
        BannerKind::ProbeDegraded => (dif::STATUS_PROBE_DEGRADED, 0),
        BannerKind::ProbeSua => (dif::STATUS_PROBE_SUA, 0),
        BannerKind::Feed(at) => (dif::STATUS_FEED, at),
        BannerKind::InhibitionAreas => return None,
        BannerKind::Layout => return None,
    })
}

/// The place in `feeds` of the flight feed while it is lost: it reported itself down, was silent
/// past its limit, or is disconnected (JO 7110.65 para 13-1-16, loss of flight data). A slow feed,
/// one that never sent a message and one that sent a bad message are not a loss.
fn flight_data_lost(feeds: &[oa_display::core::safety::FeedStatus]) -> Option<u8> {
    use oa_display::core::safety::FeedState;
    let at = feeds.iter().position(|feed| feed.name == FLIGHT_FEED)?;
    matches!(
        feeds.get(at)?.state,
        FeedState::Lost { .. } | FeedState::LostAgeOverflow | FeedState::Disconnected
    )
    .then(|| u8::try_from(at).unwrap_or(u8::MAX))
}

/// What a lost link's status ends with: the order's own recognition (JO 7110.65BB 13-1-15, "continue
/// use of EDST with appropriate recognition that alert data may be affected") and the step.
const LINK_LOST_TAIL: &str = " - ALERT DATA MAY BE AFFECTED - REPORT TO TECHNICIAN";

/// The flight feed's name in the session's feed list.
const FLIGHT_FEED: [u8; oa_display::core::safety::FEED_NAME_BYTES] = *b"FLIGHT\0\0";

/// The facts about the host the log gave, as statuses of kind 24, while each stands (OA-REG-109 to
/// OA-REG-111). Nothing is written, and nothing allocated, in a frame with none.
fn host_statuses(p: &mut Presentation, rt: &mut RegionalRuntime, time_ns: i64) {
    if !rt.host_faults.any() {
        return;
    }
    for (subject, text) in rt.host_faults.standing(time_ns).into_iter().flatten() {
        push_status(
            p,
            dif::STATUS_HOST_FAULT,
            subject,
            dif::FLAG_REQUIRED,
            &text,
        );
    }
}

/// The word TRAINING as a status of kind 26 in every frame of a training session (OA-REG-126,
/// OA-TRN-004). A live session writes nothing, so its frames are the bytes they always were.
fn training_status(p: &mut Presentation, rt: &RegionalRuntime) {
    if rt.session.mode().is_training() {
        push_status(
            p,
            dif::STATUS_TRAINING,
            0,
            dif::FLAG_REQUIRED,
            crate::training::TRAINING_TEXT,
        );
    }
}

/// Each neighbour whose link is lost, a feed of another kind (JO 7110.65BB 13-1-15). Not a banner
/// line: the reference display says it on the track-loss row.
fn link_statuses(p: &mut Presentation, s: &Surveillance, required: u8) {
    for (at, name) in surv::surveillance_lost_links(s).iter().enumerate() {
        let text = format!(
            "LINK {} LOST{LINK_LOST_TAIL}",
            String::from_utf8_lossy(name)
        );
        let subject = u8::try_from(at).unwrap_or(u8::MAX);
        push_status(p, dif::STATUS_LINK_LOST, subject, required, &text);
    }
}

/// What the engine has shed of the non-safety work, as a status of kind 25 while it is shed
/// (OA-REG-120, OA-DIF-049). Nothing is written, and nothing allocated, in a frame that sheds none.
fn shed_statuses(p: &mut Presentation, rt: &RegionalRuntime) {
    let Some((subject, text)) = surv::surveillance_work_ref(&rt.surveillance).status() else {
        return;
    };
    push_status(p, dif::STATUS_SHED, subject, dif::FLAG_REQUIRED, &text);
}

/// The records the audit chain did not take: an alert's end, a point-out's end, an entry's record.
fn unaudited_statuses(p: &mut Presentation, facts: &surv::StripFacts) {
    if facts.unaudited > 0 {
        push_status(
            p,
            dif::STATUS_ALERT_END_NOT_AUDITED,
            0,
            dif::FLAG_REQUIRED,
            &surv::alert_end_not_audited_text(facts.unaudited),
        );
    }
    if facts.pointouts_unrecorded > 0 {
        push_status(
            p,
            dif::STATUS_POINTOUT_NOT_RECORDED,
            0,
            dif::FLAG_REQUIRED,
            &surv::pointout_not_recorded_text(facts.pointouts_unrecorded),
        );
    }
    if facts.entries_unrecorded > 0 {
        push_status(
            p,
            dif::STATUS_ENTRY_NOT_AUDITED,
            0,
            dif::FLAG_REQUIRED,
            &surv::entry_not_audited_text(facts.entries_unrecorded),
        );
    }
}

/// The words of a stopped log, with the last second on disk when one is.
fn log_stopped_status(unlogged: u64, on_disk: Option<i64>) -> String {
    on_disk.map_or_else(
        || surv::log_stopped_text(unlogged),
        |at_ns| surv::log_stopped_on_disk_text(unlogged, at_ns),
    )
}

fn statuses(p: &mut Presentation, s: &Surveillance, input: &ScopeIn<'_>, mode: &str) {
    use oa_display::core::status_strip::{regional_operator_mode_label, RegionalOperatorMode};
    let required = dif::FLAG_REQUIRED;
    // The mode: only a mode that is not plain surveillance is a standing status.
    if mode == regional_operator_mode_label(RegionalOperatorMode::SurveillanceLost)
        || mode == regional_operator_mode_label(RegionalOperatorMode::SurveillanceAndFlightDataLost)
    {
        push_status(p, dif::STATUS_SURVEILLANCE_LOST, 0, required, mode);
    } else if mode != regional_operator_mode_label(RegionalOperatorMode::Surveillance) {
        push_status(p, dif::STATUS_MODE, 0, required, mode);
    }
    if let Some(age) = surv::surveillance_raw_notice(s, input.time_ns) {
        push_status(
            p,
            dif::STATUS_RAW_FALLBACK,
            0,
            required,
            surv::RAW_FAILURE_BANNER,
        );
        push_status(p, dif::STATUS_RAW_FALLBACK, 1, required, &age);
    }
    // The banner's lines: the order is the engine's ranking of the standing statuses.
    let lines: StatusLines = surv::surveillance_status_lines(s, input.time_ns, input.feeds);
    let flight_lost = flight_data_lost(input.feeds);
    let mut flight_lost_pushed = false;
    for at in 0..lines.len() {
        let Some((text, kind)) = lines.line(at) else {
            continue;
        };
        if let Some((kind, subject)) = status_kind(kind) {
            // The loss of the flight feed is its own kind, with the feed line's words.
            let lost = kind == dif::STATUS_FEED && flight_lost == Some(subject);
            flight_lost_pushed |= lost;
            let kind = if lost {
                dif::STATUS_FLIGHT_DATA_LOST
            } else {
                kind
            };
            push_status(p, kind, subject, required, text);
        }
    }
    // A loss of flight data is not left out because the banner had no room for its line.
    if let (Some(at), false) = (flight_lost, flight_lost_pushed) {
        let mut line = oa_display::core::text::text_new();
        if let Some(feed) = input.feeds.get(usize::from(at)) {
            oa_display::core::safety::feed_line(&mut line, feed);
        }
        push_status(
            p,
            dif::STATUS_FLIGHT_DATA_LOST,
            at,
            required,
            oa_display::core::text::text_str(&line),
        );
    }
    let missing = oa_display::core::safety::not_provided_text(lines.not_provided);
    if lines.not_provided != 0 {
        // The subject is the set of functions the status names, a bit for each net by its index.
        push_status(
            p,
            dif::STATUS_NOT_PROVIDED,
            lines.not_provided,
            required,
            oa_display::core::text::text_str(&missing),
        );
    }
    // The inhibitions in force, each with its net, end, author and reason.
    let mut label = oa_display::core::text::text_new();
    for inhibit in oa_safety::inhibit::inhibits_slice(surv::surveillance_inhibits(s)) {
        if oa_safety::inhibit::in_force(inhibit.start_ns, inhibit.end_ns, input.time_ns) {
            oa_display::core::safety::inhibit_label(&mut label, inhibit);
            let net = u8::try_from(oa_safety::net::net_index(inhibit.net)).unwrap_or(u8::MAX);
            push_status(
                p,
                dif::STATUS_INHIBIT,
                net,
                required,
                oa_display::core::text::text_str(&label),
            );
        }
    }
    let facts = surv::surveillance_strip_facts(s);
    if let Some(unlogged) = facts.log_stopped {
        push_status(
            p,
            dif::STATUS_LOG_STOPPED,
            0,
            required,
            &log_stopped_status(unlogged, facts.log_on_disk),
        );
    }
    if let Some(seconds) = facts.log_behind {
        push_status(
            p,
            dif::STATUS_LOG_BEHIND,
            0,
            required,
            &surv::log_behind_text(seconds),
        );
    }
    unaudited_statuses(p, &facts);
    // The notices the engine itself raises. How many data blocks this display could not place, or
    // shortened, is the display's own count and is not published.
    if surv::surveillance_has_strip_notices(s) {
        for (subject, text) in &surv::surveillance_strip_notices(s) {
            push_status(p, dif::STATUS_CAPACITY, *subject, required, text);
        }
    }
    link_statuses(p, s, required);
    // A display that reported and has stopped, and the required items the last report on time said
    // it did not show: both stand until a report on time clears them.
    if p.monitor.not_presenting() {
        push_status(
            p,
            dif::STATUS_DISPLAY_NOT_PRESENTING,
            0,
            required,
            crate::display_report::DISPLAY_NOT_PRESENTING,
        );
    }
    if let Some(counts) = p.monitor.required_not_presented() {
        let text = crate::display_report::required_not_presented_text(counts);
        push_status(p, dif::STATUS_REQUIRED_NOT_PRESENTED, 0, required, &text);
    }
    if let Some(settings) = facts.separation {
        // Which basis is in use and which declarations are on: subject 1 of the ISR kind.
        let line = crate::separation_mode::settings_text(settings);
        push_status(
            p,
            dif::STATUS_ISR,
            1,
            0,
            oa_display::core::text::text_str(&line),
        );
    }
    if facts.isr > 0 {
        let isr = surv::isr_text(facts.isr);
        // The count of tracks not eligible for 3 NM separation is not among the statuses the
        // design lists: published, not required.
        push_status(
            p,
            dif::STATUS_ISR,
            0,
            0,
            oa_display::core::text::text_str(&isr),
        );
    }
}

// ---- lists ----

fn push_list(
    p: &mut Presentation,
    list: u8,
    state: u8,
    ident: [u8; 8],
    other: [u8; 8],
    text: &str,
) -> usize {
    let mut row = dif::ListRow {
        list,
        state,
        ident,
        other,
        msg: p.messages.number(text),
        ..dif::ListRow::default()
    };
    set_text(&mut p.clipped_texts, &mut row.text, text);
    p.frame.lists.push(row);
    p.frame.lists.len() - 1
}

fn lists(p: &mut Presentation, rt: &RegionalRuntime, frame: &RegionalFrame) {
    use oa_quarantine::InputSource;
    let now_ns = frame.surveillance.time_ns;
    pointout_lists(p, &rt.surveillance);
    for unit in [1u32, 2] {
        if let Some(holder) = super::regional_signin_holder(rt, unit) {
            let at = push_list(p, dif::LIST_SIGN_IN, 1, holder, [0; 8], "");
            if let Some(row) = p.frame.lists.get_mut(at) {
                row.number = i32::try_from(unit).unwrap_or(0);
            }
        }
    }
    if let Some(sua) = surv::surveillance_sua(&rt.surveillance) {
        for area in sua.areas() {
            let mut ident = [0u8; 8];
            for (dst, src) in ident.iter_mut().zip(area.id.iter()) {
                *dst = *src;
            }
            let text = format!("{} {}", crate::sua::id_text(&area.id), area.status.word());
            let at = push_list(p, dif::LIST_SUA, area.status.code(), ident, [0; 8], &text);
            if let Some(row) = p.frame.lists.get_mut(at) {
                row.time_ns = area.hold.map_or(0, |hold| hold.until_ns);
            }
        }
    }
    if let Ok(Some(holds)) = super::regional_hold_list(rt, now_ns) {
        for (at, line) in holds.lines.iter().enumerate() {
            let row = push_list(p, dif::LIST_HOLD, 1, [0; 8], [0; 8], line);
            if let Some(row) = p.frame.lists.get_mut(row) {
                row.number = i32::try_from(at).unwrap_or(i32::MAX);
            }
        }
    }
    // Without a sector plan the list is a refusal, which allocates its words: not asked.
    if let Some(Ok((head, lines))) = rt
        .sectors
        .is_some()
        .then(|| super::regional_sector_list(rt))
    {
        push_list(p, dif::LIST_SECTOR, 0, [0; 8], [0; 8], &head);
        for line in &lines {
            push_list(p, dif::LIST_SECTOR, 1, [0; 8], [0; 8], line);
        }
    }
    // The inputs held for manual handling: the engine's queue shows its oldest item of each source
    // and the number waiting; the rest of the queue is not readable.
    for (source, name) in [
        (InputSource::FlightData, *b"FLTDATA\0"),
        (InputSource::Surveillance, *b"SURVEIL\0"),
        (InputSource::Adaptation, *b"ADAPT\0\0\0"),
    ] {
        let Ok(Some(front)) = oa_quarantine::queue_front(&rt.quarantine_queue, source) else {
            continue;
        };
        let waiting = oa_quarantine::source_stats(&rt.quarantine_queue, source)
            .map_or(0, |stats| stats.queued.saturating_sub(stats.acknowledged));
        let at = push_list(
            p,
            dif::LIST_QUARANTINED,
            1,
            name,
            u64::from(front.reasons.0).to_le_bytes(),
            "",
        );
        if let Some(row) = p.frame.lists.get_mut(at) {
            row.time_ns = front.completed_at_ns;
            row.number = i32::try_from(waiting).unwrap_or(i32::MAX);
        }
    }
    coast_lists(p, &rt.surveillance);
}

/// The point-outs open, as the scope marks them.
fn pointout_lists(p: &mut Presentation, s: &Surveillance) {
    for open in surv::surveillance_pointouts(s) {
        let at = push_list(p, dif::LIST_POINTOUT, 1, open.from, open.to, "");
        if let Some(row) = p.frame.lists.get_mut(at) {
            row.number = i32::try_from(open.address).unwrap_or(i32::MAX);
        }
    }
}

/// The lists of the scope: the point-outs and the coast list.
fn scope_lists(p: &mut Presentation, s: &Surveillance) {
    pointout_lists(p, s);
    coast_lists(p, s);
}

fn coast_lists(p: &mut Presentation, s: &Surveillance) {
    // The coast list is the scope's: without one there is none to publish, and the frame says so.
    match surv::surveillance_coast(s) {
        None => {
            push_list(
                p,
                dif::LIST_COAST,
                dif::LIST_STATE_NOT_PROVIDED,
                [0; 8],
                [0; 8],
                "",
            );
        }
        Some((coast, omitted)) => {
            for entry in coast {
                let at = push_list(p, dif::LIST_COAST, 1, entry.callsign, [0; 8], "");
                if let Some(row) = p.frame.lists.get_mut(at) {
                    row.number = i32::try_from(entry.addr).unwrap_or(i32::MAX);
                    // The age in whole seconds, in the time field; none when the engine has none.
                    row.time_ns = entry
                        .age_s
                        .map_or(-1, |age| i64::from(age).saturating_mul(1_000_000_000));
                    row.state = if entry.callsign_conflict { 2 } else { 1 };
                }
            }
            if omitted > 0 {
                let at = push_list(p, dif::LIST_COAST, 3, [0; 8], [0; 8], "");
                if let Some(row) = p.frame.lists.get_mut(at) {
                    row.number = i32::try_from(omitted).unwrap_or(i32::MAX);
                }
            }
        }
    }
}

// ---- the scope's inhibit areas and facts ----

/// The overlay tables of the frame being assembled.
fn overlay_out(p: &mut Presentation) -> surv::OverlayOut<'_> {
    surv::OverlayOut {
        overlays: &mut p.frame.overlays,
        points: &mut p.frame.overlay_points,
        clipped: &mut p.clipped_texts,
    }
}

/// The marks, outlines and notices of the picture that no record carries (section 10).
fn scope_overlays(p: &mut Presentation, s: &Surveillance) {
    surv::publish_overlays(s, &mut overlay_out(p));
}

/// Notes what the overlays were published from.
fn publish_overlays_done(p: &mut Presentation, s: &Surveillance) {
    p.published_ownership = surv::surveillance_ownership(s);
    p.published_sua = surv::surveillance_sua_fingerprint(s);
}

/// The final monitor's markers and state, when one is configured.
fn final_monitor_overlays(p: &mut Presentation, rt: &RegionalRuntime) {
    if !rt.final_monitor.is_configured() || !rt.profile.surveillance.render_scope {
        return;
    }
    let display = &rt.final_monitor_display;
    let not_monitored = display.not_monitored();
    p.frame.overlays.push(dif::Overlay {
        kind: dif::OVERLAY_FINAL_STATE,
        state: u8::from(matches!(
            display.status,
            crate::final_monitor::FinalMonitorStatus::Degraded(_)
        )),
        a: i32::from(not_monitored.stale),
        b: i32::from(not_monitored.uncertain),
        c: i32::from(not_monitored.capacity),
        first_point: u32::try_from(p.frame.overlay_points.len()).unwrap_or(u32::MAX),
        ..dif::Overlay::default()
    });
    for marker in display.markers().unwrap_or_default() {
        p.frame.overlays.push(dif::Overlay {
            kind: dif::OVERLAY_FINAL_MARKER,
            state: marker.severity,
            a: marker.lat_e7,
            b: marker.lon_e7,
            e: marker.address,
            first_point: u32::try_from(p.frame.overlay_points.len()).unwrap_or(u32::MAX),
            ..dif::Overlay::default()
        });
    }
}

/// The areas of the inhibitions in force, and what the picture needs that no record carries.
fn scope_facts(p: &mut Presentation, s: &Surveillance, input: &ScopeIn<'_>) {
    let mut label = oa_display::core::text::text_new();
    for inhibit in oa_safety::inhibit::inhibits_slice(surv::surveillance_inhibits(s)) {
        if !oa_safety::inhibit::in_force(inhibit.start_ns, inhibit.end_ns, input.time_ns) {
            continue;
        }
        let first_vertex = u32::try_from(p.frame.inhibit_points.len()).unwrap_or(u32::MAX);
        let n = usize::from(inhibit.area.n).min(dif::INHIBIT_VERTICES_MAX);
        for (lat, lon) in inhibit.area.lat_e7.iter().zip(&inhibit.area.lon_e7).take(n) {
            p.frame.inhibit_points.push(dif::TrailPoint {
                lat_e7: *lat,
                lon_e7: *lon,
            });
        }
        oa_display::core::safety::inhibit_label(&mut label, inhibit);
        let mut area = dif::InhibitArea {
            net: u8::try_from(oa_safety::net::net_index(inhibit.net)).unwrap_or(u8::MAX),
            start_ns: inhibit.start_ns,
            end_ns: inhibit.end_ns,
            first_vertex,
            vertex_count: u8::try_from(n).unwrap_or(u8::MAX),
            ..dif::InhibitArea::default()
        };
        set_text(
            &mut p.clipped_texts,
            &mut area.label,
            oa_display::core::text::text_str(&label),
        );
        p.frame.inhibits.push(area);
    }
    let mut facts =
        surv::surveillance_picture_facts(s, input.include_surveillance, input.msaw.is_some());
    if let Some(msaw) = input.msaw {
        facts.terrain_refused_caution =
            u32::try_from(msaw.open_table_refused_caution).unwrap_or(u32::MAX);
        facts.terrain_refused_warning =
            u32::try_from(msaw.open_table_refused_warning).unwrap_or(u32::MAX);
    }
    p.frame.facts = Some(facts);
}

// ---- entry results ----

fn entries(p: &mut Presentation, rt: &RegionalRuntime, frame: &RegionalFrame) {
    use oa_display::interaction::CommandOutcome;
    // The entries the operator console made since the last frame, each published once.
    p.frame.entries.append(&mut p.console_entries);
    let state = match frame.controller_outcome {
        CommandOutcome::None => return,
        CommandOutcome::Pending => dif::ENTRY_RECORDING,
        CommandOutcome::Accepted => dif::ENTRY_ACCEPTED,
        CommandOutcome::Refused => dif::ENTRY_REFUSED,
        CommandOutcome::Stale => dif::ENTRY_EXPIRED,
    };
    // An entry made on the scope is published once: when its sequence or its state is not the one
    // last published.
    let seq = u64::from(oa_display::interaction::last_completed_sequence(
        &rt.interaction,
    ));
    if p.last_entry == Some((seq, state)) {
        return;
    }
    p.last_entry = Some((seq, state));
    let mut result = dif::EntryResult {
        entry_seq: seq,
        channel: dif::ENTRY_CHANNEL_SCOPE,
        state,
        msg: p.messages.number(&frame.console_text),
        next_step: next_step(&frame.console_text),
        ..dif::EntryResult::default()
    };
    set_text(&mut p.clipped_texts, &mut result.text, &frame.console_text);
    p.frame.entries.push(result);
}

#[cfg(test)]
#[path = "presentation_tests.rs"]
mod tests;
