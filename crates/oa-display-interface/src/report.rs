//! The presentation report: what a display tells the engine it showed of one frame, as one
//! versioned binary message (row w2-73, `docs/interface/PRESENTATION_REPORT.md`). The report names
//! the frame it answers by its digest, the time the frame became visible, the display (its
//! position and its own report number) and, for each required alert and status of that frame,
//! whether it is on the screen and, if not, why.
//!
//! The crate carries the report and refuses a malformed one by a named reason
//! ([`ReportError::reason`]); it decides nothing else. Whether the digest is one the engine sent,
//! whether the report is in time and what a missing or late report means is the engine's
//! (`tools/oa-regional-session/src/display_report.rs`).

use alloc::vec::Vec;

/// The four bytes a report starts with.
pub const REPORT_MAGIC: [u8; 4] = *b"OAPR";
/// The report major version this crate writes and reads.
pub const REPORT_MAJOR: u16 = 1;
/// The report minor version this crate writes when the report states its list rows; a report of
/// minor 0 has the items only.
pub const REPORT_MINOR: u16 = 1;
/// The report minor version of a report that also states the smallest text it drew (section 2.3
/// of the specification); a higher minor is read and its extra bytes after the text are skipped.
pub const REPORT_MINOR_TEXT: u16 = 2;
/// The report minor version of a report that also states what it showed of the aural events of the
/// frame (section 2.4 of the specification); a higher minor is read and its extra bytes are skipped.
pub const REPORT_MINOR_AURAL: u16 = 3;
/// The report minor version of a report that also states what it had no room for (section 2.5 of the
/// specification); a higher minor is read and its extra bytes are skipped.
pub const REPORT_MINOR_LEFT_OUT: u16 = 4;
/// The report minor version of a report that also states the alerts only a strip line shows (section
/// 2.6 of the specification); a higher minor is read and its extra bytes are skipped.
pub const REPORT_MINOR_STRIP_ONLY: u16 = 5;
/// Bytes of one entry of the alerts only a strip line shows (minor 5): the item's index.
pub const REPORT_STRIP_ONLY_LEN: usize = 2;
/// Bytes of one entry of what was left out (minor 4): the section, the class and the count.
pub const REPORT_LEFT_OUT_LEN: usize = 6;
/// Most entries of what was left out: every class of the three sections.
pub const REPORT_LEFT_OUT_MAX: usize = 3 * 256;
/// Bytes of one aural entry (minor 3): the event's place and the outcome.
pub const REPORT_AURAL_LEN: usize = 3;
/// Most aural entries a report may hold.
pub const REPORT_AURAL_MAX: usize = 1_024;
/// `ReportAural::outcome`: the display showed the event's marker.
pub const AURAL_SHOWN: u8 = 1;
/// The display had no marker for the event.
pub const AURAL_NOT_SHOWN: u8 = 2;
/// Bytes of the text sizes (minor 2): two `u16`.
pub const REPORT_TEXT_LEN: usize = 4;
/// The smallest angle, in tenths of an arc minute, that text read quickly (data blocks and alert
/// rows) may subtend at the viewing distance of the position: 24 minutes, FAA-HF-STD-010A 5.6.3.2.
/// The engine counts a report that states less (OA-DIF-030) and the conformance kit fails one;
/// neither can see a pixel, so the figure compared is the display's own statement.
pub const TEXT_FLOOR_QUICK_TENTHS: u16 = 240;
/// The same for all other text: 16 minutes, FAA-HF-STD-010A 5.6.3.1.
pub const TEXT_FLOOR_OTHER_TENTHS: u16 = 160;
/// Bytes of the fixed part: magic, versions, length, display sequence, position, frame digest,
/// time visible and item count.
pub const REPORT_HEADER_LEN: usize = 66;
/// Bytes of one item.
pub const REPORT_ITEM_LEN: usize = 15;
/// Most items a report may hold. A frame may have more: the report then holds the most urgent
/// ([`ReportOrder`]) and says how many it left out.
pub const REPORT_ITEMS_MAX: usize = 1024;
/// Bytes of one list row (minor 1).
pub const REPORT_ROW_LEN: usize = 3;
/// Most list rows a report may hold (minor 1): more than the lists of a display have room for.
pub const REPORT_ROWS_MAX: usize = 256;
/// Most bytes a report may hold.
pub const REPORT_MAX_LEN: usize = REPORT_HEADER_LEN
    + REPORT_ITEMS_MAX * REPORT_ITEM_LEN
    + 2
    + REPORT_ROWS_MAX * REPORT_ROW_LEN
    + REPORT_TEXT_LEN
    + 2
    + REPORT_AURAL_MAX * REPORT_AURAL_LEN
    + 2
    + REPORT_LEFT_OUT_MAX * REPORT_LEFT_OUT_LEN
    + 2
    + REPORT_ITEMS_MAX * REPORT_STRIP_ONLY_LEN;

