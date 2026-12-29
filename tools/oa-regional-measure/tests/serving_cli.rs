#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! A session served by one process and taken over by another (OA-REG-139).

mod common;

use common::{now, Engine, Frame, Session, SMALL};
use oa_regional_measure::serving::served_runtime;
use oa_regional_session::host_faults::{CLASS_RESTARTED, CLASS_SUPERVISOR};
use oa_regional_session::input_log::{LogInput, StreamReader};
use oa_regional_session::input_log_file::open_log;
use oa_regional_session::runtime::regional_adaptation_sha256;
use oa_regional_session::scale_load::LoadVariant;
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

/// The receipt second of each cutoff the log at `path` holds.
fn steps(path: &Path) -> Vec<i64> {
    let adaptation = adaptation();
    let mut records = StreamReader::new(open_log(path).unwrap(), &adaptation).unwrap();
    let mut steps = Vec::new();
    // A record the engine is writing now, or was when it died, ends the reading.
    while let Ok(Some((_, input))) = records.next_record() {
        if let LogInput::Step { batch, .. } = input {
            steps.push(batch.receipt_ns / 1_000_000_000);
        }
    }
    steps
}

/// The adaptation of the session these tests serve, as its log names it.
fn adaptation() -> [u8; 32] {
    let runtime = served_runtime(LoadVariant::Conus, false).unwrap();
    regional_adaptation_sha256(&runtime)
}

/// The log at `path` leaves no cutoff out, and ends at `last` or later.
fn assert_no_cutoff_left_out(path: &Path, last: i64) {
    let steps = steps(path);
    assert!(
        steps.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "{steps:?}"
    );
    assert!(steps.last() >= Some(&last), "{steps:?}");
}

/// The frames of the standby, whose log is `log`, to its end: none is older than `last`, the newest the
/// engine before showed, and they follow each other with none left out or shown twice, the first under
/// a new number and inside the limit. Its log leaves no cutoff out.
fn assert_goes_on(mut standby: Engine, last: Frame, log: &Path) {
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
    // The last one shown comes again when the log did not have it (OA-REG-139).
    assert!(frames[0].second >= last.second, "{:?} {last:?}", frames[0]);
    for (frame, due) in frames.iter().zip(frames[0].second..) {
        assert_eq!(frame.second, due);
    }
    assert_no_cutoff_left_out(log, frames[frames.len() - 1].second);
}

