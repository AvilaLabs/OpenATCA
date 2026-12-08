//! What the browser build drives (OA-DEMO-009): a page choice, the typed entry line, a click, the
//! scope as RGBA, the reference logs, and replay to the same frame digests. The wasm half of the
//! parity is `tools/check_web_demo_parity.py` in CI.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_demo_engine::web::{
    brief, reference_log, replay_digests, scenario_of, title, Assets, FREE_BRIEF, FREE_LOG_END_MS,
    FREE_TITLE,
};
use oa_demo_engine::{InputLog, Session, WebDemo, SCENARIOS};

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
const TERRAIN_PATH: &str = "../../validation/demo-cut/denver-terrain-1.oadt";
const TERRAIN_SHA256: &str = "ad02addf04f73015402826ba663c84f34f62cd7a1fbc737b6f964c1cae494648";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";

fn unhex(text: &str) -> [u8; 32] {
    let mut want = [0u8; 32];
    for (n, b) in want.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[n * 2..n * 2 + 2], 16).unwrap();
    }
    want
}

/// The page's assets, owned: the cut and the sector with their hashes.
struct Owned {
    cut: Vec<u8>,
    sector: Vec<u8>,
    terrain: Vec<u8>,
}

impl Owned {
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

fn cut() -> (Owned, ()) {
    (
        Owned {
            cut: std::fs::read(CUT_PATH).unwrap(),
            sector: std::fs::read(SECTOR_PATH).unwrap(),
            terrain: std::fs::read(TERRAIN_PATH).unwrap(),
        },
        (),
    )
}

fn key(demo: &mut WebDemo, text: &str) {
    for ch in text.bytes() {
        let (usage, shift) = match ch {
            b'A'..=b'Z' => (0x04 + u32::from(ch - b'A'), 0),
            b'1'..=b'9' => (0x1e + u32::from(ch - b'1'), 0),
            b'0' => (0x27, 0),
            b' ' => (0x2c, 0),
            _ => panic!("no key for {ch}"),
        };
        demo.key(usage, shift).unwrap();
    }
}

// REQ: OA-DEMO-009
#[test]
fn the_page_choices_are_free_play_and_the_three_scenarios_in_order() {
    assert_eq!(scenario_of(0).unwrap(), None);
    for (n, sc) in SCENARIOS.iter().enumerate() {
        let choice = u32::try_from(n + 1).unwrap();
        assert_eq!(scenario_of(choice).unwrap().unwrap().id, sc.id);
        assert_eq!(title(choice), sc.title);
        assert_eq!(brief(choice), sc.brief);
    }
    assert!(scenario_of(32).is_err());
    assert!(scenario_of(u32::MAX).is_err());
    assert_eq!((title(0), brief(0)), (FREE_TITLE, FREE_BRIEF));
    assert_eq!((title(4), brief(4)), (FREE_TITLE, FREE_BRIEF));
}

// REQ: OA-DEMO-009
#[test]
fn a_typed_line_is_entered_and_logged_and_a_click_on_nothing_is_not() {
    let (bytes, ()) = cut();
    let mut demo = WebDemo::new(&bytes.assets(), 1).unwrap();
    assert_eq!(demo.now_ms(), SCENARIOS[0].start_ms());
    assert_eq!(demo.end_ms(), SCENARIOS[0].end_ms());
    assert!(demo.licence().contains("adsb.lol"));
    // Enter on an empty line does nothing; so does a click where no aircraft is.
    demo.submit().unwrap();
    demo.click(0, 0).unwrap();
    assert!(demo.log().entries.is_empty());
    for _ in 0..183 {
        assert!(!demo.step().unwrap());
    }
    key(&mut demo, "SELECT A43B91");
    // The line is not logged until it is entered.
    assert!(demo.log().entries.is_empty());
    demo.submit().unwrap();
    let log = demo.log();
    assert_eq!(
        log.entries,
        vec![(
            SCENARIOS[0].start_ms() + 183_000,
            "SELECT A43B91".to_owned()
        )]
    );
    assert_eq!(log.end_ms, demo.now_ms());
    // The line is empty again: another Enter adds nothing.
    demo.submit().unwrap();
    assert_eq!(demo.log().entries.len(), 1);
}

// REQ: OA-DEMO-009
#[test]
fn a_click_on_an_aircraft_selects_it_through_a_logged_entry_and_keeps_typed_text() {
    let (bytes, ()) = cut();
    let engine = {
        let a = bytes.assets();
        let mut engine =
            oa_demo_engine::from_demo_assets(a.cut, a.cut_sha256, a.sector, a.sector_sha256)
                .unwrap()
                .0;
        oa_demo_engine::web::enable_terrain(&mut engine, &a).unwrap();
        engine
    };
    let mut session = Session::new(engine, scenario_of(1).unwrap()).unwrap();
    session.run_to(1_181_000).unwrap();
    let mut hit = None;
    session.render_rgba(&mut vec![0u8; 960 * 4 * 960]).unwrap();
    'scan: for y in (0..960).step_by(5) {
        for x in (0..960).step_by(5) {
            if let Some(address) = session.engine().pick_address(x, y) {
                hit = Some((x, y, address));
                break 'scan;
            }
        }
    }
    let (x, y, address) = hit.expect("an aircraft is on the scope");
    session.type_key(0x04, 0).unwrap();
    session.type_key(0x05, 0).unwrap();
    session.click(x, y).unwrap();
    assert_eq!(
        session.log().entries,
        vec![(1_181_000, format!("SELECT {address:06X}"))]
    );
    // The two letters typed before the click are still in the line.
    assert_eq!(session.engine().entry_text(), "ab");
    // The answer names the aircraft by callsign, altitude and type, and carries no address.
    let said = session.engine().response();
    assert!(
        !said.starts_with("REFUSED") && !said.contains(&format!("{address:06X}")),
        "{said}"
    );
}