/// `ReportRow::list`: the conflict list, which holds the conflict pairs and then the mode C
/// intruder pairs.
pub const ROW_LIST_CONFLICT: u8 = 1;
/// The terrain list.
pub const ROW_LIST_TERRAIN: u8 = 2;

/// `ReportItem::section`: an alert, the frame's section 3.
pub const ITEM_ALERT: u8 = 3;
/// A status, the frame's section 4.
pub const ITEM_STATUS: u8 = 4;
/// `ReportLeftOut::section` of the aural entries, the frame's section 11.
pub const LEFT_OUT_AURAL: u8 = 11;

/// `ReportItem::outcome`: the item is on the screen.
pub const OUTCOME_PRESENTED: u8 = 1;
/// The item is not on the screen; `reason` says why.
pub const OUTCOME_NOT_PRESENTED: u8 = 2;

/// `ReportItem::reason` of an item that is presented.
pub const REASON_NONE: u8 = 0;
/// Not presented: its place is off the visible area and no row names it.
pub const REASON_OFF_AREA: u8 = 1;
/// Not presented: the list that would show it had no room.
pub const REASON_LIST_FULL: u8 = 2;
/// Not presented: hidden by the controller under a rule the engine allows.
pub const REASON_HIDDEN_ALLOWED: u8 = 3;
/// Not presented: the display has no place that draws it, or did not draw it.
pub const REASON_NOT_DRAWN: u8 = 4;
/// The number of reasons an item can be not presented for.
pub const REASONS: usize = 4;

/// One required item of the frame and what became of it on this display.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportItem {
    /// [`ITEM_ALERT`] or [`ITEM_STATUS`].
    pub section: u8,
    /// The alert's net or the status's kind.
    pub class: u8,
    /// The status's subject; 0 for an alert.
    pub subject: u8,
    /// The record's place in its section of the frame, 0 first.
    pub index: u16,
    /// The alert's `key_a` and `key_b`; 0 for a status.
    pub key_a: u32,
    pub key_b: u32,
    /// [`OUTCOME_PRESENTED`] or [`OUTCOME_NOT_PRESENTED`].
    pub outcome: u8,
    /// [`REASON_NONE`] when presented, else one of the four reasons.
    pub reason: u8,
}

/// One row of a list the display shows (minor 1): which list, and which alert of the frame the row
/// is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportRow {
    /// [`ROW_LIST_CONFLICT`] or [`ROW_LIST_TERRAIN`].
    pub list: u8,
    /// The alert's place in the frame's alert section, 0 first.
    pub index: u16,
}

/// The smallest text a display drew in the frame, as the angle it subtends at the viewing distance
/// of the position, in tenths of an arc minute (minor 2). The display works the angle out from its
/// own pixel pitch and the distance it was set up for; the engine takes the figure as stated.
/// A class the display drew no text of is 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportText {
    /// Text read quickly: data blocks and alert rows.
    pub quick_tenths: u16,
    /// All other text.
    pub other_tenths: u16,
}

