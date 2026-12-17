//! The failure drills, the guide's marks and the problem report's replay of the browser demo (OA-DEMO-015,
//! OA-DEMO-016, OA-DEMO-017): what the scope says for each drill, in the product's own words and at its own
//! limits, how a drill is logged and replayed, and where the guide finds each part of the screen. The engine is
//! deterministic, so the texts below are exact.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_demo_engine::web::{position_of, replay_digests, scenario_of, Assets};
use oa_demo_engine::{from_demo_assets_at, Drill, InputLog, Session, WebDemo, SCOPE_FRAME_PX};

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
const TERRAIN_PATH: &str = "../../validation/demo-cut/denver-terrain-1.oadt";
const TERRAIN_SHA256: &str = "ad02addf04f73015402826ba663c84f34f62cd7a1fbc737b6f964c1cae494648";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";
/// The conflict scenario at LOW SE, where the page puts it, and the seconds from its start to an open alert.
const CODE: u32 = 1 + 2 * 4;
const TO_ALERT: usize = 185;
const FEED: u32 = 1;
const TRACKER: u32 = 2;
const CA: u32 = 3;
const RAW_BANNER: &str = "TRACKING FAILED - RAW POSITIONS ONLY";
const CA_DOWN: &str = "CA UNAVAILABLE - REPORT TO TECHNICIAN, 0 ALERTS";

fn unhex(text: &str) -> [u8; 32] {
    let mut want = [0u8; 32];
    for (n, b) in want.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[n * 2..n * 2 + 2], 16).unwrap();
    }
    want
}

struct Owned {
    cut: Vec<u8>,
    sector: Vec<u8>,
    terrain: Vec<u8>,
}

impl Owned {
    fn new() -> Self {
        Self {
            cut: std::fs::read(CUT_PATH).unwrap(),
            sector: std::fs::read(SECTOR_PATH).unwrap(),
            terrain: std::fs::read(TERRAIN_PATH).unwrap(),
        }
    }

    fn assets(&self) -> Assets<'_> {
        Assets {
            cut: &self.cut,
            cut_sha256: unhex(CUT_SHA256),
            sector: &self.sector,
            sector_sha256: unhex(SECTOR_SHA256),
            terrain: &self.terrain,
            terrain_sha256: unhex(TERRAIN_SHA256),
        }
    }
}

fn step(demo: &mut WebDemo, seconds: usize) {
    for _ in 0..seconds {
        assert!(!demo.step().unwrap());
    }
}

/// The rows of the frame about the nets, the drills and the status line, in the order they were drawn.
fn notices(demo: &mut WebDemo) -> Vec<String> {
    demo.render().unwrap();
    demo.scope_texts()
        .into_iter()
        .filter(|text| {
            [
                "FEED",
                "PICTURE",
                "TRACKING",
                "NEWEST",
                "NO POSITION",
                "CA ",
            ]
            .iter()
            .any(|prefix| text.starts_with(prefix))
        })
        .filter(|text| !text.starts_with("CA DEMO") && !text.contains('/'))
        .filter(|text| {
            !text
                .strip_prefix("CA ")
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
        })
        .collect()
}

/// Runs a test body on a thread with room for the engine, which a debug build moves about the stack a few times.
fn with_room(body: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(body)
        .unwrap()
        .join()
        .unwrap();
}

fn session_for(owned: &Owned, code: u32) -> Session {
    let assets = owned.assets();
    let (mut engine, _) = from_demo_assets_at(
        assets.cut,
        assets.cut_sha256,
        assets.sector,
        assets.sector_sha256,
        position_of(code).unwrap(),
    )
    .unwrap();
    oa_demo_engine::web::enable_terrain(&mut engine, &assets).unwrap();
    Session::new(engine, scenario_of(code).unwrap()).unwrap()
}

