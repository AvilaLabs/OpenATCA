#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use oa_display_stream::choose::{served_by_order, TWO_SERVE};
use oa_display_stream::{Config, IncomingKind, Server};
use oa_reference_display::display::DisplaySetup;
use oa_regional_session::scale_load::LoadVariant;
use oa_regional_session::scale_run::{centre_for, profile_for, synthetic_snapshot};

fn encoded(adaptation: [u8; 32], cutoff: i64) -> Vec<u8> {
    let mut frame = dif::PresentationFrame::default();
    frame.header.adaptation = adaptation;
    frame.header.engine_time_ns = cutoff;
    frame.header.sequence = u64::try_from(cutoff).unwrap();
    frame.facts = Some(dif::PictureFacts {
        newest_track_ns: dif::NO_TRACK_TIME,
        frozen_limit_ns: 5_000_000_000,
        flags: dif::FACT_SURVEILLANCE,
        ..Default::default()
    });
    let mut bytes = Vec::new();
    dif::encode(&frame, &mut bytes).unwrap();
    bytes
}

/// Looks until the engine at `server` has the display too: before that its frames go to no one.
fn connected(desk: &mut Desk, server: &Server) {
    look_until(desk, |desk| {
        desk.connected() && !server.connected().is_empty()
    });
}