/// The scope after 30 s of free play, drawn by the page's own path.
#[inline(never)]
fn page_pixels() -> Vec<u8> {
    let (bytes, ()) = cut();
    let mut demo = WebDemo::new(&bytes.assets(), 0).unwrap();
    for _ in 0..30 {
        demo.step().unwrap();
    }
    demo.render().unwrap().to_vec()
}

/// The same scope drawn by a session with its frame hash on, as pixels and as its digest.
#[inline(never)]
fn hashed_session_scope() -> (Vec<u8>, [u8; 32]) {
    let (bytes, ()) = cut();
    let engine = {
        let a = bytes.assets();
        let mut engine =
            oa_demo_engine::from_demo_assets(a.cut, a.cut_sha256, a.sector, a.sector_sha256)
                .unwrap()
                .0;
        oa_demo_engine::web::enable_terrain(&mut engine, &a).unwrap();
        engine
    };
    let mut session = Session::new(engine, None).unwrap();
    session.run_to(30_000).unwrap();
    let digest = session.frame_digest().unwrap();
    let mut rgba = vec![0u8; 960 * 4 * 960];
    session.render_rgba(&mut rgba).unwrap();
    (rgba, digest)
}

// REQ: OA-DEMO-009
#[test]
fn the_scope_comes_out_as_opaque_rgba_of_the_frame_the_engine_drew() {
    let rgba = page_pixels();
    assert_eq!(rgba.len(), 960 * 960 * 4);
    assert!(rgba.chunks_exact(4).all(|p| p[3] == 255));
    // The page's frame, with no hash, is the pixels of a session that hashes its frames.
    let (hashed_rgba, digest) = hashed_session_scope();
    assert!(rgba == hashed_rgba, "the two scopes differ");
    assert_ne!(digest, [0u8; 32]);
    // More than a blank frame: the scope has more than one colour.
    assert!(rgba
        .chunks_exact(4)
        .any(|p| p[0] != rgba[0] || p[1] != rgba[1]));
}

// REQ: OA-DEMO-009
#[test]
fn a_session_with_its_frame_hash_off_draws_the_same_pixels_and_a_zero_digest() {
    let (bytes, ()) = cut();
    let engine = {
        let a = bytes.assets();
        oa_demo_engine::from_demo_assets(a.cut, a.cut_sha256, a.sector, a.sector_sha256)
            .unwrap()
            .0
    };
    let mut session = Session::new(engine, None).unwrap();
    session.run_to(5_000).unwrap();
    let on = session.frame_digest().unwrap();
    assert_ne!(on, [0u8; 32]);
    session.set_frame_digests(false);
    assert_eq!(session.frame_digest().unwrap(), [0u8; 32]);
    session.set_frame_digests(true);
    assert_eq!(session.frame_digest().unwrap(), on);
}