/// What the display showed of one aural event of the frame (minor 3): the event's place in the
/// frame's aural section, and whether its marker is on the screen. The display plays nothing; a
/// marker is what it has to show that a sound is due.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportAural {
    /// The event's place in the frame's aural section, 0 first.
    pub index: u16,
    /// [`AURAL_SHOWN`] or [`AURAL_NOT_SHOWN`].
    pub outcome: u8,
}

/// How many records of one class a report had no room for (minor 4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportLeftOut {
    /// [`ITEM_ALERT`], [`ITEM_STATUS`] or [`LEFT_OUT_AURAL`].
    pub section: u8,
    /// The alert's net, the status's kind or the net of the aural event's alert.
    pub class: u8,
    /// At least 1.
    pub count: u32,
}

/// The number of urgencies of the required items: six of the alerts ([`ReportOrder`]), then the
/// statuses.
pub const URGENCIES: usize = 7;
/// The urgency of every status: after every alert.
pub const URGENCY_STATUS: usize = 6;

/// Most level bust, route conformance and special use airspace alerts, the three nets together,
/// that a full report keeps ahead of the conflict warnings. They are few in real traffic, and a
/// scene may still have a thousand aircraft in one special use area: with no bound those would
/// leave a full report no conflict warning. An eighth of [`REPORT_ITEMS_MAX`].
pub const REPORT_SINGLE_AIRCRAFT_FIRST: usize = 128;

const fn is_single_aircraft(net: u8) -> bool {
    matches!(
        net,
        crate::NET_LEVEL_BUST | crate::NET_ROUTE_CONFORMANCE | crate::NET_SPECIAL_USE_AIRSPACE
    )
}

/// The order a report that is full keeps the items of one frame in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportOrder {
    /// The start and place of the last alert of [`REPORT_SINGLE_AIRCRAFT_FIRST`]; the greatest of
    /// both when the frame has fewer.
    last_first: (i64, usize),
}

impl ReportOrder {
    /// The order for a frame with these alerts. The three nets state no grade and share no measure
    /// of urgency, so the oldest go first, and of one start the first in the frame: an alert keeps
    /// its item while it stands.
    pub fn of(alerts: &[crate::AlertRecord]) -> Self {
        let mut oldest = [(i64::MAX, usize::MAX); REPORT_SINGLE_AIRCRAFT_FIRST];
        // A place past what an item can name has no item, and takes none of the room.
        let named = alerts.iter().enumerate().take(usize::from(u16::MAX) + 1);
        for (index, alert) in named {
            if alert.flags & crate::FLAG_REQUIRED == 0 || !is_single_aircraft(alert.net) {
                continue;
            }
            let this = (alert.start_ns, index);
            let at = oldest.partition_point(|held| *held < this);
            // Empty when the alert is newer than all that are held.
            let later = oldest.get_mut(at..).filter(|later| !later.is_empty());
            let Some(later) = later else {
                continue;
            };
            later.rotate_right(1);
            if let Some(slot) = later.first_mut() {
                *slot = this;
            }
        }
        let last_first = oldest.last().copied().unwrap_or((i64::MAX, usize::MAX));
        Self { last_first }
    }

    /// The urgency of the required alert at place `index`, 0 first: a terrain warning, a lost
    /// protection and an alert of a net with no grades; the oldest of the level bust, route
    /// conformance and special use airspace alerts; a conflict warning; the rest of those three
    /// nets; a caution; an advisory.
    pub fn urgency(&self, index: usize, alert: &crate::AlertRecord) -> usize {
        match (alert.net, alert.grade, alert.state) {
            (crate::NET_CONFLICT_ALERT, 1, _) => 5,
            (crate::NET_CONFLICT_ALERT, 2, _) | (crate::NET_TERRAIN, _, crate::MARK_CAUTION) => 4,
            (crate::NET_CONFLICT_ALERT, ..) => 2,
            (net, ..) if !is_single_aircraft(net) => 0,
            _ if (alert.start_ns, index) <= self.last_first => 1,
            _ => 3,
        }
    }
}