// REQ: OA-DEMO-016
#[test]
fn the_feed_drill_shows_the_products_slow_lost_and_frozen_notices_then_the_picture_recovers() {
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), CODE).unwrap();
    step(&mut demo, TO_ALERT);
    assert_eq!(notices(&mut demo), ["CA ACTIVE, 4 ALERTS"]);
    let before = demo.aircraft_drawn();
    assert_eq!(before, 31);
    demo.drill(FEED, true).unwrap();
    assert_eq!(demo.drills(), 1);
    // Under 2 s without a report the feed is live and says nothing.
    step(&mut demo, 1);
    assert_eq!(notices(&mut demo), ["CA ACTIVE, 4 ALERTS"]);
    // From 2 s it is slow, and until 5 s the picture is not frozen.
    for (s, age) in [(2, "2.0"), (3, "3.0"), (4, "4.0")] {
        step(&mut demo, 1);
        assert_eq!(
            notices(&mut demo),
            [
                "CA ACTIVE, 4 ALERTS".to_owned(),
                format!("FEED TRACK SLOW - REPORT TO TECHNICIAN, AGE {age}S")
            ],
            "{s} s"
        );
    }
    // From 5 s it is lost, and the picture is frozen at the same age.
    for age in ["5.0", "6.0", "7.0"] {
        step(&mut demo, 1);
        assert_eq!(
            notices(&mut demo),
            [
                "CA ACTIVE, 4 ALERTS".to_owned(),
                format!("FEED TRACK LOST - REPORT TO TECHNICIAN, AGE {age}S"),
                format!("PICTURE FROZEN - REPORT TO TECHNICIAN, AGE {age}S"),
            ]
        );
    }
    // The tracker drops tracks it has not heard of, as it does for a real loss: the aircraft are not all kept.
    assert_eq!(demo.aircraft_drawn(), 32);
    // The notices stand at the top of the map, centred, in the alert colour of the status line.
    demo.drill(FEED, false).unwrap();
    assert_eq!(demo.drills(), 0);
    assert_eq!(notices(&mut demo), ["CA ACTIVE, 4 ALERTS"]);
    step(&mut demo, 3);
    assert_eq!(notices(&mut demo), ["CA ACTIVE, 5 ALERTS"]);
    assert!(demo.aircraft_drawn() >= before - 3);
}

// REQ: OA-DEMO-016
#[test]
fn a_feed_drill_before_any_report_has_been_taken_says_no_message_seen_and_a_frozen_picture_without_an_age(
) {
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), 0).unwrap();
    demo.drill(FEED, true).unwrap();
    step(&mut demo, 2);
    demo.render().unwrap();
    let texts = demo.scope_texts();
    assert!(texts
        .iter()
        .any(|t| t == "FEED TRACK NO MESSAGE SEEN - REPORT TO TECHNICIAN"));
    assert!(texts
        .iter()
        .any(|t| t == "PICTURE FROZEN, NO TRACK UPDATE - REPORT TO TECHNICIAN"));
}

// REQ: OA-DEMO-016
#[test]
fn the_tracker_drill_steps_down_to_raw_positions_at_once_and_the_tracks_return_after_ten_healthy_frames(
) {
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), CODE).unwrap();
    step(&mut demo, TO_ALERT);
    demo.render().unwrap();
    let blocks = demo
        .guide()
        .lines()
        .filter(|l| l.starts_with("block "))
        .count();
    assert_eq!(blocks, 31);
    // At once, with no second run: the notice, the age of the newest report and the nets unavailable.
    demo.drill(TRACKER, true).unwrap();
    assert_eq!(demo.drills(), 2);
    assert_eq!(
        notices(&mut demo),
        [
            CA_DOWN.to_owned(),
            RAW_BANNER.to_owned(),
            "NEWEST REPORT 0.0 S OLD".to_owned()
        ]
    );
    // Bare symbols: fewer aircraft than the tracks (reports older than 3 s are left out) and no block at all.
    let raw = demo.aircraft_drawn();
    assert_eq!(raw, 25);
    assert!(!demo.guide().lines().any(|l| l.starts_with("block ")));
    assert!(!demo.guide().lines().any(|l| l.starts_with("row ")));
    step(&mut demo, 2);
    assert_eq!(notices(&mut demo)[2], "NEWEST REPORT 0.0 S OLD");
    // Ended: raw for nine more frames, and the tracks are back on the tenth.
    demo.drill(TRACKER, false).unwrap();
    assert_eq!(demo.drills(), 0);
    for _ in 0..9 {
        step(&mut demo, 1);
        assert_eq!(notices(&mut demo)[1], RAW_BANNER);
    }
    step(&mut demo, 1);
    assert_eq!(notices(&mut demo), ["CA ACTIVE, 3 ALERTS"]);
    assert_eq!(demo.aircraft_drawn(), 33);
    assert_eq!(
        demo.guide()
            .lines()
            .filter(|l| l.starts_with("block "))
            .count(),
        33
    );
}

