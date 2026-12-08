//! Sign-in and relief of the demo's four positions (OA-DEMO-013): the console's own entries, texts and
//! briefing on the recorded hour, and their replay from the input log.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::*;

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";

fn unhex(text: &str) -> [u8; 32] {
    let mut want = [0u8; 32];
    for (n, b) in want.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[n * 2..n * 2 + 2], 16).unwrap();
    }
    want
}

fn load(position: SectorPosition) -> DemoEngine {
    let cut = std::fs::read(CUT_PATH).unwrap();
    let sector = std::fs::read(SECTOR_PATH).unwrap();
    from_demo_assets_at(
        &cut,
        unhex(CUT_SHA256),
        &sector,
        unhex(SECTOR_SHA256),
        position,
    )
    .unwrap()
    .0
}

/// A session of free play at ten minutes into the hour, worked from LOW NW.
fn session() -> Session {
    let mut session = Session::new(load(SectorPosition::LowNw), None).unwrap();
    session.run_to(600_000).unwrap();
    session
}

fn say(session: &mut Session, line: &str) -> String {
    session.enter(line).unwrap();
    session.engine().response().to_owned()
}

/// A page of the briefing without its `BRIEF a/b La/c [x/y] ` prefix: the line number and the text.
fn unpage(page: &str) -> (usize, String) {
    let mut words = page.splitn(5, ' ');
    assert_eq!(words.next(), Some("BRIEF"));
    words.next().unwrap();
    let line = words.next().unwrap().trim_start_matches('L');
    let line: usize = line.split('/').next().unwrap().parse().unwrap();
    let rest: Vec<&str> = words.collect();
    let rest = rest.join(" ");
    // A line cut into parts carries `x/y` after its own number.
    let (head, tail) = rest.split_once(' ').unwrap_or((rest.as_str(), ""));
    let is_part = head.split_once('/').is_some_and(|(a, b)| {
        !a.is_empty()
            && !b.is_empty()
            && a.bytes().all(|c| c.is_ascii_digit())
            && b.bytes().all(|c| c.is_ascii_digit())
    });
    (line, if is_part { tail.to_owned() } else { rest })
}

/// The lines of the briefing offered at `unit`, read back a page at a time, and the number of pages.
fn briefing(session: &mut Session, unit: u32, pages: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for page in 1..=pages {
        let text = say(session, &format!("BRIEF {unit} {page}"));
        assert!(
            text.starts_with(&format!("BRIEF {page}/{pages} L")),
            "{text}"
        );
        let (line, part) = unpage(&text);
        if line > lines.len() {
            lines.push(part);
        } else {
            lines[line - 1].push_str(&part);
        }
    }
    lines
}

fn pages_of(row: &str) -> usize {
    let (_, tail) = row.split_once("READ: BRIEF 1 1 TO ").unwrap();
    tail.split(' ').next().unwrap().parse().unwrap()
}

fn refused(session: &Session) -> u64 {
    session.engine().counters().input_command_refused
}

// REQ: OA-DEMO-013
#[test]
fn the_position_worked_starts_held_and_the_others_empty() {
    for (position, unit) in [
        (SectorPosition::LowNw, 1),
        (SectorPosition::LowSe, 2),
        (SectorPosition::HighNw, 3),
        (SectorPosition::HighSe, 4),
    ] {
        assert_eq!(position.unit(), unit);
        let mut session = Session::new(load(position), None).unwrap();
        session.run_to(120_000).unwrap();
        // The first controller of the roster holds the position worked, so a relief can be offered.
        let says = say(&mut session, &format!("SIGNIN {unit} ALPHA"));
        assert_eq!(
            says,
            format!("SIGNIN REFUSED: unit {unit} is held by ALPHA: use RELIEF")
        );
        assert_eq!(refused(&session), 1);
    }
    assert_eq!(
        SectorPosition::ALL.map(SectorPosition::name),
        ["LOW NW", "LOW SE", "HIGH NW", "HIGH SE"]
    );
}