/// One presentation report.
// A7.2: cold struct, one per frame, reserved at start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresentationReport {
    /// The display's own number of this report; one more each report.
    pub display_seq: u64,
    /// The position the display is: a unit number, 0 for none.
    pub position: u32,
    /// The digest of the frame the report answers (its header's).
    pub frame_digest: [u8; 32],
    /// The time the frame became visible, nanoseconds since the Unix epoch, on the engine's clock.
    pub visible_ns: i64,
    pub items: Vec<ReportItem>,
    /// Whether the report states its list rows (minor 1). A report of minor 0 does not, and a
    /// reader cannot tell it from a display that shows no list.
    pub rows_stated: bool,
    /// The rows of the lists the display shows, each list top row first, the conflict list before
    /// the terrain list. Empty unless `rows_stated`.
    pub rows: Vec<ReportRow>,
    /// The smallest text the display drew (minor 2). `None` in a report of minor 0 or 1, which
    /// states none: a reader is told the display did not say. A report that states it states its
    /// rows (possibly none), as minor 2 holds minor 1's.
    pub text: Option<ReportText>,
    /// What the display showed of the frame's aural events that sound (a start, a continuing sound
    /// or a rise: not a stop), in the order of the frame (minor 3). `None` in a report of a lower
    /// minor, which states none. A report that states it states its text.
    pub aural: Option<Vec<ReportAural>>,
    /// What the report had no room for, by section and class in ascending order (minor 4). Empty in
    /// a whole report, which is then of a lower minor. A report that states it states its aural
    /// entries.
    pub left_out: Vec<ReportLeftOut>,
    /// The `index` of each alert reported presented that is not at its aircraft and that a line of
    /// the strip names or counts, ascending (minor 5). Empty in a report with none, which is then of
    /// a lower minor. A report that states it states its aural entries.
    pub strip_only: Vec<u16>,
}

impl PresentationReport {
    /// Counts one more record of `class` in `section` that the report has no room for.
    pub fn leave_out(&mut self, section: u8, class: u8) {
        let at = self
            .left_out
            .partition_point(|l| (l.section, l.class) < (section, class));
        match self.left_out.get_mut(at) {
            Some(l) if (l.section, l.class) == (section, class) => {
                l.count = l.count.saturating_add(1);
            }
            _ => self.left_out.insert(
                at,
                ReportLeftOut {
                    section,
                    class,
                    count: 1,
                },
            ),
        }
    }

    /// How many records of `section` the report says it left out.
    pub fn left_out_of(&self, section: u8) -> u64 {
        self.left_out
            .iter()
            .filter(|l| l.section == section)
            .map(|l| u64::from(l.count))
            .sum()
    }
}

/// Why a report was refused, on writing or on reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportError {
    /// Fewer bytes than the fixed part.
    TooShort,
    /// The first four bytes are not the magic.
    BadMagic,
    /// The major version is not [`REPORT_MAJOR`].
    VersionNotSupported { found: u16 },
    /// The length in the header is not the number of bytes given, or is over the limit.
    LengthMismatch,
    /// The item count is over the limit, or the items do not fit in the bytes.
    ItemsTruncated,
    /// An item whose section is neither [`ITEM_ALERT`] nor [`ITEM_STATUS`].
    BadSection { section: u8 },
    /// An item whose outcome is neither presented nor not presented.
    BadOutcome { outcome: u8 },
    /// A presented item with a reason, or a not presented one without a reason of the four.
    BadReason { reason: u8 },
    /// Items not in strictly ascending order of section, then index.
    ItemsOutOfOrder,
    /// Bytes after the items in a report of minor version 0, after the rows in minor 1, after the
    /// text sizes in minor 2, after the aural entries in minor 3 after what was left out in minor 4 or
    /// after the alerts only the strip shows in minor 5.
    TrailingBytes,
    /// A report of minor 1 or more with no room for its row count, a row count over the limit, or
    /// rows that do not fit the bytes.
    RowsTruncated,
    /// A row whose list is neither [`ROW_LIST_CONFLICT`] nor [`ROW_LIST_TERRAIN`].
    BadRowList { list: u8 },
    /// A report of minor 2 or more with no room for its text sizes, or a report that states text
    /// sizes without stating its rows.
    TextTruncated,
    /// A report of minor 3 or more with no room for its aural entries, a count over the limit, a
    /// report that states aural entries without its text sizes, or entries not in ascending order
    /// of place.
    AuralTruncated,
    /// An aural entry whose outcome is neither shown nor not shown.
    BadAuralOutcome { outcome: u8 },
    /// A report of minor 4 or more with no room for what it left out, a report that states it
    /// without its aural entries, a section that is none of the three, a count of 0, or entries
    /// not in strictly ascending order of section, then class.
    BadLeftOut,
    /// A report of minor 5 or more with no room for the alerts only the strip shows, a report that
    /// states them without its aural entries, or entries that are not the index of an alert the
    /// report has as presented, in strictly ascending order.
    BadStripOnly,
}