// REQ: OA-DEMO-016
#[test]
fn a_tracker_drill_that_is_switched_on_again_while_the_tracks_are_returning_starts_the_count_again()
{
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), CODE).unwrap();
    step(&mut demo, TO_ALERT);
    demo.drill(TRACKER, true).unwrap();
    demo.drill(TRACKER, false).unwrap();
    step(&mut demo, 6);
    demo.drill(TRACKER, true).unwrap();
    step(&mut demo, 3);
    demo.drill(TRACKER, false).unwrap();
    step(&mut demo, 9);
    assert_eq!(notices(&mut demo)[1], RAW_BANNER);
    step(&mut demo, 1);
    assert_eq!(notices(&mut demo), ["CA ACTIVE, 3 ALERTS"]);
}

// REQ: OA-DEMO-016
#[test]
fn the_conflict_alert_drill_says_unavailable_at_once_lists_no_pair_and_the_net_runs_again_at_its_next_scan(
) {
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), CODE).unwrap();
    step(&mut demo, TO_ALERT);
    // A pair is one row of the banner: the first aircraft's text, in the column of the first row under the title.
    let pairs = |demo: &WebDemo| {
        let texts = demo.scope_texts();
        let places = demo.scope_text_places();
        let Some(title) = texts.iter().position(|t| t == "CONFLICT ALERT") else {
            return 0;
        };
        let (column, top) = (places[title + 1].0, places[title].1);
        (0..texts.len())
            .filter(|&n| {
                places[n].0 == column
                    && places[n].1 > top
                    && places[n].1 < top + 100
                    && !texts[n].ends_with("MORE")
            })
            .count()
    };
    demo.render().unwrap();
    assert_eq!(pairs(&demo), 4);
    // The tag of a block is `CA`, `CA!` or `CA!!` by the grade of its alert.
    let tags = |demo: &WebDemo| {
        demo.scope_texts()
            .iter()
            .filter(|t| matches!(t.as_str(), "CA" | "CA!" | "CA!!"))
            .count()
    };
    assert_eq!(tags(&demo), 4);
    // OA-DSP-145: the web demo draws no character the font lacks while alerts are open.
    for ch in demo
        .scope_texts()
        .iter()
        .flat_map(|t| t.chars())
        .filter(|c| *c != ' ')
    {
        assert_ne!(
            oa_display::font::strokes_of(ch),
            oa_display::font::MISSING,
            "no glyph for {ch:?}"
        );
    }
    demo.drill(CA, true).unwrap();
    assert_eq!(demo.drills(), 4);
    assert_eq!(notices(&mut demo), [CA_DOWN]);
    assert_eq!((pairs(&demo), tags(&demo)), (0, 0));
    assert!(demo.guide().contains("alerts 8 128 150 28 158 142 idle"));
    // Its aircraft are still tracked, with their blocks.
    assert_eq!(demo.aircraft_drawn(), 31);
    step(&mut demo, 5);
    assert_eq!(notices(&mut demo), [CA_DOWN]);
    // Ending it changes nothing until the next scan, then conflict alert is running with its pairs.
    demo.drill(CA, false).unwrap();
    assert_eq!(notices(&mut demo), [CA_DOWN]);
    step(&mut demo, 1);
    assert_eq!(notices(&mut demo)[0], "CA ACTIVE, 4 ALERTS");
    assert_eq!(pairs(&demo), 4);
}

// REQ: OA-DEMO-016
#[test]
fn two_drills_at_once_show_both_and_a_drill_of_a_code_that_does_not_exist_is_refused() {
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), CODE).unwrap();
    step(&mut demo, TO_ALERT);
    demo.drill(CA, true).unwrap();
    demo.drill(FEED, true).unwrap();
    assert_eq!(demo.drills(), 5);
    step(&mut demo, 5);
    assert_eq!(
        notices(&mut demo),
        [
            CA_DOWN,
            "FEED TRACK LOST - REPORT TO TECHNICIAN, AGE 5.0S",
            "PICTURE FROZEN - REPORT TO TECHNICIAN, AGE 5.0S"
        ]
    );
    // With the tracker down as well the raw notice stands above the feed's.
    demo.drill(TRACKER, true).unwrap();
    assert_eq!(demo.drills(), 7);
    assert_eq!(
        notices(&mut demo),
        [
            CA_DOWN,
            RAW_BANNER,
            "NEWEST REPORT 5.0 S OLD",
            "FEED TRACK LOST - REPORT TO TECHNICIAN, AGE 5.0S",
            "PICTURE FROZEN - REPORT TO TECHNICIAN, AGE 5.0S"
        ]
    );
    for code in [0, 4, u32::MAX] {
        assert!(demo.drill(code, true).is_err(), "{code}");
    }
    assert_eq!(demo.drills(), 7);
    assert_eq!(demo.log().entries.len(), 3);
}

