//! The position relief briefing (OA-FLT-067). Core: facts in, lines out, no I/O.
//!
//! The lines follow FAA Order JO 7210.3EE paragraph 2-2-4c.1, the position relief checklist: its
//! item list (a)(1) to (15), the traffic sub-items (d)(1) to (12) that go last, and paragraph
//! 2-2-4f, which makes the relieving specialist responsible for resolving open questions before
//! accepting. Paragraph 6-6-12 asks that the EDST information be part of the list; the conflict
//! alert state here stands in for it. Each line carries the paragraph item it answers. An item the
//! session has no state for is not given a line of its own: it is named in the `NOT AVAILABLE`
//! lines, so nothing on the checklist is silently dropped. The order and the wording are ours.

use crate::signin::ControllerName;
use std::fmt::Write as _;

/// The most identifiers one line names before it counts the rest.
pub const MAX_IDENTS: usize = 12;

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

/// Traffic sub-items (d) with no state in this session.
pub const UNAVAILABLE_TRAFFIC: [(u8, &str); 9] = [
    (1, "SPECIAL ACTIVITY AIRCRAFT"),
    (2, "POINT OUT AIRCRAFT"),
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

/// One surveillance feed, as `(name, state)` text.
pub type FeedLine = (String, String);

/// The hold list as the briefing takes it: the head row and the lines, or none without a table.
pub type HoldBrief = Option<(Option<String>, Vec<String>)>;

/// What the session knows, as the briefing needs it. `None` or an `Err` is state the run does not
/// have, and the line says so.
// A7.2: cold struct, size guard waived; one per briefing.
#[derive(Clone, Debug)]
pub struct ReliefFacts {
    pub unit: u32,
    pub outgoing: ControllerName,
    pub incoming: ControllerName,
    pub staffing: [Option<ControllerName>; 2],
    /// The sectors the position holds; `None` when the run has no sector config.
    pub sectors_held: Option<Vec<[u8; 8]>>,
    pub owned: Vec<OwnedFlight>,
    /// Flights whose open handoff goes to this position or a sector it holds.
    pub incoming_handoffs: Vec<[u8; 8]>,
    /// Conflict alerts open, and whether the conflict-alert cycle is running.
    pub ca_open: u32,
    pub ca_running: bool,
    /// Terrain alerts open; `None` when the run has no terrain service.
    pub terrain_open: Option<u32>,
    /// The holds: `Ok(None)` without a hold table, else the head row and the lines.
    pub holds: Result<HoldBrief, String>,
    pub feeds: Vec<FeedLine>,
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
    crate::sectors::name_text(n)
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

/// Builds the briefing for the relief of `facts.outgoing` by `facts.incoming` at the unit.
#[must_use]
pub fn build(facts: &ReliefFacts) -> ReliefBrief {
    let mut lines = vec![format!(
        "RELIEF UNIT {} {} TO {} SOURCE {SOURCE}",
        facts.unit,
        name(&facts.outgoing),
        name(&facts.incoming)
    )];
    // (2) Equipment: the feeds and whether the tracker is the raw picture.
    let feeds = if facts.feeds.is_empty() {
        "FEEDS NONE REPORTED".to_owned()
    } else {
        facts
            .feeds
            .iter()
            .map(|(feed, state)| format!("{feed} {state}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let tracking = if facts.raw_active {
        "TRACKING FAILED - RAW POSITIONS ONLY, TRACK ALERTS NOT RUNNING"
    } else {
        "TRACKING NORMAL"
    };
    lines.push(format!(
        "[2-2-4c.1(a)(2) EQUIPMENT] {feeds}; {tracking} (RAW STEPS DOWN {} RETURNS {})",
        facts.raw_enters, facts.raw_exits
    ));
    // (9) Configuration.
    let sectors = match &facts.sectors_held {
        None => "SECTORS NOT AVAILABLE (NO SECTOR CONFIG)".to_owned(),
        Some(held) if held.is_empty() => "SECTORS HELD NONE".to_owned(),
        Some(held) => format!("SECTORS HELD {}", idents(held)),
    };
    lines.push(format!("[2-2-4c.1(a)(9) CONFIGURATION] {sectors}"));
    // (10) Staffing.
    lines.push(format!(
        "[2-2-4c.1(a)(10) STAFFING] UNIT 1 {} UNIT 2 {}",
        holder(facts.staffing[0]),
        holder(facts.staffing[1])
    ));
    // Traffic, last. (3) holds.
    lines.push(match &facts.holds {
        Ok(None) => "[2-2-4c.1(d)(3) HOLDING AIRCRAFT] NOT AVAILABLE (NO HOLD TABLE)".to_owned(),
        Ok(Some((head, rows))) => format!(
            "[2-2-4c.1(d)(3) HOLDING AIRCRAFT] {}{}",
            head.as_deref().unwrap_or("HOLDS 0"),
            rows.iter().fold(String::new(), |mut text, row| {
                let _ = write!(text, " | {row}");
                text
            })
        ),
        Err(reason) => format!("[2-2-4c.1(d)(3) HOLDING AIRCRAFT] HOLD LIST NOT SHOWN: {reason}"),
    });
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
        _ if facts.raw_active => "TERRAIN ALERTS NOT RUNNING".to_owned(),
        Some(n) => format!("TERRAIN ALERTS OPEN {n}"),
        None => "TERRAIN ALERTS NOT AVAILABLE (NO TERRAIN SERVICE)".to_owned(),
    };
    lines.push(format!(
        "[2-2-4c.1(d)(11), 6-6-12] {ca}; {terrain}; ALL OPEN ALERTS ARE UNACKNOWLEDGED, THE SESSION HAS NO ACKNOWLEDGE INPUT"
    ));
    if facts.not_shown.is_empty() {
        lines.push("[2-2-4c.1(d)(11)] NOT SHOWN NONE REPORTED".to_owned());
    } else {
        for text in &facts.not_shown {
            lines.push(format!("[2-2-4c.1(d)(11)] {text}"));
        }
    }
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
    let mut text = String::new();
    for line in &lines {
        text.push_str(line);
        text.push('\n');
    }
    ReliefBrief {
        lines,
        sha256: oa_sha256::sha256(text.as_bytes()),
    }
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
            unit: 1,
            outgoing: n("ALPHA"),
            incoming: n("BRAVO"),
            staffing: [Some(n("ALPHA")), None],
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
            ca_open: 2,
            ca_running: true,
            terrain_open: Some(1),
            holds: Ok(Some((
                Some("HOLDS 1 EFC PASSED 0 DUE 0".into()),
                vec!["H1".into()],
            ))),
            feeds: vec![("TRACK".into(), "LIVE".into())],
            raw_active: false,
            raw_enters: 0,
            raw_exits: 0,
            not_shown: vec!["TRACKS NOT SHOWN 3".into()],
        }
    }

    fn text(b: &ReliefBrief) -> String {
        b.lines.join("\n")
    }

    // REQ: OA-FLT-067
    #[test]
    fn every_state_item_has_its_line_with_the_paragraph_and_the_rest_is_listed_not_available() {
        let b = build(&facts());
        let t = text(&b);
        for want in [
            "RELIEF UNIT 1 ALPHA TO BRAVO SOURCE JO 7210.3EE 2-2-4c.1(a)(d), 2-2-4f, 6-6-12",
            "[2-2-4c.1(a)(2) EQUIPMENT] TRACK LIVE; TRACKING NORMAL (RAW STEPS DOWN 0 RETURNS 0)",
            "[2-2-4c.1(a)(9) CONFIGURATION] SECTORS HELD S1 S2",
            "[2-2-4c.1(a)(10) STAFFING] UNIT 1 ALPHA UNIT 2 NONE",
            "[2-2-4c.1(d)(3) HOLDING AIRCRAFT] HOLDS 1 EFC PASSED 0 DUE 0 | H1",
            "[2-2-4c.1(d) TRAFFIC] OWNED 2 ABC101 ABC102",
            "[2-2-4c.1(d)(5) HANDED OFF STILL IN AIRSPACE] PENDING 1 ABC101; 1 OWNER OR HANDOFF IN DOUBT",
            "[2-2-4c.1(d)(11) SPECIAL PROBLEMS] HANDOFFS TO THIS POSITION AWAITING ACTION 1 XYZ9",
            "CONFLICT ALERTS OPEN 2; TERRAIN ALERTS OPEN 1; ALL OPEN ALERTS ARE UNACKNOWLEDGED",
            "[2-2-4c.1(d)(11)] TRACKS NOT SHOWN 3",
            "NOT AVAILABLE (a): (1) STATUS INFORMATION AREA; (3) AIRPORT CONDITIONS;",
            "(15) COMMUNICATION STATUS",
            "NOT AVAILABLE (d): (1) SPECIAL ACTIVITY AIRCRAFT; (2) POINT OUT AIRCRAFT;",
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
        assert!(at("(a)(10) STAFFING") < at("(d)(3) HOLDING"));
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
        let t = text(&build(&f));
        for want in [
            "SECTORS NOT AVAILABLE (NO SECTOR CONFIG)",
            "NOT AVAILABLE (NO HOLD TABLE)",
            "TERRAIN ALERTS NOT AVAILABLE (NO TERRAIN SERVICE)",
            "FEEDS NONE REPORTED",
            "NOT SHOWN NONE REPORTED",
            "[2-2-4c.1(d) TRAFFIC] OWNED 0\n",
        ] {
            assert!(t.contains(want), "{want}\n{t}");
        }
        f.raw_active = true;
        f.ca_running = false;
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
}
