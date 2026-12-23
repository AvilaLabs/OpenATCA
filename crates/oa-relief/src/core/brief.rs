//! The position relief briefing (OA-FLT-067). Core: facts in, lines out, no I/O.
//!
//! The lines follow FAA Order JO 7210.3EE paragraph 2-2-4c.1, the position relief checklist: its
//! item list (a)(1) to (15), the traffic sub-items (d)(1) to (12) that go last, and paragraph
//! 2-2-4f, which makes the relieving specialist responsible for resolving open questions before
//! accepting. Paragraph 6-6-12 asks that the EDST information be part of the list; the conflict
//! alert state here stands in for it. Each line carries the paragraph item it answers. An item the
//! session has no state for is not given a line of its own: it is named in the `NOT AVAILABLE`
//! lines, so nothing on the checklist is silently dropped. The order and the wording are ours.
//!
//! Every list in the briefing is cut at [`MAX_IDENTS`] (12) entries and the rest counted as
//! `+N MORE`: the identifiers of owned, handed off and incoming flights, the point-outs, the hold
//! rows, the feeds and the NOT SHOWN lines. The briefing is held to [`MAX_BRIEF_BYTES`] whatever the
//! session holds, so repeated offers cannot fill the operator journal: a line over
//! [`MAX_LINE_BYTES`] is cut and ends in `+CUT`, and a total over the bound ends in `+N MORE LINES`. Every line is
//! stated as of the frame time on the first line.
//!
//! The console shows one row of 128 bytes, so the briefing is read there a page at a time
//! (`BRIEF unit page`): [`pages`] cuts each line into parts that fit a row and numbers them, and
//! every part of every line is a page.

use crate::core::signin::ControllerName;
use crate::core::text::name_text;
use core::fmt::Write;

/// The most identifiers one line names before it counts the rest.
pub const MAX_IDENTS: usize = 12;

/// The most bytes a briefing holds, all lines and their newlines; enforced by the clamp in `build`.
/// With every list at its cut of [`MAX_IDENTS`] the fixed text and the 12 entries of each of the 8
/// lists come to about 5 KiB, so the clamp does not bite on a briefing of ordinary names.
pub const MAX_BRIEF_BYTES: usize = 8 * 1024;

/// The most bytes one line holds. A longer line is cut to it and ends in [`LINE_CUT`].
pub const MAX_LINE_BYTES: usize = 512;

/// What a cut line ends in; it is inside the bound.
pub const LINE_CUT: &str = " +CUT";

/// Room kept for the closing `+N MORE LINES` line and its newline when the total is cut.
const MORE_LINES_ROOM: usize = 32;

/// The source named on the first line.
pub const SOURCE: &str = "JO 7210.3EE 2-2-4c.1(a)(d), 2-2-4f, 6-6-12";

/// Checklist items (a) with no state in this session, as `(number, name)`. Items (2), (9), (10)
/// are answered from state and are not here.
pub const UNAVAILABLE_ITEMS: [(u8, &str); 12] = [
    (1, "STATUS INFORMATION AREA"),
    (3, "AIRPORT CONDITIONS"),
    (4, "AIRPORT ACTIVITIES"),
    (5, "ALTIMETER"),
    (6, "WEATHER"),
    (7, "FLOW CONTROL"),
    (8, "SPECIAL ACTIVITIES"),
    (11, "TRAINING IN PROGRESS"),
    (12, "RUNWAY STATUS"),
    (13, "NOTAMS"),
    (14, "NON-RVSM OPERATIONS"),
    (15, "COMMUNICATION STATUS"),
];

/// Traffic sub-items (d) with no state in this session. Item (2), point out aircraft, is answered
/// from the point-out book and is not here.
pub const UNAVAILABLE_TRAFFIC: [(u8, &str); 8] = [
    (1, "SPECIAL ACTIVITY AIRCRAFT"),
    (4, "PRIMARY TARGETS WITH NO ALPHANUMERICS"),
    (6, "AIRCRAFT RELEASED NOT AIRBORNE"),
    (7, "NONRADAR OPERATIONS"),
    (8, "VFR ADVISORY AIRCRAFT"),
    (9, "AIRCRAFT STANDING BY"),
    (10, "COORDINATION AGREEMENTS"),
    (12, "UAS ACTIVITY"),
];

/// One flight the position owns.
// A7.2: cold struct, size guard waived; one per owned flight per briefing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnedFlight {
    pub ident: [u8; 8],
    /// The sector its open handoff goes to, when it has one.
    pub handoff_to: Option<[u8; 8]>,
    /// The source calls its owner or handoff doubtful.
    pub doubtful: bool,
}

/// One open point-out that joins the position, as the book holds it.
// A7.2: cold struct, size guard waived; one per open point-out per briefing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointOutFact {
    pub ident: [u8; 8],
    /// The position that asked, and the one asked.
    pub from: [u8; 8],
    pub to: [u8; 8],
}

/// One surveillance feed, as `(name, state)` text.
pub type FeedLine = (String, String);

/// The hold list as the briefing takes it: the head row and the lines, or none without a table.
pub type HoldBrief = Option<(Option<String>, Vec<String>)>;