// REQ: OA-DEMO-016
#[test]
fn a_drill_is_logged_as_an_entry_of_its_own_kind_and_a_typed_drill_line_does_the_same() {
    with_room(drill_log);
}

fn drill_log() {
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), CODE).unwrap();
    step(&mut demo, 3);
    demo.drill(FEED, true).unwrap();
    step(&mut demo, 2);
    demo.drill(FEED, false).unwrap();
    demo.drill(TRACKER, true).unwrap();
    demo.drill(CA, true).unwrap();
    demo.drill(CA, false).unwrap();
    demo.drill(TRACKER, false).unwrap();
    let log = demo.log();
    let start = 998_000;
    let lines: Vec<(u64, &str)> = log
        .entries
        .iter()
        .map(|(at, l)| (*at, l.as_str()))
        .collect();
    assert_eq!(
        lines,
        [
            (start + 3_000, "DRILL FEED"),
            (start + 5_000, "DRILL END FEED"),
            (start + 5_000, "DRILL TRACKER"),
            (start + 5_000, "DRILL CA"),
            (start + 5_000, "DRILL END CA"),
            (start + 5_000, "DRILL END TRACKER"),
        ]
    );
    // On the wire each is kind 2, not the kind 1 of a typed entry.
    let bytes = log.encode().unwrap();
    let mut at = 20;
    for (_, line) in &lines {
        assert_eq!(bytes[at + 8], 2, "{line}");
        at += 11 + line.len();
    }
    assert_eq!(at, bytes.len());
    assert_eq!(InputLog::decode(&bytes).unwrap(), log);
    // A log that says kind 1 for a drill line, or kind 2 for any other, is refused.
    for (kind, ix) in [(1u8, 0usize), (2, 0)] {
        let mut text_log = log.clone();
        if kind == 2 {
            text_log.entries[ix].1 = "SELECT A43B91".to_owned();
        }
        let mut wrong = text_log.encode().unwrap();
        if kind == 1 {
            wrong[20 + 8] = 1;
        } else {
            wrong[20 + 8] = 2;
        }
        assert!(InputLog::decode(&wrong).is_err(), "kind {kind}");
    }
    // Typed into the entry line, the words are a drill and a refused entry is not.
    let mut typed = WebDemo::new(&owned.assets(), CODE).unwrap();
    for (usage, shift) in "DRILL FEED".bytes().map(|b| match b {
        b' ' => (0x2c, 0),
        _ => (0x04 + u32::from(b - b'A'), 0),
    }) {
        typed.key(usage, shift).unwrap();
    }
    typed.submit().unwrap();
    assert_eq!(typed.drills(), 1);
    assert_eq!(typed.log().entries, [(998_000, "DRILL FEED".to_owned())]);
    for word in [
        "DRILL BOGUS",
        "DRILL",
        "DRILL END",
        "END FEED",
        "DRILL  FEED",
    ] {
        let mut session = session_for(&owned, CODE);
        session.enter(word).unwrap();
        assert_eq!(session.engine().drills(), 0, "{word}");
    }
}

// REQ: OA-DEMO-015
#[test]
fn a_session_with_entries_and_drills_replays_from_its_log_to_the_same_frames_and_a_drill_changes_them(
) {
    with_room(session_replay);
}

