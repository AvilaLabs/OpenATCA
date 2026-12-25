#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

//! The entries of a display on a served session, over a switch (OA-REG-141).

mod common;

use common::switches::{connect, enter};
use common::{now, Engine, SMALL};
use oa_display_interface as dif;
use std::path::Path;

const LAST: &str = "60";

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
    // The system may close a dead engine's streams before the socket it listened at, which takes a display
    // until then. With its process gone the socket refuses one until the standby has the path.
    live.child.wait().unwrap();
    while let Ok(Some(_)) = display.receive() {}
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