// REQ: OA-DEMO-013
#[test]
fn a_controller_signs_in_and_out_of_a_position_in_the_consoles_words() {
    let mut s = session();
    assert_eq!(
        say(&mut s, "SIGNIN 2 BRAVO"),
        "SIGNIN UNIT 2 NONE TO BRAVO ENTRY 1"
    );
    assert_eq!(
        say(&mut s, "SIGNIN 4 CHARLIE"),
        "SIGNIN UNIT 4 NONE TO CHARLIE ENTRY 2"
    );
    assert_eq!(refused(&s), 0);
    assert_eq!(
        say(&mut s, "SIGNIN 4 DELTA"),
        "SIGNIN REFUSED: unit 4 is held by CHARLIE: use RELIEF"
    );
    assert_eq!(
        say(&mut s, "SIGNIN 3 CHARLIE"),
        "SIGNIN REFUSED: CHARLIE is already signed in at unit 4"
    );
    assert_eq!(
        say(&mut s, "SIGNIN 3 ZULU"),
        "SIGNIN REFUSED: ZULU is not in the controller registry; use a name from the registry"
    );
    assert_eq!(refused(&s), 3);
    assert_eq!(
        say(&mut s, "SIGNOUT 2"),
        "SIGNOUT UNIT 2 BRAVO TO NONE ENTRY 3"
    );
    assert_eq!(
        say(&mut s, "SIGNOUT 2"),
        "SIGNOUT REFUSED: no controller is signed in at unit 2"
    );
    // The entries are read as the console reads them, for four units.
    assert_eq!(
        say(&mut s, "SIGNIN 5 BRAVO"),
        "REFUSED: SIGNIN TAKES UNIT 1 TO 4"
    );
    assert_eq!(
        say(&mut s, "SIGNIN 0 BRAVO"),
        "REFUSED: SIGNIN TAKES UNIT 1 TO 4"
    );
    assert_eq!(
        say(&mut s, "SIGNIN 1"),
        "REFUSED: SIGNIN UNIT NAME, SIGNOUT UNIT, RELIEF UNIT NAME, ACCEPT RELIEF UNIT NAME, CANCEL RELIEF UNIT, BRIEF UNIT PAGE"
    );
    assert_eq!(refused(&s), 7);
}