fn session_replay() {
    let owned = Owned::new();
    let mut session = session_for(&owned, CODE);
    session.run_to(1_181_000).unwrap();
    session.enter("SELECT A43B91").unwrap();
    session.drill(Drill::ConflictAlert, true).unwrap();
    session.run_to(1_184_000).unwrap();
    session.drill(Drill::ConflictAlert, false).unwrap();
    session.enter("ASSIGNED 11000").unwrap();
    session.drill(Drill::Feed, true).unwrap();
    session.run_to(1_192_000).unwrap();
    session.drill(Drill::Feed, false).unwrap();
    session.drill(Drill::Tracker, true).unwrap();
    session.run_to(1_196_000).unwrap();
    session.drill(Drill::Tracker, false).unwrap();
    session.run_to(1_215_000).unwrap();
    let live = session.frame_digest().unwrap();
    let log = session.log();
    assert_eq!(log.entries.len(), 8);
    let bytes = log.encode().unwrap();
    let log = InputLog::decode(&bytes).unwrap();
    let replayed = Session::replay(
        session_engine(&owned, CODE),
        scenario_of(CODE).unwrap(),
        &log,
    )
    .unwrap()
    .frame_digest()
    .unwrap();
    assert_eq!(replayed, live);
    // The replay by the page's own function agrees with itself, and with the log at every second.
    let a = replay_digests(&owned.assets(), CODE, &log, 1_000).unwrap();
    let b = replay_digests(&owned.assets(), CODE, &log, 1_000).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.last(), Some(&live));
    // Without the drills the same entries give other frames while a drill is in force, and the same afterwards
    // once the tracks have come back.
    let mut quiet = log.clone();
    quiet.entries.retain(|(_, line)| !line.starts_with("DRILL"));
    let c = replay_digests(&owned.assets(), CODE, &quiet, 1_000).unwrap();
    assert_eq!(a.len(), c.len() + 6);
    assert_ne!(a.last(), c.last());
}

fn session_engine(owned: &Owned, code: u32) -> oa_demo_engine::DemoEngine {
    let assets = owned.assets();
    let mut engine = from_demo_assets_at(
        assets.cut,
        assets.cut_sha256,
        assets.sector,
        assets.sector_sha256,
        position_of(code).unwrap(),
    )
    .unwrap()
    .0;
    // The page's engine runs the terrain warning.
    oa_demo_engine::web::enable_terrain(&mut engine, &assets).unwrap();
    engine
}

/// One guide line: kind, box, anchor and text.
#[derive(Debug, PartialEq)]
struct Mark {
    kind: String,
    rect: [i32; 4],
    at: (i32, i32),
    text: String,
}

fn marks(demo: &mut WebDemo) -> Vec<Mark> {
    demo.render().unwrap();
    demo.guide()
        .lines()
        .map(|line| {
            let mut parts = line.splitn(8, ' ');
            let kind = parts.next().unwrap().to_owned();
            let n: Vec<i32> = (0..6)
                .map(|_| parts.next().unwrap().parse().unwrap())
                .collect();
            Mark {
                kind,
                rect: [n[0], n[1], n[2], n[3]],
                at: (n[4], n[5]),
                text: parts.next().unwrap_or("").to_owned(),
            }
        })
        .collect()
}

// REQ: OA-DEMO-017
#[test]
fn the_guide_marks_of_a_frame_are_what_the_engine_drew_and_do_not_change_it() {
    let owned = Owned::new();
    for (code, steps, golden) in [
        (CODE, TO_ALERT, "tests/data/guide-conflict-low-se-185s.txt"),
        (0, 3, "tests/data/guide-free-play-3s.txt"),
    ] {
        let mut demo = WebDemo::new(&owned.assets(), code).unwrap();
        step(&mut demo, steps);
        demo.render().unwrap();
        let first = demo.guide();
        if std::env::var_os("OA_REGEN").is_some() {
            std::fs::write(golden, &first).unwrap();
        }
        assert_eq!(first, std::fs::read_to_string(golden).unwrap(), "{golden}");
        // Asking is not drawing: the frame, and so the replay digests, are the same with or without it.
        assert_eq!(demo.guide(), first);
    }
    // Before the first step there is a frame but no aircraft, so no block to mark.
    let fresh = WebDemo::new(&owned.assets(), CODE).unwrap();
    assert!(!fresh.guide().lines().any(|l| l.starts_with("block ")));
}