// REQ: OA-DEMO-009
#[test]
fn a_frame_buffer_of_the_wrong_length_is_refused() {
    let (bytes, ()) = cut();
    let engine = {
        let a = bytes.assets();
        oa_demo_engine::from_demo_assets(a.cut, a.cut_sha256, a.sector, a.sector_sha256)
            .unwrap()
            .0
    };
    let mut session = Session::new(engine, None).unwrap();
    assert!(session
        .render_rgba(&mut vec![0u8; 960 * 4 * 960 - 4])
        .is_err());
    assert!(session
        .render_rgba(&mut vec![0u8; 960 * 4 * 960 + 4])
        .is_err());
    assert!(session.render_rgba(&mut vec![0u8; 960 * 4 * 960]).is_ok());
}

// REQ: OA-DEMO-009
#[test]
fn a_session_stops_at_its_end_and_free_play_at_the_end_of_the_hour() {
    let (bytes, ()) = cut();
    let mut demo = WebDemo::new(&bytes.assets(), 3).unwrap();
    let steps = (SCENARIOS[2].end_ms() - SCENARIOS[2].start_ms()) / 1_000;
    for _ in 0..steps {
        assert!(!demo.step().unwrap());
    }
    assert_eq!(demo.now_ms(), SCENARIOS[2].end_ms());
    assert!(demo.step().unwrap());
    assert_eq!(demo.now_ms(), SCENARIOS[2].end_ms());
    assert_eq!(
        WebDemo::new(&bytes.assets(), 0).unwrap().end_ms(),
        3_600_000
    );
    assert!(WebDemo::new(&bytes.assets(), 20).is_err());
    assert!(WebDemo::new(
        &Assets {
            sector_sha256: [0; 32],
            ..bytes.assets()
        },
        0
    )
    .is_err());
    // The terrain is pinned like the cut and the sector (OA-DEMO-018).
    assert!(WebDemo::new(
        &Assets {
            terrain_sha256: [0; 32],
            ..bytes.assets()
        },
        0
    )
    .is_err());
}

// REQ: OA-DEMO-009
#[test]
fn the_reference_log_of_each_choice_holds_its_entries_to_its_end_and_replays_to_the_same_digests() {
    let (bytes, ()) = cut();
    let free = reference_log(&bytes.assets(), 0).unwrap();
    assert_eq!(free.end_ms, FREE_LOG_END_MS);
    let first: Vec<_> = SCENARIOS[0]
        .solution
        .iter()
        .map(|i| (i.at_ms, i.line.to_owned()))
        .collect();
    assert_eq!(free.entries, first);
    let log = reference_log(&bytes.assets(), 1).unwrap();
    assert_eq!(log.end_ms, SCENARIOS[0].end_ms());
    assert_eq!(log.entries, first);
    assert_eq!(InputLog::decode(&log.encode().unwrap()).unwrap(), log);
    // The digests: the start, every 60 s, every entry, and the end; the same twice.
    let digests = replay_digests(&bytes.assets(), 1, &log, 60_000).unwrap();
    // The start at 998 s; the points 1058, 1118 and 1178 before the entries; the two entries at 1181
    // and 1184; the points 1238 and 1298 before the end at 1313; the end: 1 + 3 + 2 + 2 + 1.
    assert_eq!(digests.len(), 9);
    assert_eq!(
        digests,
        replay_digests(&bytes.assets(), 1, &log, 60_000).unwrap()
    );
    assert_ne!(digests[0], digests[digests.len() - 1]);
    // A different log gives a different final frame.
    let mut other = log.clone();
    other.entries.pop();
    let changed = replay_digests(&bytes.assets(), 1, &other, 60_000).unwrap();
    assert_eq!(changed.len(), 8);
    assert_ne!(changed.last(), digests.last());
}

// REQ: OA-DEMO-009
#[test]
fn a_replay_refuses_an_interval_that_is_not_whole_seconds() {
    let (bytes, ()) = cut();
    let log = InputLog {
        entries: vec![],
        end_ms: 0,
    };
    assert!(replay_digests(&bytes.assets(), 0, &log, 0).is_err());
    assert!(replay_digests(&bytes.assets(), 0, &log, 1_500).is_err());
    assert_eq!(
        replay_digests(&bytes.assets(), 0, &log, 1_000)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        replay_digests(&bytes.assets(), 0, &log, u64::MAX / 2 / 1000 * 1000)
            .unwrap()
            .len(),
        2
    );
}
