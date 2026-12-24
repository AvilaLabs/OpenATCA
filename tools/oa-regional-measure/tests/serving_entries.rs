#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

//! The entries of a display on a served session, over a switch (OA-REG-141).

mod common;

use common::{now, Engine, SMALL};
use oa_display_interface as dif;
use oa_display_stream::{Client, FromEngine};
use oa_regional_session::entry_request::parse_request;
use std::path::Path;
use std::time::{Duration, Instant};

const LAST: &str = "60";
const LIMIT: Duration = Duration::from_secs(30);

fn connect(path: &Path) -> Client {
    let begun = Instant::now();
    loop {
        if let Ok(client) = Client::connect(path, 1) {
            return client;
        }
        assert!(begun.elapsed() < LIMIT);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Makes the entry `line` as number `seq` with the claim given, and returns its final state and words.
fn enter(client: &mut Client, seq: u64, line: &str, claim: (u32, [u8; 8])) -> (u8, String) {
    let mut bytes = Vec::new();
    let request = parse_request(line, seq, claim.0, claim.1).unwrap();
    dif::encode_request(&request, &mut bytes).unwrap();
    client.send_request(&bytes).unwrap();
    let begun = Instant::now();
    while begun.elapsed() < LIMIT {
        let Some(FromEngine::Frame { frame, .. } | FromEngine::Newest { frame, .. }) =
            client.receive().unwrap()
        else {
            panic!("{line}: the engine is gone");
        };
        let frame = dif::decode(&frame).unwrap().0;
        let waits = [dif::ENTRY_RECORDING, dif::ENTRY_RECORDING_LATE];
        let of = |it: &&dif::EntryResult| it.entry_seq == seq && !waits.contains(&it.state);
        if let Some(result) = frame.entries.iter().find(of) {
            return (result.state, result.text.as_str().to_owned());
        }
    }
    panic!("{line}: no answer");
}

// Derivation: ALPHA signs in at the engine that is killed. SIGNOUT is taken only from a position someone is
// signed in at, so the standby that takes it still had ALPHA there, and refuses the second one.
// REQ: OA-REG-141
#[test]
fn a_display_enters_to_the_engine_that_serves_and_then_to_its_standby_with_the_sign_in_kept() {
    let dir = std::env::temp_dir().join(format!("oa-serving-entries-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("live")).unwrap();
    let at = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let (log, own, path) = (at("live/session.oalog"), at("own"), at("s.sock"));
    let registry = at("controllers");
    std::fs::write(&registry, "controller ALPHA\n").unwrap();
    let more = ["--displays", &path, "--controllers", &registry];
    let from = now();
    let args = [&["--serve", log.as_str()][..], &more].concat();
    let mut live = Engine::start(&args, &SMALL, &from, LAST);
    let mut display = connect(Path::new(&path));
    let nobody = (0, [0; 8]);
    let taken = enter(&mut display, 1, "SIGNIN 1 ALPHA", nobody);
    assert_eq!(taken.0, dif::ENTRY_ACCEPTED, "{taken:?}");

    let args = [&["--standby", log.as_str(), own.as_str()][..], &more].concat();
    let mut standby = Engine::start(&args, &SMALL, &from, LAST);
    // In step: it has the last cutoff the live engine showed when it began, and one more.
    assert!(standby.line("follows").is_some());
    let second = live.frame(&mut Vec::new()).unwrap().second;
    while let Some(line) = standby.line("follows") {
        if line.split('\t').nth(1).unwrap().parse::<i64>().unwrap() > second {
            break;
        }
    }
    live.child.kill().unwrap();
    while let Ok(Some(_)) = display.receive() {}
    // The dead engine's socket refuses a display until the standby has the path.
    let mut display = connect(Path::new(&path));
    let taken = enter(&mut display, 2, "ACTOR 1", nobody);
    assert_eq!(taken.0, dif::ENTRY_ACCEPTED, "{taken:?}");
    let alpha = (1, *b"ALPHA\0\0\0");
    let taken = enter(&mut display, 3, "SIGNOUT 1", alpha);
    assert_eq!(taken.0, dif::ENTRY_ACCEPTED, "{taken:?}");
    let refused = enter(&mut display, 4, "SIGNOUT 1", (1, [0; 8]));
    assert_eq!(refused.0, dif::ENTRY_REFUSED, "{refused:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