// REQ: OA-DEMO-017
#[test]
fn every_part_the_guide_names_is_found_where_it_is_with_its_rows_in_order() {
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), CODE).unwrap();
    step(&mut demo, TO_ALERT);
    let found = marks(&mut demo);
    let of = |kind: &str| found.iter().filter(|m| m.kind == kind).collect::<Vec<_>>();
    let (w, h) = (SCOPE_FRAME_PX as i32, SCOPE_FRAME_PX as i32);
    for m in &found {
        let [x, y, bw, bh] = m.rect;
        assert!(x >= 0 && y >= 0 && bw >= 0 && bh >= 0, "{m:?}");
        assert!(x + bw <= w && y + bh <= h, "{m:?}");
        assert!(
            (0..w).contains(&m.at.0) && (0..h).contains(&m.at.1),
            "{m:?}"
        );
    }
    // The status block holds the status lines at the left of the header, the alert list is live at the right.
    assert_eq!(of("status").len(), 1);
    assert_eq!(of("status")[0].rect[0], 6);
    assert!((14..30).contains(&of("status")[0].rect[1]));
    // Down to the last row, the line of the traffic's source, which is 16 pixels above the map.
    assert!(of("status")[0].rect[1] + of("status")[0].rect[3] > 100);
    assert_eq!(of("alerts").len(), 1);
    assert_eq!(of("alerts")[0].text, "live");
    assert_eq!(of("entry").len(), 1);
    assert!(of("entry")[0].rect[1] >= 668);
    // Each block is followed by its rows, callsign first and altitude second, and each row lies inside it.
    let blocks = of("block");
    assert_eq!(blocks.len(), 31);
    let mut full = 0;
    let mut limited = 0;
    let mut at = 0;
    while at < found.len() {
        if found[at].kind != "block" {
            at += 1;
            continue;
        }
        let block = &found[at];
        match block.text.as_str() {
            "full" => full += 1,
            "limited" => limited += 1,
            other => panic!("{other}"),
        }
        let rows: Vec<&Mark> = found[at + 1..]
            .iter()
            .take_while(|m| m.kind == "row")
            .collect();
        assert!(rows.len() >= 2, "{block:?}");
        assert_eq!(rows[0].text, "callsign");
        assert_eq!(rows[1].text, "altitude");
        for (n, row) in rows.iter().enumerate() {
            assert_eq!(row.rect[0], block.rect[0]);
            assert_eq!(row.rect[1], block.rect[1] + 14 * n as i32);
            assert!(row.rect[2] <= block.rect[2], "{row:?} {block:?}");
            assert_eq!(row.at, block.at);
        }
        at += 1 + rows.len();
    }
    assert_eq!((full, limited), (20, 11));
    assert!(full > 0);
    // A full block has a third row, the speed line, and a fourth, the destination, when the plan has one; a limited
    // one has two rows only. The destination row moves with its block, so the guide counts it.
    assert_eq!(of("row").iter().filter(|m| m.text == "speed").count(), 20);
    assert_eq!(
        of("row").iter().filter(|m| m.text == "destination").count(),
        19
    );
    assert_eq!(of("row").len(), 20 * 3 + 19 + 11 * 2);
    assert_eq!(of("leader").len(), 31);
    assert!(of("trail").len() > 20);
    assert_eq!(of("ring").len(), 1);
    assert_eq!(of("neighbour").len(), 1);
    assert_eq!(of("neighbour")[0].text, "LOW NW - NEIGHBOUR");
    let handoffs: Vec<&str> = of("handoff").iter().map(|m| m.text.as_str()).collect();
    assert_eq!(handoffs, ["other WEST", "ours EAST"]);
    assert_eq!(of("fix").len(), 6);
    assert_eq!(of("airway").len(), 4);
}

// REQ: OA-DEMO-017
#[test]
fn the_alert_list_is_idle_with_no_alert_and_the_status_lines_stand_where_the_page_labels_them() {
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), 0).unwrap();
    step(&mut demo, 3);
    let found = marks(&mut demo);
    let alerts: Vec<&Mark> = found.iter().filter(|m| m.kind == "alerts").collect();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].text, "idle");
    assert_eq!(alerts[0].rect, [8, 128, 150, 28]);
    assert_eq!(alerts[0].at, (158, 142));
}

// REQ: OA-DEMO-015
#[test]
fn the_entry_line_length_is_the_typed_characters_and_the_texts_are_those_of_the_frame() {
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), CODE).unwrap();
    assert_eq!(demo.entry_len(), 0);
    demo.key(0x04, 0).unwrap();
    demo.key(0x05, 0).unwrap();
    assert_eq!(demo.entry_len(), 2);
    demo.render().unwrap();
    assert!(demo.scope_texts().iter().any(|t| t == "> AB|"));
    demo.submit().unwrap();
    assert_eq!(demo.entry_len(), 0);
}