// REQ: OA-DEMO-013
#[test]
fn a_relief_is_offered_briefed_a_page_at_a_time_and_accepted() {
    let mut s = session();
    assert_eq!(
        say(&mut s, "BRIEF 1 1"),
        "BRIEF REFUSED: no relief is offered at unit 1; enter RELIEF 1 NAME first"
    );
    let row = say(&mut s, "RELIEF 1 CHARLIE");
    assert!(
        row.starts_with("RELIEF 1 ALPHA TO CHARLIE OFFERED ENTRY 1 | READ: BRIEF 1 1 TO "),
        "{row}"
    );
    assert!(
        row.ends_with(" | ACCEPT RELIEF 1 CHARLIE IN 300 S"),
        "{row}"
    );
    let pages = pages_of(&row);
    assert!(pages > 10, "{pages}");
    let lines = briefing(&mut s, 1, pages);
    let text = lines.join("\n");
    // The first line names the unit by the demo's position and the time of the last tick.
    assert!(
        lines[0].starts_with("RELIEF UNIT 1 (LOW NW) ALPHA TO CHARLIE AS OF 2110"),
        "{}",
        lines[0]
    );
    assert!(lines[0].ends_with("SOURCE JO 7210.3EE 2-2-4c.1(a)(d), 2-2-4f, 6-6-12"));
    // Who holds each position, with its name.
    assert!(
        text.contains("[2-2-4c.1(a)(10) STAFFING] UNIT 1 (LOW NW) ALPHA UNIT 2 (LOW SE) NONE UNIT 3 (HIGH NW) NONE UNIT 4 (HIGH SE) NONE"),
        "{text}"
    );
    // The aircraft the position owns are the ones the scope draws as its own.
    let owned = s.engine().sector_aircraft();
    assert!(owned > 0);
    assert!(
        text.contains(&format!("[2-2-4c.1(d) TRAFFIC] OWNED {owned} ")),
        "{owned} {text}"
    );
    // The nets: the conflict alert runs, terrain does not, and the nets that are off say why.
    assert!(text.contains("CONFLICT ALERTS OPEN "), "{text}");
    assert!(text.contains("TERRAIN ALERTS NOT RUNNING"), "{text}");
    for off in [
        "[2-2-4c.1(d)(11)] TERRAIN WARNING OFF - USGS 3DEP TILES OF THE SECTOR NOT IN THIS BUILD",
        "[2-2-4c.1(d)(11)] FINAL MONITOR OFF - KDEN FINALS ARE BELOW THE 9000 FT FLOOR OF THIS TRAFFIC",
        "[2-2-4c.1(d)(11)] ROUTE CONFORMANCE OFF - NO PUBLIC FLIGHT PLANS",
        "[2-2-4c.1(d)(11)] AREA NETS OFF - NO AIRSPACE DATA",
    ] {
        assert!(lines.iter().any(|l| l == off), "{off}\n{text}");
    }
    assert!(text.contains("[2-2-4c.1(a)(2) EQUIPMENT] ADS-B RECORDED HOUR REPLAY; TRACKING NORMAL"));
    assert_eq!(
        lines.last().unwrap(),
        "2-2-4f: THE RELIEVING CONTROLLER RESOLVES OPEN QUESTIONS BEFORE ACCEPT; BOTH SHARE THE BRIEFING"
    );
    // A page the briefing does not have is refused and says how many it has.
    assert_eq!(
        say(&mut s, &format!("BRIEF 1 {}", pages + 1)),
        format!("BRIEF REFUSED: the briefing at unit 1 has pages 1 to {pages}; enter BRIEF 1 and one of them")
    );
    // Nothing changed hands until the accept: the offered controller cannot be signed in twice.
    assert_eq!(
        say(&mut s, "SIGNIN 2 CHARLIE"),
        "SIGNIN UNIT 2 NONE TO CHARLIE ENTRY 2"
    );
    assert_eq!(
        say(&mut s, "ACCEPT RELIEF 1 CHARLIE"),
        "ACCEPT RELIEF REFUSED: CHARLIE is already signed in at unit 2"
    );
    assert_eq!(
        say(&mut s, "SIGNOUT 2"),
        "SIGNOUT UNIT 2 CHARLIE TO NONE ENTRY 3"
    );
    assert_eq!(
        say(&mut s, "ACCEPT RELIEF 1 CHARLIE"),
        "ACCEPT RELIEF UNIT 1 ALPHA TO CHARLIE ENTRY 4"
    );
    assert_eq!(
        say(&mut s, "BRIEF 1 1"),
        "BRIEF REFUSED: no relief is offered at unit 1; enter RELIEF 1 NAME first"
    );
    // ALPHA is free to take another position.
    assert_eq!(
        say(&mut s, "SIGNIN 3 ALPHA"),
        "SIGNIN UNIT 3 NONE TO ALPHA ENTRY 5"
    );
}

// REQ: OA-DEMO-013
#[test]
fn a_relief_is_refused_unmade_cancelled_or_left_to_time_out_by_the_consoles_rules() {
    let mut s = session();
    assert_eq!(
        say(&mut s, "RELIEF 1 ALPHA"),
        "RELIEF REFUSED: ALPHA already holds unit 1"
    );
    assert_eq!(
        say(&mut s, "RELIEF 3 BRAVO"),
        "RELIEF REFUSED: no controller is signed in at unit 3 to relieve; use SIGNIN"
    );
    // The demo works one position, so only its relief can be briefed.
    say(&mut s, "SIGNIN 2 DELTA");
    assert_eq!(
        say(&mut s, "RELIEF 2 BRAVO"),
        "RELIEF REFUSED: this demo works LOW NW (unit 1), and only its relief can be briefed"
    );
    assert_eq!(
        say(&mut s, "CANCEL RELIEF 1"),
        "CANCEL RELIEF REFUSED: no relief is offered at unit 1"
    );
    assert_eq!(
        say(&mut s, "ACCEPT RELIEF 1 BRAVO"),
        "ACCEPT RELIEF REFUSED: no relief is offered at unit 1: RELIEF 1 BRAVO first"
    );
    say(&mut s, "RELIEF 1 BRAVO");
    assert_eq!(
        say(&mut s, "RELIEF 1 CHARLIE"),
        "RELIEF REFUSED: a relief to BRAVO is already offered at unit 1: CANCEL RELIEF first"
    );
    assert_eq!(
        say(&mut s, "ACCEPT RELIEF 1 CHARLIE"),
        "ACCEPT RELIEF REFUSED: the relief offered at unit 1 is to BRAVO, not CHARLIE; enter ACCEPT RELIEF 1 BRAVO"
    );
    assert_eq!(
        say(&mut s, "CANCEL RELIEF 1"),
        "CANCEL RELIEF UNIT 1 OFFER WITHDRAWN ENTRY 3"
    );
    // An offer stays open for 300 s of the session clock and then is timed out.
    say(&mut s, "RELIEF 1 BRAVO");
    s.run_to(600_000 + 300_000).unwrap();
    assert!(say(&mut s, "BRIEF 1 1").starts_with("BRIEF 1/"));
    s.run_to(600_000 + 302_000).unwrap();
    assert_eq!(
        say(&mut s, "ACCEPT RELIEF 1 BRAVO"),
        "ACCEPT RELIEF REFUSED: the relief offered at unit 1 timed out; enter RELIEF 1 BRAVO again"
    );
    assert_eq!(
        say(&mut s, "BRIEF 1 1"),
        "BRIEF REFUSED: no relief is offered at unit 1; enter RELIEF 1 NAME first"
    );
    assert!(say(&mut s, "RELIEF 1 BRAVO").starts_with("RELIEF 1 ALPHA TO BRAVO OFFERED ENTRY 5"));
}