impl ReportError {
    /// The reason as a name, for a log or a conformance report.
    pub const fn reason(self) -> &'static str {
        match self {
            ReportError::TooShort => "report_too_short",
            ReportError::BadMagic => "report_bad_magic",
            ReportError::VersionNotSupported { .. } => "report_version_not_supported",
            ReportError::LengthMismatch => "report_length_mismatch",
            ReportError::ItemsTruncated => "report_items_truncated",
            ReportError::BadSection { .. } => "report_bad_section",
            ReportError::BadOutcome { .. } => "report_bad_outcome",
            ReportError::BadReason { .. } => "report_bad_reason",
            ReportError::ItemsOutOfOrder => "report_items_out_of_order",
            ReportError::TrailingBytes => "report_trailing_bytes",
            ReportError::RowsTruncated => "report_rows_truncated",
            ReportError::BadRowList { .. } => "report_bad_row_list",
            ReportError::TextTruncated => "report_text_truncated",
            ReportError::AuralTruncated => "report_aural_truncated",
            ReportError::BadAuralOutcome { .. } => "report_bad_aural_outcome",
            ReportError::BadLeftOut => "report_bad_left_out",
            ReportError::BadStripOnly => "report_bad_strip_only",
        }
    }
}

/// Checks `report` against the specification: the items' sections, outcomes, reasons and order,
/// and the rows' lists and number. A report that does not state its rows holds none.
pub fn check_report(report: &PresentationReport) -> Result<(), ReportError> {
    if report.items.len() > REPORT_ITEMS_MAX {
        return Err(ReportError::ItemsTruncated);
    }
    let mut last: Option<(u8, u16)> = None;
    for item in &report.items {
        if item.section != ITEM_ALERT && item.section != ITEM_STATUS {
            return Err(ReportError::BadSection {
                section: item.section,
            });
        }
        match (item.outcome, item.reason) {
            (OUTCOME_PRESENTED, REASON_NONE) => {}
            (OUTCOME_PRESENTED, reason) => return Err(ReportError::BadReason { reason }),
            (OUTCOME_NOT_PRESENTED, REASON_OFF_AREA..=REASON_NOT_DRAWN) => {}
            (OUTCOME_NOT_PRESENTED, reason) => return Err(ReportError::BadReason { reason }),
            (outcome, _) => return Err(ReportError::BadOutcome { outcome }),
        }
        let at = (item.section, item.index);
        if last.is_some_and(|l| l >= at) {
            return Err(ReportError::ItemsOutOfOrder);
        }
        last = Some(at);
    }
    if !report.rows_stated && !report.rows.is_empty() {
        return Err(ReportError::RowsTruncated);
    }
    if report.rows.len() > REPORT_ROWS_MAX {
        return Err(ReportError::RowsTruncated);
    }
    if report.text.is_some() && !report.rows_stated {
        return Err(ReportError::TextTruncated);
    }
    if let Some(aural) = &report.aural {
        if report.text.is_none() || aural.len() > REPORT_AURAL_MAX {
            return Err(ReportError::AuralTruncated);
        }
        let mut last: Option<u16> = None;
        for a in aural {
            if a.outcome != AURAL_SHOWN && a.outcome != AURAL_NOT_SHOWN {
                return Err(ReportError::BadAuralOutcome { outcome: a.outcome });
            }
            if last.is_some_and(|l| l >= a.index) {
                return Err(ReportError::AuralTruncated);
            }
            last = Some(a.index);
        }
    }
    let mut last: Option<(u8, u8)> = None;
    for l in &report.left_out {
        let at = (l.section, l.class);
        if report.aural.is_none()
            || !matches!(l.section, ITEM_ALERT | ITEM_STATUS | LEFT_OUT_AURAL)
            || l.count == 0
            || last.is_some_and(|before| before >= at)
        {
            return Err(ReportError::BadLeftOut);
        }
        last = Some(at);
    }
    // Items and entries are both in order of place, so each entry is found after the one before it.
    let mut items = report.items.iter();
    for index in &report.strip_only {
        let named = |i: &ReportItem| {
            i.section == ITEM_ALERT && i.index == *index && i.outcome == OUTCOME_PRESENTED
        };
        if report.aural.is_none() || !items.any(named) {
            return Err(ReportError::BadStripOnly);
        }
    }
    for row in &report.rows {
        if row.list != ROW_LIST_CONFLICT && row.list != ROW_LIST_TERRAIN {
            return Err(ReportError::BadRowList { list: row.list });
        }
    }
    Ok(())
}