/// Looks until `done`, on the real clock, since the bytes come through the system.
#[track_caller]
fn look_until(desk: &mut Desk, done: impl Fn(&Desk) -> bool) {
    let start = Instant::now();
    while !done(desk) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{}",
            desk.words()
        );
        desk.look(Instant::now());
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The kinds and bytes of what the display said, once `count` messages came.
fn said(server: &Server, count: usize) -> Vec<(IncomingKind, Vec<u8>)> {
    let (start, mut came) = (Instant::now(), Vec::new());
    loop {
        let mut some = Vec::new();
        server.take_incoming(&mut some);
        let own = |kind: &IncomingKind| {
            matches!(
                kind,
                IncomingKind::Request | IncomingKind::Report | IncomingKind::Refused
            )
        };
        came.extend(
            some.into_iter()
                .filter(|m| own(&m.kind))
                .map(|m| (m.kind, m.bytes)),
        );
        if came.len() >= count {
            return came;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{}", came.len());
        std::thread::sleep(Duration::from_millis(2));
    }
}

// REQ: OA-DIF-058
// Derivation: the picture is the frame's pixels whoever sent it, so a frame of the second engine is painted
// as one of the first; the one display goes on over both with no key and no restart.
#[test]
fn one_display_stays_over_two_engines_and_reports_and_enters_to_each() {
    let dir = std::env::temp_dir().join(format!("oa-screen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("s.sock");
    let snapshot = synthetic_snapshot().unwrap();
    let ours = oa_sha256::sha256(&snapshot);
    let mut profile = profile_for(true).surveillance.scope();
    (profile.frame_width, profile.frame_height) = (1200, 604);
    let setup = DisplaySetup {
        snapshot: &snapshot,
        view: centre_for(LoadVariant::Conus).view(),
        profile,
        msaw_marker_budget: 0,
    };
    let screen = Screen::new(&setup, 1).unwrap();
    let entries = Entries::new(1, 0).unwrap();
    let mut desk = Desk::new(&path, 1, screen, entries, Instant::now());

    let first = Server::bind(&path, Config::default()).unwrap();
    // Made before the display connects: it is given that frame as the engine's newest.
    first.publish(&encoded(ours, 5));
    look_until(&mut desk, |desk| desk.frames == 1);
    let picture = desk.paint(Instant::now()).unwrap().unwrap().to_vec();
    assert_eq!(picture.len(), 1200 * 604 * 4);
    assert!(desk.paint(Instant::now()).unwrap().is_none(), "nothing new");
    desk.shown(Instant::now()).unwrap();
    for typed in "ACTOR 1".chars() {
        desk.key(Key::Typed(typed), Instant::now()).unwrap();
    }
    assert!(!desk.key(Key::Enter, Instant::now()).unwrap());
    let came = said(&first, 2);
    let report = dif::decode_report(&came[0].1).unwrap();
    assert_eq!((came[0].0, report.position), (IncomingKind::Report, 1));
    assert!(report.visible_ns >= 5);
    assert_eq!(came[1].0, IncomingKind::Request);

    drop(first);
    look_until(&mut desk, |desk| !desk.connected());
    let second = Server::bind(&path, Config::default()).unwrap();
    connected(&mut desk, &second);
    // A frame of another map is refused aloud, and the picture before it stays.
    second.publish(&encoded([9; 32], 6));
    let other = "THE ENGINE RUNS ON ANOTHER ADAPTATION";
    look_until(&mut desk, |desk| desk.words().starts_with(other));
    assert_eq!(said(&second, 1)[0].0, IncomingKind::Refused);
    second.publish(&encoded(ours, 7));
    second.publish(&encoded(ours, 8));
    look_until(&mut desk, |desk| desk.frames == 3);
    assert!(
        desk.words().starts_with("ACTOR 1 NOT CONFIRMED"),
        "{}",
        desk.words()
    );
    assert!(desk.paint(Instant::now()).unwrap().is_some());
    desk.shown(Instant::now()).unwrap();
    // The entry was not sent again: the report is the first thing the second engine gets.
    assert_eq!(said(&second, 1)[0].0, IncomingKind::Report);
    // QUIT closes this display. It is no entry, so the engine is sent nothing.
    for typed in "QUIT".chars() {
        assert!(!desk.key(Key::Typed(typed), Instant::now()).unwrap());
    }
    assert!(desk.key(Key::Enter, Instant::now()).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: two that serve in one term from the start have shown this display no picture, so what it
// states of them is all the screen has: the row above the words, as a screen given those words draws it.
// REQ: OA-DIF-065
#[test]
fn two_engines_that_serve_in_one_term_are_drawn_on_the_screen_before_any_picture() {
    let dir = std::env::temp_dir().join(format!("oa-screen-two-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let (a_path, b_path) = (dir.join("a"), dir.join("b"));
    let engine = |path| {
        let server = Server::bind(path, Config::default()).unwrap();
        server.set_standing(1, true);
        server
    };
    let _engines = (engine(&a_path), engine(&b_path));
    let snapshot = synthetic_snapshot().unwrap();
    let mut profile = profile_for(true).surveillance.scope();
    (profile.frame_width, profile.frame_height) = (1200, 604);
    let setup = DisplaySetup {
        snapshot: &snapshot,
        view: centre_for(LoadVariant::Conus).view(),
        profile,
        msaw_marker_budget: 0,
    };
    let paths = Paths::new(&a_path, Some(&b_path));
    let screen = Screen::new(&setup, 1).unwrap();
    let entries = Entries::new(1, 0).unwrap();
    let mut desk = Desk::new(paths, 1, screen, entries, Instant::now());
    look_until(&mut desk, |desk| !desk.engines().is_empty());
    assert_eq!(desk.engines(), TWO_SERVE);

    let mut other = Screen::new(&setup, 1).unwrap();
    let mut drawn = |notices| other.paint(0, notices, "", "").unwrap().to_vec();
    let painted = desk.paint(Instant::now()).unwrap().unwrap();
    assert!(painted == drawn(["", "", TWO_SERVE]));
    assert!(painted != drawn(["", "", ""]));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a switch raises the term within its generation and states nothing. A term of an order's
// generation is stated, on the screen, until Escape on an empty line; the next switch of that generation
// states nothing again, and a later order is stated anew.
// REQ: OA-DIF-065
#[test]
fn an_order_past_the_rule_is_on_the_screen_until_it_is_taken_away() {
    let dir = std::env::temp_dir().join(format!("oa-screen-order-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let server = Server::bind(&dir.join("e"), Config::default()).unwrap();
    server.set_standing(2, true);
    let snapshot = synthetic_snapshot().unwrap();
    let mut profile = profile_for(true).surveillance.scope();
    (profile.frame_width, profile.frame_height) = (1200, 604);
    let setup = DisplaySetup {
        snapshot: &snapshot,
        view: centre_for(LoadVariant::Conus).view(),
        profile,
        msaw_marker_budget: 0,
    };
    let screen = Screen::new(&setup, 1).unwrap();
    let entries = Entries::new(1, 0).unwrap();
    let paths = Paths::new(&dir.join("e"), None);
    let mut desk = Desk::new(paths, 1, screen, entries, Instant::now());
    connected(&mut desk, &server);
    let first = (2_000_000_000_u64 << 24) | 1;
    server.set_standing(first, true);
    look_until(&mut desk, |desk| !desk.order().is_empty());
    assert_eq!(desk.order(), served_by_order(first));
    let painted = desk.paint(Instant::now()).unwrap().unwrap().to_vec();
    let mut other = Screen::new(&setup, 1).unwrap();
    let mut drawn = |order: &str| other.paint(0, ["", order, ""], "", "").unwrap().to_vec();
    assert!(painted == drawn(&served_by_order(first)) && painted != drawn(""));
    assert!(!desk.key(Key::Escape, Instant::now()).unwrap());
    assert_eq!(desk.order(), "");
    server.set_standing(first + 1, true);
    let later = (2_000_000_200_u64 << 24) | 1;
    for _ in 0..50 {
        desk.look(Instant::now());
        assert_eq!(desk.order(), "");
        std::thread::sleep(Duration::from_millis(2));
    }
    server.set_standing(later, true);
    look_until(&mut desk, |desk| !desk.order().is_empty());
    assert_eq!(desk.order(), served_by_order(later));
    let _ = std::fs::remove_dir_all(&dir);
}