// Derivation: the session is killed right after a frame, with the standby in step. The feed goes on, so
// the next cutoff is due within a second. The standby makes every cutoff, and its frames go on from the
// newest it holds: the last one shown again when the kill came before its record, and never an older one.
// REQ: OA-REG-139
#[test]
fn a_killed_session_is_taken_over_by_its_standby_with_no_cutoff_left_out() {
    let (dir, mut live, standby, mut last) = in_step("killed");
    live.child.kill().unwrap();
    // What it had said before the kill was shown as well.
    while let Some(frame) = live.frame(&mut Vec::new()) {
        last = frame;
    }
    assert_goes_on(standby, last, &dir.join("own").join("session.oalog"));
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
    assert_goes_on(standby, last, &dir.join("own").join("session.oalog"));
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
        assert!(first.0 >= last.0, "engine {number}: {first:?} {last:?}");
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
    assert!(first.0 >= last.0, "{first:?} {last:?}");
    assert!(first.1 - last.1 < GAP_LIMIT_MS);
    // The third engine's log holds the session from its start, through all three switches.
    assert_no_cutoff_left_out(&dir.join("3").join("session.oalog"), first.0);

    session.supervisor.child.kill().unwrap();
    session.supervisor.child.wait().unwrap();
    let log = dir.join("3").join("session.oalog");
    // It goes on, and tells its display that nothing would end it if it hung.
    let adaptation = adaptation();
    let begun = Instant::now();
    while !says_no_supervisor(&log, &adaptation) {
        assert!(begun.elapsed() < Duration::from_secs(20), "it stopped");
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the disk of the one machine sticks and an operator orders a switch. The standby's log is on that
// disk, so the order is refused before anything is told to either engine, and the engine goes on serving.
// REQ: OA-REG-140, OA-REG-157
#[test]
fn a_switch_ordered_with_the_disk_stuck_is_refused_and_the_engine_serves_on() {
    let temp = std::env::temp_dir();
    let dir = temp.join(format!("oa-supervised-stuck-{}", std::process::id()));
    let hang = temp.join(format!("oa-hang-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let more = ["--hang-if", hang.to_str().unwrap()];
    let mut session = Session::start(&dir, &more, &SMALL, LONG);
    // Engine 0 serves and engine 1 stands by.
    session
        .until(|cells| (cells.len() > 2 && cells[0] == "1" && cells[1] == "follows").then_some(()));
    std::fs::write(&hang, "disk").unwrap();
    while hang.exists() {
        session.frame_of(0);
    }
    session.until(|cells| (cells == ["0", "disk", "stuck"]).then_some(()));
    // At once, and again past the 10 s at which the log gives its writer up, whose call still runs.
    for frames in [1, 12] {
        for _ in 0..frames {
            session.frame_of(0);
        }
        session.supervisor.tell("switch");
        let said = session.until(|cells| match cells {
            [said] if said.starts_with("SWITCH REFUSED") => Some((*said).to_owned()),
            _ => None,
        });
        assert_eq!(
            said,
            "SWITCH REFUSED: the disk of this machine takes nothing"
        );
    }
    for _ in 0..2 {
        session.frame_of(0);
    }
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the first engine is killed and its standby goes on. Then the supervisor and both engines are
// killed, as when the machine loses its power, and the supervisor is started again on the same folder
// with the same feed. A new engine goes on with the session from the log of the newest, the second's, its
// first frame is of a later cutoff than any shown, its log holds every cutoff of that one and says how
// long the picture was absent, and a standby follows it.
// REQ: OA-REG-109, OA-REG-140
#[test]
fn a_supervisor_started_again_goes_on_with_the_session_that_was_not_closed() {
    let dir = std::env::temp_dir().join(format!("oa-supervised-again-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut session = Session::start(&dir, &[], &SMALL, LONG);
    session.struck(1, "-KILL");
    session.until(|cells| (cells[0] == "2" && cells[1] == "follows").then_some(()));
    let (shown, _) = session.frame_of(1);
    session.lose_power();
    let old = steps(&dir.join("1").join("session.oalog"));
    let from = session.from.to_string();
    let mut again = Session::start_from(&dir, &[], &SMALL, from, LONG);
    let (second, _) = again.frame_of(3);
    assert!(second > shown, "{second} {shown}");
    again.until(|cells| (cells[0] == "4" && cells[1] == "follows").then_some(()));
    let log = dir.join("3").join("session.oalog");
    let now = steps(&log);
    assert!(now.starts_with(&old), "{old:?} {now:?}");
    assert!(now.windows(2).all(|pair| pair[1] > pair[0]), "{now:?}");
    let adaptation = adaptation();
    let mut records = StreamReader::new(open_log(&log).unwrap(), &adaptation).unwrap();
    let mut said = false;
    while let Ok(Some((_, input))) = records.next_record() {
        said |= matches!(input, LogInput::HostNotice { class, .. } if class == CLASS_RESTARTED);
    }
    assert!(said, "the absence is not said");
    drop(again);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a session whose feed has ended is closed. A supervisor started again on its folder ends
// with an error and starts no engine.
// REQ: OA-REG-109
#[test]
fn a_session_that_was_closed_is_not_gone_on_with() {
    let dir = std::env::temp_dir().join(format!("oa-supervised-closed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut session = Session::start(&dir, &[], &SMALL, "8");
    while session.supervisor.line("engine").is_some() {}
    assert_eq!(session.supervisor.child.wait().unwrap().code(), Some(0));
    let mut again = Session::start(&dir, &[], &SMALL, "8");
    assert_eq!(again.supervisor.line("engine"), None);
    assert_eq!(again.supervisor.child.wait().unwrap().code(), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}