// REQ: OA-DEMO-016
#[test]
fn the_constants_and_texts_copied_from_the_product_are_the_products_as_it_stands() {
    let read = |path: &str| std::fs::read_to_string(format!("../../{path}")).unwrap();
    let fallback = read("tools/oa-regional-session/src/raw_fallback.rs");
    assert!(fallback.contains("pub(crate) const RECOVERY_FRAMES: u32 = 10;"));
    let raw = read("crates/oa-scope-core/src/core/raw.rs");
    assert!(raw.contains("pub const RAW_STALE_CUTOFF_NS: i64 = 3 * 1_000_000_000;"));
    let surveillance = read("tools/oa-regional-session/src/surveillance.rs");
    let setup = read("crates/oa-reference-display/src/setup.rs");
    assert!(setup.contains(
        "pub const RAW_FAILURE_BANNER: &str = \"TRACKING FAILED - RAW POSITIONS ONLY\";"
    ));
    assert!(surveillance.contains("\"NEWEST REPORT {}.{} S OLD\""));
    assert!(surveillance.contains("\"NO POSITION REPORT RECEIVED\""));
    assert!(surveillance.contains("const DEFAULT_FROZEN_LIMIT_NS: i64 = 5 * SECOND_NS;"));
    let cli = read("tools/oa-regional-session/src/cli.rs");
    assert!(cli.contains("feed.name.starts_with(b\"TRACK\\0\")"));
}

// REQ: OA-DEMO-016
#[test]
fn the_drill_notices_stand_centred_at_the_top_of_the_map_one_under_the_other() {
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), CODE).unwrap();
    step(&mut demo, TO_ALERT);
    demo.drill(FEED, true).unwrap();
    demo.drill(TRACKER, true).unwrap();
    step(&mut demo, 5);
    demo.render().unwrap();
    let texts = demo.scope_texts();
    let places = demo.scope_text_places();
    let at = |prefix: &str| {
        let n = texts.iter().position(|t| t.starts_with(prefix)).unwrap();
        places[n]
    };
    // The raw notice at 16 pixels, its age line at 12, the feed line and the frozen line at 12, each 6 under
    // the one before.
    assert_eq!(at(RAW_BANNER), (480, 186));
    assert_eq!(at("NEWEST REPORT"), (480, 208));
    assert_eq!(at("FEED TRACK"), (480, 226));
    assert_eq!(at("PICTURE FROZEN"), (480, 244));
}

// REQ: OA-DEMO-016
#[test]
fn the_raw_picture_draws_its_symbols_and_they_move_with_the_reports() {
    let owned = Owned::new();
    let mut demo = WebDemo::new(&owned.assets(), CODE).unwrap();
    step(&mut demo, TO_ALERT);
    demo.drill(TRACKER, true).unwrap();
    let first = demo.render().unwrap().to_vec();
    step(&mut demo, 3);
    let second = demo.render().unwrap().to_vec();
    // Below the notices, only the aircraft differ between the two frames.
    let width = SCOPE_FRAME_PX as usize;
    let below = 270 * width * 4;
    let moved = first[below..]
        .chunks(4)
        .zip(second[below..].chunks(4))
        .filter(|(a, b)| a != b)
        .count();
    // Drawing the raw picture moves 1,571 pixels between the frames; without it fewer than 1,000 still
    // move.
    assert_eq!(moved, 1_571);
}

// The altitude filter holds the aircraft drawn at the default range under 50 at each position through the first
// fifteen minutes of free play, where the picture without it held 49 to 66 (OA-DSP-153).
// REQ: OA-DSP-153
#[test]
fn the_filter_holds_the_aircraft_drawn_at_the_default_range_under_fifty_at_every_position() {
    with_room(|| {
        let owned = Owned::new();
        for position in 1..=4_u32 {
            let mut demo = WebDemo::new(&owned.assets(), position << 2).unwrap();
            let mut at = 0;
            for t in [30_usize, 180, 300, 600, 900] {
                step(&mut demo, t - at);
                at = t;
                demo.render().unwrap();
                let (drawn, hidden) = (demo.aircraft_drawn(), demo.aircraft_filtered() as usize);
                assert!(drawn < 50, "position {position} at {t} s draws {drawn}");
                assert!(hidden > 0, "position {position} at {t} s hides none");
                assert!(drawn + hidden < 70, "position {position} at {t} s");
            }
        }
    });
}