/// Writes `report` as the bytes of the specification, appended to `out`. Refuses a report that is
/// not well formed by the reason a decoder would give it.
pub fn encode_report(report: &PresentationReport, out: &mut Vec<u8>) -> Result<(), ReportError> {
    check_report(report)?;
    let start = out.len();
    out.extend_from_slice(&REPORT_MAGIC);
    out.extend_from_slice(&REPORT_MAJOR.to_le_bytes());
    let minor = if !report.strip_only.is_empty() {
        REPORT_MINOR_STRIP_ONLY
    } else if !report.left_out.is_empty() {
        REPORT_MINOR_LEFT_OUT
    } else if report.aural.is_some() {
        REPORT_MINOR_AURAL
    } else if report.text.is_some() {
        REPORT_MINOR_TEXT
    } else if report.rows_stated {
        REPORT_MINOR
    } else {
        0
    };
    out.extend_from_slice(&minor.to_le_bytes());
    let mut len = REPORT_HEADER_LEN + report.items.len() * REPORT_ITEM_LEN;
    if report.rows_stated {
        len += 2 + report.rows.len() * REPORT_ROW_LEN;
    }
    if report.text.is_some() {
        len += REPORT_TEXT_LEN;
    }
    if let Some(aural) = &report.aural {
        len += 2 + aural.len() * REPORT_AURAL_LEN;
    }
    if minor >= REPORT_MINOR_LEFT_OUT {
        len += 2 + report.left_out.len() * REPORT_LEFT_OUT_LEN;
    }
    if minor >= REPORT_MINOR_STRIP_ONLY {
        len += 2 + report.strip_only.len() * REPORT_STRIP_ONLY_LEN;
    }
    out.extend_from_slice(&u32::try_from(len).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(&report.display_seq.to_le_bytes());
    out.extend_from_slice(&report.position.to_le_bytes());
    out.extend_from_slice(&report.frame_digest);
    out.extend_from_slice(&report.visible_ns.to_le_bytes());
    // `check_report` holds the count to the limit, which fits a u16.
    out.extend_from_slice(
        &u16::try_from(report.items.len())
            .unwrap_or(u16::MAX)
            .to_le_bytes(),
    );
    for item in &report.items {
        out.push(item.section);
        out.push(item.class);
        out.push(item.subject);
        out.extend_from_slice(&item.index.to_le_bytes());
        out.extend_from_slice(&item.key_a.to_le_bytes());
        out.extend_from_slice(&item.key_b.to_le_bytes());
        out.push(item.outcome);
        out.push(item.reason);
    }
    if report.rows_stated {
        // `check_report` holds the count to the limit, which fits a u16.
        out.extend_from_slice(
            &u16::try_from(report.rows.len())
                .unwrap_or(u16::MAX)
                .to_le_bytes(),
        );
        for row in &report.rows {
            out.push(row.list);
            out.extend_from_slice(&row.index.to_le_bytes());
        }
    }
    if let Some(text) = &report.text {
        out.extend_from_slice(&text.quick_tenths.to_le_bytes());
        out.extend_from_slice(&text.other_tenths.to_le_bytes());
    }
    if let Some(aural) = &report.aural {
        out.extend_from_slice(&u16::try_from(aural.len()).unwrap_or(u16::MAX).to_le_bytes());
        for a in aural {
            out.extend_from_slice(&a.index.to_le_bytes());
            out.push(a.outcome);
        }
    }
    if minor >= REPORT_MINOR_LEFT_OUT {
        // `check_report` holds the entries to one for each class, which fits a u16.
        out.extend_from_slice(
            &u16::try_from(report.left_out.len())
                .unwrap_or(u16::MAX)
                .to_le_bytes(),
        );
        for l in &report.left_out {
            out.push(l.section);
            out.push(l.class);
            out.extend_from_slice(&l.count.to_le_bytes());
        }
    }
    if minor >= REPORT_MINOR_STRIP_ONLY {
        // `check_report` holds the entries to one for each item, which fits a u16.
        let count = u16::try_from(report.strip_only.len()).unwrap_or(u16::MAX);
        out.extend_from_slice(&count.to_le_bytes());
        for index in &report.strip_only {
            out.extend_from_slice(&index.to_le_bytes());
        }
    }
    debug_assert_eq!(out.len() - start, len);
    Ok(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let end = self.at.checked_add(N)?;
        let out = self.bytes.get(self.at..end)?.try_into().ok()?;
        self.at = end;
        Some(out)
    }

    fn u8(&mut self) -> Option<u8> {
        self.array::<1>().map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }
}

/// Reads one report from `bytes`, which are exactly the report, into `out`, reusing its item
/// buffer. On an error `out` holds nothing the caller may rely on.
pub fn decode_report_into(bytes: &[u8], out: &mut PresentationReport) -> Result<(), ReportError> {
    use ReportError as E;
    out.items.clear();
    out.rows.clear();
    out.rows_stated = false;
    out.text = None;
    out.aural = None;
    out.left_out.clear();
    out.strip_only.clear();
    if bytes.len() < REPORT_HEADER_LEN {
        return Err(E::TooShort);
    }
    let mut r = Reader { bytes, at: 0 };
    if r.array::<4>() != Some(REPORT_MAGIC) {
        return Err(E::BadMagic);
    }
    let major = r.u16().ok_or(E::TooShort)?;
    let minor = r.u16().ok_or(E::TooShort)?;
    if major != REPORT_MAJOR {
        return Err(E::VersionNotSupported { found: major });
    }
    let len = r.u32().ok_or(E::TooShort)?;
    if usize::try_from(len) != Ok(bytes.len()) || bytes.len() > REPORT_MAX_LEN {
        return Err(E::LengthMismatch);
    }
    out.display_seq = r.array().map(u64::from_le_bytes).ok_or(E::TooShort)?;
    out.position = r.u32().ok_or(E::TooShort)?;
    out.frame_digest = r.array().ok_or(E::TooShort)?;
    out.visible_ns = r.array().map(i64::from_le_bytes).ok_or(E::TooShort)?;
    let count = usize::from(r.u16().ok_or(E::TooShort)?);
    let end = count
        .checked_mul(REPORT_ITEM_LEN)
        .and_then(|n| n.checked_add(REPORT_HEADER_LEN))
        .filter(|end| *end <= bytes.len() && count <= REPORT_ITEMS_MAX)
        .ok_or(E::ItemsTruncated)?;
    if end != bytes.len() && minor == 0 {
        return Err(E::TrailingBytes);
    }
    for _ in 0..count {
        let item = (|| {
            Some(ReportItem {
                section: r.u8()?,
                class: r.u8()?,
                subject: r.u8()?,
                index: r.u16()?,
                key_a: r.u32()?,
                key_b: r.u32()?,
                outcome: r.u8()?,
                reason: r.u8()?,
            })
        })()
        .ok_or(E::ItemsTruncated)?;
        out.items.push(item);
    }
    if minor >= 1 {
        let count = usize::from(r.u16().ok_or(E::RowsTruncated)?);
        let rows_end = count
            .checked_mul(REPORT_ROW_LEN)
            .and_then(|n| n.checked_add(end + 2))
            .filter(|rows_end| *rows_end <= bytes.len() && count <= REPORT_ROWS_MAX)
            .ok_or(E::RowsTruncated)?;
        if rows_end != bytes.len() && minor == 1 {
            return Err(E::TrailingBytes);
        }
        if minor >= REPORT_MINOR_TEXT {
            let text_end = rows_end + REPORT_TEXT_LEN;
            if text_end > bytes.len() {
                return Err(E::TextTruncated);
            }
            if text_end != bytes.len() && minor == REPORT_MINOR_TEXT {
                return Err(E::TrailingBytes);
            }
            if minor >= REPORT_MINOR_AURAL {
                let n = bytes
                    .get(text_end..text_end + 2)
                    .and_then(|b| <[u8; 2]>::try_from(b).ok())
                    .map(u16::from_le_bytes)
                    .map(usize::from)
                    .ok_or(E::AuralTruncated)?;
                let aural_end = n
                    .checked_mul(REPORT_AURAL_LEN)
                    .and_then(|k| k.checked_add(text_end + 2))
                    .filter(|e| *e <= bytes.len() && n <= REPORT_AURAL_MAX)
                    .ok_or(E::AuralTruncated)?;
                if aural_end != bytes.len() && minor == REPORT_MINOR_AURAL {
                    return Err(E::TrailingBytes);
                }
            }
        }
        out.rows_stated = true;
        for _ in 0..count {
            let row = (|| {
                Some(ReportRow {
                    list: r.u8()?,
                    index: r.u16()?,
                })
            })()
            .ok_or(E::RowsTruncated)?;
            out.rows.push(row);
        }
        if minor >= REPORT_MINOR_TEXT {
            out.text = Some(ReportText {
                quick_tenths: r.u16().ok_or(E::TextTruncated)?,
                other_tenths: r.u16().ok_or(E::TextTruncated)?,
            });
        }
        if minor >= REPORT_MINOR_AURAL {
            let n = usize::from(r.u16().ok_or(E::AuralTruncated)?);
            let mut aural = Vec::with_capacity(n);
            for _ in 0..n {
                aural.push(ReportAural {
                    index: r.u16().ok_or(E::AuralTruncated)?,
                    outcome: r.u8().ok_or(E::AuralTruncated)?,
                });
            }
            out.aural = Some(aural);
        }
        if minor >= REPORT_MINOR_LEFT_OUT {
            let n = r.u16().ok_or(E::BadLeftOut)?;
            for _ in 0..n {
                let left = (|| {
                    Some(ReportLeftOut {
                        section: r.u8()?,
                        class: r.u8()?,
                        count: r.u32()?,
                    })
                })()
                .ok_or(E::BadLeftOut)?;
                out.left_out.push(left);
            }
            if r.at != bytes.len() && minor == REPORT_MINOR_LEFT_OUT {
                return Err(E::TrailingBytes);
            }
        }
        if minor >= REPORT_MINOR_STRIP_ONLY {
            let n = r.u16().ok_or(E::BadStripOnly)?;
            for _ in 0..n {
                out.strip_only.push(r.u16().ok_or(E::BadStripOnly)?);
            }
            if r.at != bytes.len() && minor == REPORT_MINOR_STRIP_ONLY {
                return Err(E::TrailingBytes);
            }
        }
    }
    check_report(out)
}

/// Reads one report from `bytes`, which are exactly the report.
pub fn decode_report(bytes: &[u8]) -> Result<PresentationReport, ReportError> {
    let mut out = PresentationReport::default();
    decode_report_into(bytes, &mut out)?;
    Ok(out)
}
