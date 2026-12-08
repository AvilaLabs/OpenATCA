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
const TERRAIN_PATH: &str = "../../validation/demo-cut/denver-terrain-1.oadt";
const TERRAIN_SHA256: &str = "ad02addf04f73015402826ba663c84f34f62cd7a1fbc737b6f964c1cae494648";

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
    let terrain = std::fs::read(TERRAIN_PATH).unwrap();
    let mut engine = from_demo_assets_at(
        &cut,
        unhex(CUT_SHA256),
        &sector,
        unhex(SECTOR_SHA256),
        position,
    )
    .unwrap()
    .0;
    // The page's engine runs the terrain warning.
    crate::web::enable_terrain(
        &mut engine,
        &crate::web::Assets {
            cut: &cut,
            cut_sha256: unhex(CUT_SHA256),
            sector: &sector,
            sector_sha256: unhex(SECTOR_SHA256),
            terrain: &terrain,
            terrain_sha256: unhex(TERRAIN_SHA256),
        },
    )
    .unwrap();
    engine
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
    // The nets: the conflict alert and the terrain warning run, and the nets that are off say why.
    assert!(text.contains("CONFLICT ALERTS OPEN "), "{text}");
    assert!(text.contains("TERRAIN ALERTS OPEN 0;"), "{text}");
    assert!(!text.contains("TERRAIN ALERTS NOT RUNNING"), "{text}");
    assert!(!text.contains("TERRAIN WARNING OFF"), "{text}");
    for off in [
        "[2-2-4c.1(d)(11)] FINAL MONITOR OFF - KDEN FINALS BELOW THE 9000 FT FLOOR",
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

fn boxes_meet(
    a: &oa_display::core::font::TextBounds,
    b: &oa_display::core::font::TextBounds,
) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

// Derivation: the rows of the status block, drawn on a layer above the map, must not meet any line, polyline,
// circle, rectangle or text of the map, the labels and the traffic (layers 0 to 10), and the rows of the console
// band must be clear of each other and of the map, at the demo's 960x960 frame, for each of the four positions
// with a relief pending, an aircraft selected and a briefing page shown.
// REQ: OA-DEMO-014
// REQ: OA-DSP-154
#[test]
fn the_status_block_and_the_console_rows_are_clear_of_the_map_and_of_each_other_at_every_position()
{
    use oa_display::core::ctl_tools::ctl_text_bounds;
    for position in [
        SectorPosition::LowNw,
        SectorPosition::LowSe,
        SectorPosition::HighNw,
        SectorPosition::HighSe,
    ] {
        let unit = position.unit();
        let mut session = Session::new(load(position), None).unwrap();
        session.run_to(600_000).unwrap();
        // The aircraft is not at every position's altitudes: the whole altitude range is shown for it.
        session.enter("FILTER 000 600").unwrap();
        session.run_to(601_000).unwrap();
        session.enter("SELECT A5DCDE").unwrap();
        session.enter(&format!("RELIEF {unit} BRAVO")).unwrap();
        session.enter(&format!("BRIEF {unit} 1")).unwrap();
        assert!(session.engine().earlier_response().starts_with("RELIEF "));
        assert!(session.engine().response().starts_with("BRIEF 1/"));
        session.frame_digest().unwrap();
        let list = session.engine().drawn();
        let text_of = |n: usize| {
            let start = list.texts.start[n] as usize;
            &list.text[start..start + list.texts.len[n] as usize]
        };
        let status: Vec<usize> = (0..list.texts.x.len())
            .filter(|&n| {
                let t = text_of(n);
                t.starts_with("CA DEMO SETTING")
                    || t.starts_with("CA ACTIVE")
                    || t.starts_with("TERRAIN WARNING ON")
                    || t.starts_with("SIGN-IN AND RELIEF ON")
                    || t.starts_with("NOT IN DEMO")
                    || t.contains("ALT FILTER")
            })
            .collect();
        assert_eq!(status.len(), 6, "{position:?}");
        // The terrain row says what it is, and ends before the alert list at the right of the scope.
        assert_eq!(text_of(status[1]), oa_demo_engine_terrain_on());
        assert!(
            ctl_text_bounds(list, status[1]).unwrap().x1 <= 630,
            "{position:?} {:?}",
            ctl_text_bounds(list, status[1]).unwrap()
        );
        assert!(
            text_of(status[2]).ends_with(" OFFERED"),
            "{}",
            text_of(status[2])
        );
        let band_top = 842;
        let console: Vec<usize> = (0..list.texts.x.len())
            .filter(|&n| list.texts.y[n] >= band_top * 16 && list.texts.layer[n] == 15)
            .collect();
        // The four rows of flight data, the earlier answer, the answer and the entry.
        assert_eq!(console.len(), 7, "{position:?}");
        let map_rows: Vec<usize> = (0..list.texts.x.len())
            .filter(|&n| list.texts.layer[n] <= 10)
            .collect();
        let boxed = |b: &oa_display::core::font::TextBounds| {
            (
                i64::from(b.x0) * 16,
                i64::from(b.y0) * 16,
                i64::from(b.x1) * 16,
                i64::from(b.y1) * 16,
            )
        };
        let mut blocks: Vec<(i64, i64, i64, i64)> = Vec::new();
        for &n in status.iter().chain(console.iter()) {
            blocks.push(boxed(&ctl_text_bounds(list, n).unwrap()));
        }
        for (n, bx) in blocks.iter().enumerate() {
            let what = format!("{position:?} row {n} {bx:?}");
            // The lines, polylines and rectangles of the map run out of its area and under the opaque header
            // band, which holds every row of the block on a higher layer; a segment that meets a row is seen only
            // if no band covers it.
            let covered = (0..list.rects.x0.len()).any(|i| {
                list.rects.layer[i] == 14
                    && i64::from(list.rects.x0[i]) <= bx.0
                    && i64::from(list.rects.y0[i]) <= bx.1
                    && i64::from(list.rects.x1[i]) >= bx.2
                    && i64::from(list.rects.y1[i]) >= bx.3
            });
            assert!(covered, "{what} is not on the opaque header band");
        }
        // Rows of the console band, and of the status block, do not meet one another.
        // Everything of the map, the labels and the traffic is drawn on a layer below the two bands (14), so that the
        // opaque bands hide whatever of it runs under a row.
        // The conflict alert banner's frame (layer 13) is the one thing above the map that is not a band.
        assert!(
            list.lines.layer.iter().all(|&l| l <= 10 || l == 13),
            "{position:?} lines"
        );
        assert!(list.lines.layer.iter().filter(|&&l| l == 13).count() <= 5);
        assert!(
            list.polylines.layer.iter().all(|&l| l <= 10),
            "{position:?} polylines"
        );
        assert!(
            list.circles.layer.iter().all(|&l| l <= 10),
            "{position:?} circles"
        );
        let covering: Vec<usize> = (0..list.rects.x0.len())
            .filter(|&i| list.rects.layer[i] >= 14)
            .collect();
        assert_eq!(
            covering.len(),
            2,
            "{position:?} the header and the console band"
        );
        for &m in &map_rows {
            assert!(list.texts.layer[m] <= 10);
        }
        // The other text of the header band (the banner, the readout, the entry status and the alert list) is
        // counted with them.
        let header: Vec<usize> = (0..list.texts.x.len())
            .filter(|&n| {
                list.texts.y[n] < 120 * 16 && list.texts.layer[n] > 10 && !status.contains(&n)
            })
            .collect();
        assert!(header.len() >= 3, "{position:?} {}", header.len());
        let all: Vec<_> = status
            .iter()
            .chain(console.iter())
            .chain(header.iter())
            .map(|&n| ctl_text_bounds(list, n).unwrap())
            .collect();
        // Every row of the block and of the console meets no other text of either band. The product's own
        // selection rows, which come after them in `all`, keep their own spacing.
        let ours = status.len() + console.len();
        for (i, a) in all.iter().enumerate().take(ours) {
            for b in &all[i + 1..] {
                assert!(!boxes_meet(a, b), "{position:?} {a:?} {b:?}");
            }
        }
        // The status block ends above the map and the console band starts below it.
        let lowest_status = status
            .iter()
            .map(|&n| ctl_text_bounds(list, n).unwrap().y1)
            .max()
            .unwrap();
        assert!(lowest_status <= 120, "{position:?} {lowest_status}");
        assert!(console
            .iter()
            .all(|&n| ctl_text_bounds(list, n).unwrap().y1 <= 960));
    }
}

fn oa_demo_engine_terrain_on() -> &'static str {
    crate::core::terrain::TERRAIN_ON
}