/// What the session knows, as the briefing needs it. `None` or an `Err` is state the run does not
/// have, and the line says so.
// A7.2: cold struct, size guard waived; one per briefing.
#[derive(Clone, Debug)]
pub struct ReliefFacts {
    /// The session time of the frame the frame-only facts are from, ns.
    pub as_of_ns: i64,
    pub unit: u32,
    pub outgoing: ControllerName,
    pub incoming: ControllerName,
    /// Who holds each position, unit 1 first: two for the console.
    pub staffing: Vec<Option<ControllerName>>,
    /// The name a host gives each position, unit 1 first, shown beside its unit; empty for none, as on
    /// the console.
    pub labels: Vec<String>,
    /// The sectors the position holds; `None` when the run has no sector config.
    pub sectors_held: Option<Vec<[u8; 8]>>,
    pub owned: Vec<OwnedFlight>,
    /// Flights whose open handoff goes to this position or a sector it holds.
    pub incoming_handoffs: Vec<[u8; 8]>,
    /// The open point-outs asked by this position or of it, or of a sector it holds.
    pub pointouts: Vec<PointOutFact>,
    /// Conflict alerts open, and whether the conflict-alert cycle is running.
    pub ca_open: u32,
    pub ca_running: bool,
    /// Terrain alerts open; `None` when the run has no terrain service.
    pub terrain_open: Option<u32>,
    /// The terrain alert cycle is running in that frame (it is not while tracking has failed).
    pub terrain_running: bool,
    /// The holds: `Ok(None)` without a hold table, else the head row and the lines.
    pub holds: Result<HoldBrief, String>,
    pub feeds: Vec<FeedLine>,
    /// The marked emergencies with their details, one line each, facility wide (OA-CA-100); empty
    /// with none, and then the briefing is the one it was without them.
    pub emergencies: Vec<String>,
    pub raw_active: bool,
    pub raw_enters: u64,
    pub raw_exits: u64,
    pub not_shown: Vec<String>,
}

/// The briefing: the lines in order and the digest of their text.
// A7.2: cold struct, size guard waived; one per relief offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReliefBrief {
    pub lines: Vec<String>,
    pub sha256: [u8; 32],
}

fn name(n: &[u8; 8]) -> String {
    name_text(n)
}

fn idents(list: &[[u8; 8]]) -> String {
    let mut text = list
        .iter()
        .take(MAX_IDENTS)
        .map(name)
        .collect::<Vec<_>>()
        .join(" ");
    if list.len() > MAX_IDENTS {
        let _ = write!(text, " +{} MORE", list.len() - MAX_IDENTS);
    }
    text
}

/// `hhmmss` of the session clock reading, as the first line states the frame time.
#[must_use]
pub fn clock(ns: i64) -> String {
    const SECOND_NS: i64 = 1_000_000_000;
    let day = i64::rem_euclid(i64::div_euclid(ns, SECOND_NS), 86_400);
    format!("{:02}{:02}{:02}", day / 3600, day % 3600 / 60, day % 60)
}

/// `items` joined by `sep`, the first [`MAX_IDENTS`] of them and the count of the rest.
fn capped(items: &[String], sep: &str) -> String {
    let mut text = items
        .iter()
        .take(MAX_IDENTS)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(sep);
    if items.len() > MAX_IDENTS {
        let _ = write!(text, "{sep}+{} MORE", items.len() - MAX_IDENTS);
    }
    text
}

fn holder(h: Option<ControllerName>) -> String {
    h.map_or_else(|| "NONE".to_owned(), |n| name(&n))
}