// REQ: OA-DEMO-013
#[test]
fn another_position_is_worked_from_its_own_unit() {
    let mut s = Session::new(load(SectorPosition::HighSe), None).unwrap();
    s.run_to(900_000).unwrap();
    let row = say(&mut s, "RELIEF 4 BRAVO");
    assert!(
        row.starts_with("RELIEF 4 ALPHA TO BRAVO OFFERED ENTRY 1 | READ: BRIEF 4 1 TO "),
        "{row}"
    );
    let page = say(&mut s, "BRIEF 4 1");
    assert!(
        page.contains("RELIEF UNIT 4 (HIGH SE) ALPHA TO BRAVO AS OF 2115"),
        "{page}"
    );
    assert_eq!(
        say(&mut s, "RELIEF 1 BRAVO"),
        "RELIEF REFUSED: no controller is signed in at unit 1 to relieve; use SIGNIN"
    );
}

// REQ: OA-DEMO-013
#[test]
fn a_session_with_sign_in_entries_replays_from_its_log_to_the_same_frames() {
    let mut s = session();
    for line in [
        "SIGNIN 2 BRAVO",
        "RELIEF 1 CHARLIE",
        "BRIEF 1 2",
        "SIGNIN 9 BRAVO",
        "ACCEPT RELIEF 1 CHARLIE",
    ] {
        say(&mut s, line);
        s.run_to(s.now_ms() + 5_000).unwrap();
    }
    let digest = s.frame_digest().unwrap();
    let log = s.log();
    assert_eq!(log.entries.len(), 5);
    let again = InputLog::decode(&log.encode().unwrap()).unwrap();
    let mut replayed = Session::replay(load(SectorPosition::LowNw), None, &again).unwrap();
    assert_eq!(replayed.frame_digest().unwrap(), digest);
    assert_eq!(replayed.engine().response(), s.engine().response());
    assert_eq!(
        replayed.engine().counters().input_command_refused,
        s.engine().counters().input_command_refused
    );
}

// REQ: OA-DEMO-013
#[test]
fn the_briefing_counts_the_flights_of_a_handoff_the_position_made() {
    // The handoff scenario's aircraft is offered to HIGH NW by WEST at 750 s, taken, and offered to EAST.
    let sc = &SCENARIOS[1];
    let mut s = Session::new(load(SectorPosition::HighNw), Some(sc)).unwrap();
    s.run_to(751_000).unwrap();
    let row = say(&mut s, "RELIEF 3 BRAVO");
    let (_, tail) = row.split_once("READ: BRIEF 3 1 TO ").unwrap();
    let pages: usize = tail.split(' ').next().unwrap().parse().unwrap();
    let text = briefing(&mut s, 3, pages).join("\n");
    assert!(
        text.contains("HANDOFFS TO THIS POSITION AWAITING ACTION 1 UAL499"),
        "{text}"
    );
}
