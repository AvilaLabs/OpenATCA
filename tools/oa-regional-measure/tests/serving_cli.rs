#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! A session served by one process and taken over by another (OA-REG-139).

mod common;

use common::{now, Engine, Frame, Session, SMALL};
use oa_regional_session::host_faults::CLASS_SUPERVISOR;
use oa_regional_session::input_log::{LogInput, StreamReader};
use oa_regional_session::input_log_file::open_log;
use oa_regional_session::runtime::regional_adaptation_sha256;
use oa_regional_session::scale_load::LoadVariant;
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The longest a switch may leave a display without a new frame, in milliseconds (row w5-04).
const GAP_LIMIT_MS: i64 = 5_000;
/// The cutoffs of the feed, one a second, for one switch, and for the three of the supervisor's test.
const LAST: &str = "40";
const LONG: &str = "240";

fn length(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |found| found.len())
}

/// A session and its standby, which has followed it to where it is, with the last frame read.
fn in_step(name: &str) -> (PathBuf, Engine, Engine, Frame) {
    let dir = std::env::temp_dir().join(format!("oa-serving-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let (log, own) = (dir.join("live.oalog"), dir.join("own"));
    let (log_arg, own_arg) = (log.to_str().unwrap(), own.to_str().unwrap());
    let from = now();
    let mut live = Engine::start(&["--serve", log_arg], &SMALL, &from, LAST);
    let mut last = live.frame(&mut Vec::new()).unwrap();
    let standby = Engine::start(&["--standby", log_arg, own_arg], &SMALL, &from, LAST);
    let begun = Instant::now();
    while length(&own.join("session.oalog")) < length(&log) {
        assert!(begun.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(20));
    }
    // A frame made with the standby in step: one after all that was said while it joined.
    let joined = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    while last.made_ms <= i64::try_from(joined.as_millis()).unwrap() {
        last = live.frame(&mut Vec::new()).unwrap();
    }
    (dir, live, standby, last)
}

/// Whether a standby may begin at `first` when the last frame of the engine before it was `last`. An engine
/// shows a frame and does not wait for its record, so one killed in between leaves that cutoff to be made
/// again.
fn follows_on(first: i64, last: i64, killed: bool) -> bool {
    first == last + 1 || (killed && first == last)
}

/// The frames of the standby to its end follow `last` with no cutoff left out, the first under a new number
/// and inside the limit.
fn assert_goes_on(mut standby: Engine, last: Frame, killed: bool) {
    let mut said = Vec::new();
    let mut frames = Vec::new();
    while let Some(frame) = standby.frame(&mut said) {
        frames.push(frame);
    }
    assert_eq!(standby.child.wait().unwrap().code(), Some(0), "{said:?}");
    assert!(said.iter().any(|line| line.starts_with("took over")));
    let taken = said.iter().find_map(|line| line.strip_prefix("taken\t"));
    let taken: i64 = taken.unwrap().parse().unwrap();
    assert!((last.made_ms..=frames[0].made_ms).contains(&taken));
    let gap = frames[0].made_ms - last.made_ms;
    println!("gap\t{gap} ms\ttaken\t{} ms", taken - last.made_ms);
    assert!(gap < GAP_LIMIT_MS, "{gap} ms");
    assert!(frames[0].number > last.number + (1 << 20));
    let first = frames[0].second;
    assert!(follows_on(first, last.second, killed), "{first} {last:?}");
    for (frame, due) in frames.iter().zip(first..) {
        assert_eq!(frame.second, due);
    }
}

// Derivation: the session is killed right after a frame, with the standby in step. The feed goes on, so
// the next cutoff is due within a second, and the standby makes every frame from the one after the last.
// REQ: OA-REG-139
#[test]
fn a_killed_session_is_taken_over_by_its_standby_with_no_cutoff_left_out() {
    let (dir, mut live, standby, mut last) = in_step("killed");
    live.child.kill().unwrap();
    // What it had said before the kill was shown as well.
    while let Some(frame) = live.frame(&mut Vec::new()) {
        last = frame;
    }
    assert_goes_on(standby, last, true);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the operator orders the switch at the standby and then closes the session, which ends as it
// should, exit 0.
// REQ: OA-REG-139
#[test]
fn an_ordered_switch_closes_the_session_and_the_standby_goes_on() {
    let (dir, mut live, mut standby, mut last) = in_step("ordered");
    standby.tell("switch");
    live.tell("close");
    while let Some(frame) = live.frame(&mut Vec::new()) {
        last = frame;
    }
    assert_eq!(live.child.wait().unwrap().code(), Some(0));
    assert_goes_on(standby, last, false);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Whether the live log at `path` has the notice that its engine has no supervisor.
fn says_no_supervisor(path: &Path, adaptation: &[u8; 32]) -> bool {
    let mut records = StreamReader::new(open_log(path).unwrap(), adaptation).unwrap();
    // A record the engine is writing now ends the reading.
    while let Ok(Some((_, input))) = records.next_record() {
        if matches!(input, LogInput::HostNotice { class, value: 1 } if class == CLASS_SUPERVISOR) {
            return true;
        }
    }
    false
}

// Derivation: the engine that serves is stopped where it is (SIGSTOP), so it keeps its log. The
// supervisor ends it after 2.5 s and the standby goes on with the next cutoff, inside the limit. A new
// standby is started; the engine that serves now is killed, and that one goes on. An operator then orders a
// switch to the third. Last the supervisor is killed: the engine that serves goes on writing its
// log, and its display is told.
// REQ: OA-REG-140
#[test]
fn a_supervised_session_goes_on_by_its_standby_past_a_hang_a_kill_an_order_and_the_supervisors_death(
) {
    let dir = std::env::temp_dir().join(format!("oa-supervised-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut session = Session::start(&dir, &[], &SMALL, LONG);
    for (number, strike) in [(1, "-STOP"), (2, "-KILL")] {
        let last = session.struck(number, strike);
        let first = session.frame_of(number);
        let gap = first.1 - last.1;
        println!("gap\t{gap} ms");
        assert!(gap < GAP_LIMIT_MS, "engine {number}: {gap} ms");
        assert!(
            follows_on(first.0, last.0, true),
            "{number}: {first:?} {last:?}"
        );
    }
    session.until(|cells| (cells[0] == "3" && cells[1] == "follows").then_some(()));
    // Read before the order: the second engine may be closed before it makes another.
    let mut last = session.frame_of(2);
    session.supervisor.tell("switch");
    let first = session.until(|cells| match cells {
        [from @ ("2" | "3"), "frame", _, second, made, ..] => {
            let frame = (second.parse().unwrap(), made.parse().unwrap());
            if *from == "3" {
                return Some(frame);
            }
            last = frame;
            None
        }
        [said] => {
            assert!(!said.starts_with("SWITCH REFUSED"));
            None
        }
        _ => None,
    });
    assert_eq!(first.0, last.0 + 1);
    assert!(first.1 - last.1 < GAP_LIMIT_MS);

    session.supervisor.child.kill().unwrap();
    session.supervisor.child.wait().unwrap();
    let log = dir.join("3").join("session.oalog");
    // It goes on, and tells its display that nothing would end it if it hung.
    let runtime = new_runtime(centre_for(LoadVariant::Conus), profile_for(false), false).unwrap();
    let adaptation = regional_adaptation_sha256(&runtime);
    let begun = Instant::now();
    while !says_no_supervisor(&log, &adaptation) {
        assert!(begun.elapsed() < Duration::from_secs(20), "it stopped");
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
}