fn numbers(items: &[(u8, &str)]) -> String {
    items
        .iter()
        .map(|(n, text)| format!("({n}) {text}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The point-out line: how many are open, and the first `MAX_IDENTS` with their two positions.
fn pointout_line(pointouts: &[PointOutFact]) -> String {
    let mut text = format!(
        "[2-2-4c.1(d)(2) POINT OUT AIRCRAFT] OPEN {}",
        pointouts.len()
    );
    for po in pointouts.iter().take(MAX_IDENTS) {
        let _ = write!(
            text,
            " | {} FROM {} TO {}",
            name(&po.ident),
            name(&po.from),
            name(&po.to)
        );
    }
    if pointouts.len() > MAX_IDENTS {
        let _ = write!(text, " | +{} MORE", pointouts.len() - MAX_IDENTS);
    }
    text
}

/// The (a)(2) line: the feeds and whether the tracker is the raw picture.
fn equipment_line(facts: &ReliefFacts) -> String {
    let feeds = if facts.feeds.is_empty() {
        "FEEDS NONE REPORTED".to_owned()
    } else {
        capped(
            &facts
                .feeds
                .iter()
                .map(|(feed, state)| format!("{feed} {state}"))
                .collect::<Vec<_>>(),
            ", ",
        )
    };
    let tracking = if facts.raw_active {
        "TRACKING FAILED - RAW POSITIONS ONLY, TRACK ALERTS NOT RUNNING"
    } else {
        "TRACKING NORMAL"
    };
    format!(
        "[2-2-4c.1(a)(2) EQUIPMENT] {feeds}; {tracking} (RAW STEPS DOWN {} RETURNS {})",
        facts.raw_enters, facts.raw_exits
    )
}

/// The (d)(3) line: the hold head row and at most [`MAX_IDENTS`] rows.
fn holds_line(holds: &Result<HoldBrief, String>) -> String {
    match holds {
        Ok(None) => "[2-2-4c.1(d)(3) HOLDING AIRCRAFT] NOT AVAILABLE (NO HOLD TABLE)".to_owned(),
        Ok(Some((head, rows))) => format!(
            "[2-2-4c.1(d)(3) HOLDING AIRCRAFT] {}{}",
            head.as_deref().unwrap_or("HOLDS 0"),
            if rows.is_empty() {
                String::new()
            } else {
                format!(" | {}", capped(rows, " | "))
            }
        ),
        Err(reason) => format!("[2-2-4c.1(d)(3) HOLDING AIRCRAFT] HOLD LIST NOT SHOWN: {reason}"),
    }
}

/// The traffic lines after the holds: owned, handed off, handoffs to the position, the alerts and
/// the NOT SHOWN lines.
fn traffic_lines(facts: &ReliefFacts) -> Vec<String> {
    let mut lines = Vec::new();
    // (5) Aircraft handed off but still in the airspace; the owned aircraft with them.
    let owned_idents: Vec<[u8; 8]> = facts.owned.iter().map(|f| f.ident).collect();
    lines.push(format!(
        "[2-2-4c.1(d) TRAFFIC] OWNED {}{}",
        facts.owned.len(),
        if owned_idents.is_empty() {
            String::new()
        } else {
            format!(" {}", idents(&owned_idents))
        }
    ));
    let handed: Vec<[u8; 8]> = facts
        .owned
        .iter()
        .filter(|f| f.handoff_to.is_some())
        .map(|f| f.ident)
        .collect();
    let doubtful = facts.owned.iter().filter(|f| f.doubtful).count();
    lines.push(format!(
        "[2-2-4c.1(d)(5) HANDED OFF STILL IN AIRSPACE] PENDING {}{}{}",
        handed.len(),
        if handed.is_empty() {
            String::new()
        } else {
            format!(" {}", idents(&handed))
        },
        if doubtful > 0 {
            format!("; {doubtful} OWNER OR HANDOFF IN DOUBT")
        } else {
            String::new()
        }
    ));
    // (11) Special problems: handoffs to accept, open alerts.
    lines.push(format!(
        "[2-2-4c.1(d)(11) SPECIAL PROBLEMS] HANDOFFS TO THIS POSITION AWAITING ACTION {}{}",
        facts.incoming_handoffs.len(),
        if facts.incoming_handoffs.is_empty() {
            String::new()
        } else {
            format!(" {}", idents(&facts.incoming_handoffs))
        }
    ));
    let ca = if facts.ca_running {
        format!("CONFLICT ALERTS OPEN {}", facts.ca_open)
    } else {
        "CONFLICT ALERTS NOT RUNNING".to_owned()
    };
    let terrain = match facts.terrain_open {
        _ if !facts.terrain_running => "TERRAIN ALERTS NOT RUNNING".to_owned(),
        Some(n) => format!("TERRAIN ALERTS OPEN {n}"),
        None => "TERRAIN ALERTS NOT AVAILABLE (NO TERRAIN SERVICE)".to_owned(),
    };
    lines.push(format!(
        "[2-2-4c.1(d)(11), 6-6-12] {ca}; {terrain}; ALL OPEN ALERTS ARE UNACKNOWLEDGED, THE SESSION HAS NO ACKNOWLEDGE INPUT"
    ));
    if facts.not_shown.is_empty() {
        lines.push("[2-2-4c.1(d)(11)] NOT SHOWN NONE REPORTED".to_owned());
    } else {
        for text in facts.not_shown.iter().take(MAX_IDENTS) {
            lines.push(format!("[2-2-4c.1(d)(11)] {text}"));
        }
        if facts.not_shown.len() > MAX_IDENTS {
            lines.push(format!(
                "[2-2-4c.1(d)(11)] +{} MORE NOT SHOWN LINES",
                facts.not_shown.len() - MAX_IDENTS
            ));
        }
    }
    lines
}

/// The lines held to their bounds: each at most [`MAX_LINE_BYTES`], ending in [`LINE_CUT`] when
/// cut, and the whole (each line and its newline) at most [`MAX_BRIEF_BYTES`], the lines that do
/// not fit replaced by one `+N MORE LINES` line that is inside the bound. The lines are ASCII.
fn clamp(lines: Vec<String>) -> Vec<String> {
    let cut = |mut line: String| {
        if line.len() > MAX_LINE_BYTES {
            line.truncate(MAX_LINE_BYTES - LINE_CUT.len());
            line.push_str(LINE_CUT);
        }
        line
    };
    let lines: Vec<String> = lines.into_iter().map(cut).collect();
    let total: usize = lines.iter().map(|l| l.len() + 1).sum();
    if total <= MAX_BRIEF_BYTES {
        return lines;
    }
    let mut kept = Vec::new();
    let mut used = 0usize;
    let count = lines.len();
    for line in lines {
        if used + line.len() + 1 > MAX_BRIEF_BYTES - MORE_LINES_ROOM {
            break;
        }
        used += line.len() + 1;
        kept.push(line);
    }
    kept.push(format!("+{} MORE LINES", count - kept.len()));
    kept
}

/// ` (LABEL)` when the host names the unit, else nothing.
fn label_text(facts: &ReliefFacts, unit: u32) -> String {
    usize::try_from(unit)
        .ok()
        .and_then(|n| n.checked_sub(1))
        .and_then(|at| facts.labels.get(at))
        .map_or_else(String::new, |label| format!(" ({label})"))
}

/// Builds the briefing for the relief of `facts.outgoing` by `facts.incoming` at the unit.
#[must_use]
pub fn build(facts: &ReliefFacts) -> ReliefBrief {
    let mut lines = vec![format!(
        "RELIEF UNIT {}{} {} TO {} AS OF {} SOURCE {SOURCE}",
        facts.unit,
        label_text(facts, facts.unit),
        name(&facts.outgoing),
        name(&facts.incoming),
        clock(facts.as_of_ns)
    )];
    // The emergencies come first of all, so that no cut of the briefing's length takes one.
    lines.extend(
        facts
            .emergencies
            .iter()
            .map(|line| format!("[2-2-4c.1(d)(11) SPECIAL PROBLEMS] {line}")),
    );
    lines.push(equipment_line(facts));
    // (9) Special instructions: only the sectors held are known to the session.
    let sectors = match &facts.sectors_held {
        None => "NOT AVAILABLE (NO SECTOR CONFIG)".to_owned(),
        Some(held) if held.is_empty() => "NONE".to_owned(),
        Some(held) => idents(held),
    };
    lines.push(format!(
        "[2-2-4c.1(a)(9) SPECIAL INSTRUCTIONS: SECTORS HELD] {sectors}"
    ));
    // (10) Staffing.
    lines.push(format!(
        "[2-2-4c.1(a)(10) STAFFING] {}",
        facts
            .staffing
            .iter()
            .zip(1u32..)
            .map(|(held, unit)| format!("UNIT {unit}{} {}", label_text(facts, unit), holder(*held)))
            .collect::<Vec<_>>()
            .join(" ")
    ));
    // Traffic, last. (2) point-outs, then (3) holds.
    lines.push(pointout_line(&facts.pointouts));
    lines.push(holds_line(&facts.holds));
    lines.extend(traffic_lines(facts));
    lines.push(format!(
        "NOT AVAILABLE (a): {}",
        numbers(&UNAVAILABLE_ITEMS)
    ));
    lines.push(format!(
        "NOT AVAILABLE (d): {}; FLIGHT DATA CHANGES OTHER THAN HANDOFFS",
        numbers(&UNAVAILABLE_TRAFFIC)
    ));
    lines.push(
        "2-2-4f: THE RELIEVING CONTROLLER RESOLVES OPEN QUESTIONS BEFORE ACCEPT; BOTH SHARE THE BRIEFING"
            .to_owned(),
    );
    // The console shows ASCII only; so does the briefing, which makes every cut of a line safe.
    for line in &mut lines {
        *line = line
            .chars()
            .map(|c| {
                if c.is_ascii_graphic() || c == ' ' {
                    c
                } else {
                    '?'
                }
            })
            .collect();
    }
    let lines = clamp(lines);
    let mut text = String::new();
    for line in &lines {
        text.push_str(line);
        text.push('\n');
    }
    ReliefBrief {
        lines,
        sha256: oa_sha256::core::sha256::sha256(text.as_bytes()),
    }
}

/// The longest prefix of a page: `BRIEF 999/999 L999/999 999/999 `, three digits being more pages
/// or lines than a briefing has.
const PAGE_PREFIX_MAX: usize = 31;

/// The briefing as the console reads it: each line cut into parts of at most `row_bytes` less the
/// prefix, every part a page `BRIEF page/pages Lline/lines [part/parts] text`. Joining the parts of
/// a line, in order, gives the line exactly. `row_bytes` is what a console row holds after the
/// notice the console adds to every row; a width too small to carry any text gives no pages.
#[must_use]
pub fn pages(lines: &[String], row_bytes: usize) -> Vec<String> {
    let width = row_bytes.saturating_sub(PAGE_PREFIX_MAX);
    if width == 0 {
        return Vec::new();
    }
    // The lines are ASCII (see `build`), so a byte cut is a character cut.
    let parts: Vec<Vec<String>> = lines
        .iter()
        .map(|line| {
            let mut cuts: Vec<String> = line
                .as_bytes()
                .chunks(width)
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                .collect();
            if cuts.is_empty() {
                cuts.push(String::new());
            }
            cuts
        })
        .collect();
    let total: usize = parts.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for (at, cuts) in parts.iter().enumerate() {
        for (part, text) in cuts.iter().enumerate() {
            let mut page = format!(
                "BRIEF {}/{total} L{}/{}",
                out.len() + 1,
                at + 1,
                lines.len()
            );
            if cuts.len() > 1 {
                let _ = write!(page, " {}/{}", part + 1, cuts.len());
            }
            page.push(' ');
            page.push_str(text);
            out.push(page);
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn n(text: &str) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[..text.len()].copy_from_slice(text.as_bytes());
        out
    }

    fn facts() -> ReliefFacts {
        ReliefFacts {
            as_of_ns: 45_296_000_000_000,
            unit: 1,
            outgoing: n("ALPHA"),
            incoming: n("BRAVO"),
            staffing: vec![Some(n("ALPHA")), None],
            labels: Vec::new(),
            sectors_held: Some(vec![n("S1"), n("S2")]),
            owned: vec![
                OwnedFlight {
                    ident: n("ABC101"),
                    handoff_to: Some(n("SECTOR2")),
                    doubtful: false,
                },
                OwnedFlight {
                    ident: n("ABC102"),
                    handoff_to: None,
                    doubtful: true,
                },
            ],
            incoming_handoffs: vec![n("XYZ9")],
            pointouts: vec![
                PointOutFact {
                    ident: n("ABC101"),
                    from: n("ALPHA"),
                    to: n("S3"),
                },
                PointOutFact {
                    ident: n("QRS7"),
                    from: n("S4"),
                    to: n("S1"),
                },
            ],
            ca_open: 2,
            ca_running: true,
            terrain_open: Some(1),
            terrain_running: true,
            holds: Ok(Some((
                Some("HOLDS 1 EFC PASSED 0 DUE 0".into()),
                vec!["H1".into()],
            ))),
            feeds: vec![("TRACK".into(), "LIVE".into())],
            emergencies: Vec::new(),
            raw_active: false,
            raw_enters: 0,
            raw_exits: 0,
            not_shown: vec!["TRACKS NOT SHOWN 3".into()],
        }
    }

    fn text(b: &ReliefBrief) -> String {
        b.lines.join("\n")
    }

    // Derivation: each marked emergency is a line of the briefing under the special problems
    // item, ahead of the equipment line, and with none the briefing is as it was.
    // REQ: OA-CA-100
    #[test]
    fn the_marked_emergencies_lead_the_briefing() {
        let none = build(&facts());
        let mut some = facts();
        some.emergencies = vec!["EMERGENCY E1 ABC101".into(), "EMERGENCY E2 ABC102".into()];
        let with = build(&some);
        let added: Vec<&str> = with
            .lines
            .iter()
            .filter(|l| !none.lines.contains(l))
            .map(String::as_str)
            .collect();
        assert_eq!(
            added,
            [
                "[2-2-4c.1(d)(11) SPECIAL PROBLEMS] EMERGENCY E1 ABC101",
                "[2-2-4c.1(d)(11) SPECIAL PROBLEMS] EMERGENCY E2 ABC102",
            ]
        );
        let at = |start: &str| with.lines.iter().position(|l| l.starts_with(start));
        assert_eq!(at("[2-2-4c.1(d)(11)"), Some(1), "{:?}", with.lines);
        assert_eq!(at("[2-2-4c.1(a)(2)"), Some(3), "{:?}", with.lines);
        assert_eq!(with.lines.len(), none.lines.len() + 2);
    }

    // REQ: OA-FLT-067
    #[test]
    fn every_state_item_has_its_line_with_the_paragraph_and_the_rest_is_listed_not_available() {
        let b = build(&facts());
        let t = text(&b);
        for want in [
            "RELIEF UNIT 1 ALPHA TO BRAVO AS OF 123456 SOURCE JO 7210.3EE 2-2-4c.1(a)(d), 2-2-4f, 6-6-12",
            "[2-2-4c.1(a)(2) EQUIPMENT] TRACK LIVE; TRACKING NORMAL (RAW STEPS DOWN 0 RETURNS 0)",
            "[2-2-4c.1(a)(9) SPECIAL INSTRUCTIONS: SECTORS HELD] S1 S2",
            "[2-2-4c.1(a)(10) STAFFING] UNIT 1 ALPHA UNIT 2 NONE",
            "[2-2-4c.1(d)(2) POINT OUT AIRCRAFT] OPEN 2 | ABC101 FROM ALPHA TO S3 | QRS7 FROM S4 TO S1",
            "[2-2-4c.1(d)(3) HOLDING AIRCRAFT] HOLDS 1 EFC PASSED 0 DUE 0 | H1",
            "[2-2-4c.1(d) TRAFFIC] OWNED 2 ABC101 ABC102",
            "[2-2-4c.1(d)(5) HANDED OFF STILL IN AIRSPACE] PENDING 1 ABC101; 1 OWNER OR HANDOFF IN DOUBT",
            "[2-2-4c.1(d)(11) SPECIAL PROBLEMS] HANDOFFS TO THIS POSITION AWAITING ACTION 1 XYZ9",
            "CONFLICT ALERTS OPEN 2; TERRAIN ALERTS OPEN 1; ALL OPEN ALERTS ARE UNACKNOWLEDGED",
            "[2-2-4c.1(d)(11)] TRACKS NOT SHOWN 3",
            "NOT AVAILABLE (a): (1) STATUS INFORMATION AREA; (3) AIRPORT CONDITIONS;",
            "(15) COMMUNICATION STATUS",
            "NOT AVAILABLE (d): (1) SPECIAL ACTIVITY AIRCRAFT; (4) PRIMARY TARGETS WITH NO ALPHANUMERICS;",
            "(12) UAS ACTIVITY; FLIGHT DATA CHANGES OTHER THAN HANDOFFS",
            "2-2-4f: THE RELIEVING CONTROLLER RESOLVES OPEN QUESTIONS BEFORE ACCEPT",
        ] {
            assert!(t.contains(want), "{want}\n{t}");
        }
        // Items (a)(1) to (15): the answered ones are lines, every other one is named once.
        let named: usize = UNAVAILABLE_ITEMS.len() + 3;
        assert_eq!(named, 15);
        for (num, label) in UNAVAILABLE_ITEMS {
            assert!(t.contains(&format!("({num}) {label}")), "{num}");
        }
        // Traffic last: the traffic lines come after the staffing line.
        let at = |s: &str| t.find(s).unwrap();
        assert!(at("(a)(10) STAFFING") < at("(d)(2) POINT OUT"));
        assert!(at("(d)(2) POINT OUT") < at("(d)(3) HOLDING"));
        assert!(at("(d)(3) HOLDING") < at("(d) TRAFFIC] OWNED"));
    }

    // REQ: OA-FLT-067
    #[test]
    fn missing_state_says_not_available_and_the_raw_picture_says_alerts_are_not_running() {
        let mut f = facts();
        f.sectors_held = None;
        f.holds = Ok(None);
        f.terrain_open = None;
        f.feeds.clear();
        f.not_shown.clear();
        f.owned.clear();
        f.incoming_handoffs.clear();
        f.pointouts.clear();
        let t = text(&build(&f));
        for want in [
            "SPECIAL INSTRUCTIONS: SECTORS HELD] NOT AVAILABLE (NO SECTOR CONFIG)",
            "NOT AVAILABLE (NO HOLD TABLE)",
            "TERRAIN ALERTS NOT AVAILABLE (NO TERRAIN SERVICE)",
            "FEEDS NONE REPORTED",
            "NOT SHOWN NONE REPORTED",
            "[2-2-4c.1(d) TRAFFIC] OWNED 0\n",
            "[2-2-4c.1(d)(2) POINT OUT AIRCRAFT] OPEN 0\n",
        ] {
            assert!(t.contains(want), "{want}\n{t}");
        }
        f.raw_active = true;
        f.ca_running = false;
        f.terrain_running = false;
        f.raw_enters = 1;
        let t = text(&build(&f));
        assert!(t.contains("TRACKING FAILED - RAW POSITIONS ONLY, TRACK ALERTS NOT RUNNING (RAW STEPS DOWN 1 RETURNS 0)"));
        assert!(
            t.contains("CONFLICT ALERTS NOT RUNNING; TERRAIN ALERTS NOT RUNNING;"),
            "{t}"
        );
        let mut f = facts();
        f.holds = Err("the session clock is before a hold's last change".into());
        assert!(text(&build(&f)).contains("HOLD LIST NOT SHOWN: the session clock"));
    }

    // REQ: OA-FLT-067
    #[test]
    fn a_long_list_is_cut_at_twelve_and_counted_and_the_digest_follows_the_text() {
        let mut f = facts();
        f.owned = (0..15)
            .map(|i| OwnedFlight {
                ident: n(&format!("AC{i:02}")),
                handoff_to: None,
                doubtful: false,
            })
            .collect();
        let b = build(&f);
        let t = text(&b);
        assert!(t.contains("OWNED 15 AC00 AC01"), "{t}");
        assert!(t.contains("AC11 +3 MORE"), "{t}");
        assert!(!t.contains("AC12"));
        assert_eq!(b, build(&f));
        let mut g = f.clone();
        g.ca_open = 3;
        assert_ne!(build(&g).sha256, b.sha256);
    }

    // REQ: OA-FLT-067
    #[test]
    fn point_outs_are_listed_and_a_long_list_is_cut_at_twelve_and_counted() {
        let mut f = facts();
        f.pointouts = (0..13)
            .map(|i| PointOutFact {
                ident: n(&format!("PO{i:02}")),
                from: n("S4"),
                to: n("S1"),
            })
            .collect();
        let t = text(&build(&f));
        assert!(t.contains("OPEN 13 | PO00 FROM S4 TO S1 | PO01"), "{t}");
        assert!(t.contains("| PO11 FROM S4 TO S1 | +1 MORE\n"), "{t}");
        assert!(!t.contains("PO12"));
        f.pointouts.truncate(12);
        assert!(!text(&build(&f)).contains("MORE"));
        let mut g = facts();
        g.pointouts.pop();
        assert_ne!(build(&g).sha256, build(&facts()).sha256);
    }
    fn many(count: usize, make: impl Fn(usize) -> String) -> Vec<String> {
        (0..count).map(make).collect()
    }

    // Derivation: each list is cut at MAX_IDENTS (12); 12 entries show whole with no count and 13
    // show 12 and `+1 MORE`, the 13th entry never named.
    // REQ: OA-FLT-067
    #[test]
    fn every_list_is_cut_at_twelve_and_not_at_twelve_exactly() {
        let flight = |i: usize| OwnedFlight {
            ident: n(&format!("AC{i:02}")),
            handoff_to: Some(n("S2")),
            doubtful: false,
        };
        for (count, cut) in [(12usize, false), (13, true)] {
            let mut f = facts();
            f.owned = (0..count).map(flight).collect();
            f.incoming_handoffs = (0..count).map(|i| n(&format!("IN{i:02}"))).collect();
            f.holds = Ok(Some((
                Some("HOLDS 13".into()),
                many(count, |i| format!("HOLDROW{i:02}")),
            )));
            f.feeds = many(count, |i| format!("FEED{i:02}"))
                .into_iter()
                .map(|feed| (feed, "LIVE".to_owned()))
                .collect();
            f.not_shown = many(count, |i| format!("NOTSHOWN{i:02} NOT SHOWN"));
            let t = text(&build(&f));
            let last = count - 1;
            for (shown, hidden_at, more) in [
                ("AC11 +1 MORE", "AC12", "PENDING 13 AC00"),
                ("IN11 +1 MORE", "IN12", "AWAITING ACTION 13 IN00"),
                ("| HOLDROW11 | +1 MORE", "HOLDROW12", "HOLDS 13"),
                ("FEED11 LIVE, +1 MORE", "FEED12", "FEED00 LIVE, FEED01"),
                (
                    "[2-2-4c.1(d)(11)] +1 MORE NOT SHOWN LINES",
                    "NOTSHOWN12",
                    "NOTSHOWN11",
                ),
            ] {
                assert_eq!(t.contains(shown), cut, "{count} {shown}\n{t}");
                assert!(!t.contains(hidden_at), "{count} {hidden_at}\n{t}");
                assert!(t.contains(more) || !cut, "{more}\n{t}");
            }
            assert!(t.contains(&format!("OWNED {count} AC00")), "{t}");
            assert!(t.contains(&format!("AC{:02}", last.min(11))), "{t}");
            assert_eq!(t.contains("MORE"), cut, "{count}\n{t}");
        }
    }

    // Derivation: with every list far past its cut and every name at its longest, the briefing is
    // under MAX_BRIEF_BYTES, so 200 offers write at most 200 x that to the journal (1.6 MiB of its
    // 16 MiB), whatever the session holds.
    // REQ: OA-FLT-067
    #[test]
    fn a_briefing_of_the_fullest_session_stays_under_its_bound() {
        let mut f = facts();
        let long = "N".repeat(8);
        f.owned = (0..2000)
            .map(|_| OwnedFlight {
                ident: n(&long),
                handoff_to: Some(n(&long)),
                doubtful: true,
            })
            .collect();
        f.incoming_handoffs = vec![n(&long); 2000];
        f.sectors_held = Some(vec![n(&long); 2000]);
        f.pointouts = vec![
            PointOutFact {
                ident: n(&long),
                from: n(&long),
                to: n(&long),
            };
            2000
        ];
        f.holds = Ok(Some((Some("H".repeat(60)), many(1024, |_| "R".repeat(90)))));
        f.feeds = many(1024, |_| "F".repeat(8))
            .into_iter()
            .map(|feed| (feed, "SLOW 2147483647 MS".to_owned()))
            .collect();
        f.not_shown = many(1024, |_| "X".repeat(90));
        f.raw_active = true;
        f.raw_enters = u64::MAX;
        f.raw_exits = u64::MAX;
        let b = build(&f);
        let bytes: usize = b.lines.iter().map(|l| l.len() + 1).sum();
        assert!(bytes <= MAX_BRIEF_BYTES, "{bytes}");
        assert!(
            bytes >= MAX_BRIEF_BYTES / 4,
            "the test is not the fullest: {bytes}"
        );
    }

    // Derivation: every part of every line is a page of at most the row width; the parts of a line
    // joined are the line exactly, in order, and a line that fits is one page with no part number.
    // REQ: OA-FLT-067
    #[test]
    fn the_pages_carry_every_line_exactly() {
        let b = build(&facts());
        for row in [128usize, 100, 40] {
            let pages = pages(&b.lines, row);
            assert!(!pages.is_empty());
            let total = pages.len();
            let mut rebuilt: Vec<String> = Vec::new();
            for (i, page) in pages.iter().enumerate() {
                assert!(page.len() <= row, "{row} {}", page.len());
                let mut words = page.splitn(4, ' ');
                assert_eq!(words.next(), Some("BRIEF"));
                assert_eq!(words.next(), Some(format!("{}/{total}", i + 1).as_str()));
                let line_no = words.next().unwrap();
                assert!(line_no.starts_with('L'), "{page}");
                let rest = words.next().unwrap();
                let (part, text) = match rest.split_once(' ') {
                    Some((p, t))
                        if p.contains('/')
                            && p.bytes().all(|c| c.is_ascii_digit() || c == b'/') =>
                    {
                        (Some(p), t)
                    }
                    _ => (None, rest),
                };
                if part.is_none_or(|p| p.starts_with("1/")) {
                    rebuilt.push(String::new());
                }
                rebuilt.last_mut().unwrap().push_str(text);
            }
            assert_eq!(rebuilt, b.lines, "{row}");
        }
        assert!(pages(&b.lines, PAGE_PREFIX_MAX).is_empty());
        assert_eq!(pages(&["".to_owned()], 128), ["BRIEF 1/1 L1/1 "]);
    }

    // Derivation: a name that is not ASCII is shown as `?`, as the console would, so no cut of a
    // line falls inside a character.
    // REQ: OA-FLT-067
    #[test]
    fn a_line_is_ascii_whatever_a_feed_is_called() {
        let mut f = facts();
        f.feeds = vec![("F\u{e9}ED".into(), "LIVE".into())];
        let b = build(&f);
        assert!(text(&b).contains("F?ED LIVE"));
        assert!(b.lines.iter().all(|l| l.is_ascii()));
    }
    // Derivation: a line of exactly MAX_LINE_BYTES is kept whole and one byte more is cut to
    // MAX_LINE_BYTES ending in the marker; the NOT SHOWN line is its text and an 18-byte prefix.
    // REQ: OA-FLT-067
    #[test]
    fn an_overlong_line_is_cut_at_its_maximum_with_a_visible_marker() {
        let prefix = "[2-2-4c.1(d)(11)] ".len();
        let line_with = |text_len: usize| {
            let mut f = facts();
            f.not_shown = vec!["X".repeat(text_len)];
            build(&f)
                .lines
                .into_iter()
                .find(|l| l.starts_with("[2-2-4c.1(d)(11)] X"))
                .unwrap()
        };
        let exact = line_with(MAX_LINE_BYTES - prefix);
        assert_eq!(exact.len(), MAX_LINE_BYTES);
        assert!(!exact.ends_with(LINE_CUT));
        let over = line_with(MAX_LINE_BYTES - prefix + 1);
        assert_eq!(over.len(), MAX_LINE_BYTES);
        assert!(over.ends_with("XX +CUT"), "{over}");
    }

    // Derivation: lines totalling exactly MAX_BRIEF_BYTES (each plus its newline) are kept; one
    // byte more cuts the tail, replaced by a `+N MORE LINES` line, the whole inside the bound.
    // REQ: OA-FLT-067
    #[test]
    fn the_total_is_cut_at_the_bound_with_a_count_of_the_lines_left_out() {
        let sized = |total: usize| {
            let mut lines = Vec::new();
            let mut left = total;
            while left > 0 {
                let take = left.min(MAX_LINE_BYTES + 1);
                lines.push("L".repeat(take - 1));
                left -= take;
            }
            lines
        };
        let bytes = |lines: &[String]| lines.iter().map(|l| l.len() + 1).sum::<usize>();
        let exact = sized(MAX_BRIEF_BYTES);
        assert_eq!(bytes(&exact), MAX_BRIEF_BYTES);
        assert_eq!(clamp(exact.clone()), exact);
        let over = sized(MAX_BRIEF_BYTES + 1);
        let cut = clamp(over.clone());
        assert!(bytes(&cut) <= MAX_BRIEF_BYTES, "{}", bytes(&cut));
        let more = cut.last().unwrap();
        let kept = cut.len() - 1;
        assert_eq!(more, &format!("+{} MORE LINES", over.len() - kept));
        assert_eq!(&cut[..kept], &over[..kept]);
    }

    // Derivation: lines of 101 bytes take 102 with their newline; 80 of them are 8160 bytes, exactly the room
    // left for kept lines (8192 less 32), so 80 are kept and the line that would pass it is the first left out.
    // REQ: OA-FLT-067
    #[test]
    fn the_lines_kept_are_those_that_end_inside_the_room_left_for_the_count() {
        let lines = |n: usize| vec!["L".repeat(101); n];
        let cut = clamp(lines(81));
        assert_eq!(cut.len(), 81);
        assert_eq!(&cut[..80], &lines(80)[..]);
        assert_eq!(cut[80], "+1 MORE LINES");
        let cut = clamp(lines(100));
        assert_eq!(cut.len(), 81);
        assert_eq!(cut[80], "+20 MORE LINES");
        // Lines of 99 bytes (100 with the newline): 81 fit inside 8160 and the 82nd does not.
        let cut = clamp(vec!["M".repeat(99); 100]);
        assert_eq!(cut.len(), 82);
        assert_eq!(cut[81], "+19 MORE LINES");
        // A line that ends one byte past the room is left out with the lines after it: 79 of 101 bytes are 8058.
        let mut tail = vec!["L".repeat(101); 79];
        tail.push("T".repeat(102));
        tail.extend(vec!["W".repeat(20); 12]);
        let cut = clamp(tail);
        assert_eq!(cut.len(), 80);
        assert_eq!(cut[79], "+13 MORE LINES");
    }

    // Derivation: the host's label of the unit follows its number in parentheses, and a unit with no label has none.
    // REQ: OA-FLT-067
    #[test]
    fn a_unit_is_named_by_its_label_when_the_host_gives_one() {
        let mut f = facts();
        f.unit = 2;
        f.labels = vec!["ONE".to_owned(), "TWO".to_owned()];
        assert_eq!(label_text(&f, 1), " (ONE)");
        assert_eq!(label_text(&f, 2), " (TWO)");
        assert_eq!(label_text(&f, 3), "");
        assert_eq!(label_text(&f, 0), "");
        assert!(build(&f).lines[0].starts_with("RELIEF UNIT 2 (TWO) "));
        f.labels.clear();
        assert!(build(&f).lines[0].starts_with("RELIEF UNIT 2 "));
        assert_eq!(label_text(&f, 2), "");
    }

    // Derivation: sectors held that are an empty list read NONE, and a text that is not printable ASCII has each
    // character that is not one (a tab, a letter with an accent) replaced by one `?`.
    // REQ: OA-FLT-067
    #[test]
    fn an_empty_list_of_sectors_reads_none_and_a_character_outside_ascii_is_a_question_mark() {
        let mut f = facts();
        f.sectors_held = Some(Vec::new());
        assert!(build(&f)
            .lines
            .iter()
            .any(|l| l == "[2-2-4c.1(a)(9) SPECIAL INSTRUCTIONS: SECTORS HELD] NONE"));
        f.not_shown = vec!["A B\t\u{e9}~".to_owned()];
        assert!(build(&f)
            .lines
            .iter()
            .any(|l| l == "[2-2-4c.1(d)(11)] A B??~"));
    }
}
