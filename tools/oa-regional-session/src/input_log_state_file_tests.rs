//! The state a new file of a log begins with is written beside the session (OA-REG-156).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::tests::{replays_whole, runtime, scratch, Run};
use super::state_path;
use crate::input_log::{InputSide, LogInput};
use crate::input_log_file::{evidence_path, open_evidence};
use crate::input_log_set::NextHeader;
use crate::input_log_state_between::between;
use crate::runtime::regional_adaptation_sha256;
use crate::runtime::state::session::{decode, Position};

/// A run whose log takes states, in the file or two that `records` leave it.
fn taking(dir: &Path) -> Run {
    let mut run = Run::new(dir, 1 << 20);
    run.log.go_on_at_frame_out();
    run
}

/// The cutoff of `second` and then its frame.
fn shown(run: &mut Run, second: u32) {
    run.step(second);
    run.log.frame_out(&mut run.runtime);
}

fn wait_for(what: &str, mut there: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(30);
    while !there() {
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn idle(run: &Run) {
    wait_for("the state thread", || run.log.states_for_test().0);
}

/// The position of the state at `path`, read whole into a new runtime.
fn read(path: &Path) -> Position {
    let bytes = oa_sealed::read(path).unwrap();
    let mut side = InputSide::none();
    decode(&bytes, &mut runtime(), &mut side, &|_| true)
        .unwrap()
        .1
}

/// The names in `dir` that hold `part`.
fn named(dir: &Path, part: &str) -> usize {
    held(dir)
        .iter()
        .filter(|held| held.0.contains(part))
        .count()
}

/// The files in `dir` and their sizes.
fn held(dir: &Path) -> Vec<(String, u64)> {
    // seal-allow: lists the test's own temp folder
    let entries = std::fs::read_dir(dir).unwrap().map(Result::unwrap);
    entries
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, entry.metadata().map_or(0, |held| held.len()))
        })
        .collect()
}

/// The values of the "state is old" notices in the evidence of the log at `log`, in all its files.
fn ages(log: &Path) -> Vec<i64> {
    let mut text = String::new();
    let mut evidence = open_evidence(&evidence_path(log)).unwrap();
    std::io::Read::read_to_string(&mut evidence, &mut text).unwrap();
    text.lines()
        .filter_map(|line| line.split_once("host notice 11 "))
        .map(|(_, value)| value.parse::<i64>().unwrap())
        .collect()
}

// Derivation: file 1 is due behind the cutoff of second 301. The state beside it is read into a new
// runtime, and its position is what the header of file 1 says it follows. File 0 has none.
// REQ: OA-REG-156
#[test]
fn the_state_beside_a_file_is_the_session_just_before_its_first_record() {
    let dir = scratch("state-written");
    let mut run = taking(&dir);
    run.log.sync_beside_step();
    for second in [1, 301] {
        shown(&mut run, second);
    }
    idle(&run);
    let position = read(&state_path(&run.path, 1));
    let header = NextHeader {
        file: 1,
        training: false,
        sequence: position.next_sequence,
        previous: position.tail,
    };
    let held = oa_sealed::read(run.file(1)).unwrap();
    let adaptation = regional_adaptation_sha256(&run.runtime);
    assert!(held.starts_with(&header.bytes(&adaptation)));
    assert_eq!((position.file, position.next_sequence), (1, 3));
    assert_eq!(named(&dir, ".state"), 1);
    let summary = run.log.finish();
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the write of the state is stalled until the test lets it go. The cutoffs behind it, and the
// next file of the log, are not held by it: each takes under a second. The file due while it is still
// stalled has no state, and one is counted as skipped. File 2 is begun at the first cutoff from second
// 601 that knows what came of file 1, which a slow disk may not have said by then: cutoffs go on until
// it is there, each only once the disk has all but a few seconds of the session, since a paced log ten
// seconds behind its disk stops and goes on in no file.
// REQ: OA-REG-156
#[test]
fn a_stalled_write_of_a_state_holds_no_cutoff_and_the_next_is_skipped() {
    let dir = scratch("state-stall");
    let mut run = taking(&dir);
    run.log.set_behind_after_for_test(u64::MAX);
    let stalled = crate::step_io::arm_held_after(&dir, "state-piece", 0);
    for second in [1, 301] {
        shown(&mut run, second);
    }
    wait_for("file 1", || run.file(1).exists());
    let timed = |run: &mut Run, second| {
        let began = Instant::now();
        shown(run, second);
        assert!(began.elapsed() < Duration::from_secs(1), "{second}");
    };
    for second in [302, 303] {
        timed(&mut run, second);
    }
    let mut second = 600;
    let until = Instant::now() + Duration::from_secs(120);
    while !run.file(2).exists() {
        assert!(
            Instant::now() < until,
            "file 2 at second {second}: {}; files {:?}",
            run.log.why_no_file_for_test(),
            held(&dir)
        );
        if run.log.behind_s_for_test() < 5 {
            second += 1;
            timed(&mut run, second);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(run.log.states_for_test(), (false, 1, 0));
    stalled.release();
    idle(&run);
    assert!(state_path(&run.path, 1).exists());
    assert!(!state_path(&run.path, 2).exists());
    let summary = run.log.finish();
    assert_eq!((&summary.stop, summary.unlogged), (&None, 0));
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the disk has room for 100 bytes of a state. No file is left of it, the failure is
// counted and the log is whole. With room again, the next file has its state.
// REQ: OA-REG-156
#[test]
fn a_state_the_disk_has_no_room_for_leaves_no_file_and_the_next_is_written() {
    let dir = scratch("state-full");
    let mut run = taking(&dir);
    run.log.sync_beside_step();
    run.log.state_room_for_test(100);
    for second in [1, 301] {
        shown(&mut run, second);
    }
    idle(&run);
    assert_eq!(run.log.states_for_test(), (true, 0, 1));
    assert_eq!(named(&dir, ".state"), 0);
    run.log.state_room_for_test(0);
    for second in [302, 601] {
        shown(&mut run, second);
    }
    idle(&run);
    assert_eq!(read(&state_path(&run.path, 2)).file, 2);
    let summary = run.log.finish();
    assert_eq!(summary.stop, None);
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the writing thread ends at each step in turn, as a killed process would. Before the
// link there is no state under its name; behind it the state is whole.
// REQ: OA-REG-156
#[test]
fn a_write_ended_at_any_step_leaves_no_state_or_a_whole_one() {
    let steps = [
        ("state-create", false),
        ("state-piece", false),
        ("state-link", false),
        ("state-folder", true),
    ];
    for (step, there) in steps {
        let dir = scratch(step);
        let mut run = taking(&dir);
        run.log.sync_beside_step();
        crate::step_io::set_call_hook(
            &dir,
            Arc::new(move |label: &str| assert!(label != step, "ended at {step}")),
        );
        for second in [1, 301] {
            shown(&mut run, second);
        }
        idle(&run);
        let path = state_path(&run.path, 1);
        assert_eq!(path.exists(), there, "{step}");
        if there {
            assert_eq!(read(&path).file, 1);
        }
        let summary = run.log.finish();
        assert_eq!(summary.stop, None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Derivation: no frame is said to leave after the first, so file 2's turn at second 602 begins it
// with no state, 601 s after the first cutoff: more than two files' time, 10 minutes. At second 903
// that is 15. The file then due has its frame and its state, and the next cutoff takes the line off.
// REQ: OA-REG-156
#[test]
fn the_strip_says_the_state_is_old_until_one_is_written() {
    let dir = scratch("state-old");
    let mut run = taking(&dir);
    run.log.sync_beside_step();
    shown(&mut run, 1);
    for second in [301, 602, 603] {
        run.step(second);
    }
    assert_eq!(named(&dir, ".state"), 0);
    shown(&mut run, 903);
    idle(&run);
    assert_eq!(named(&dir, ".state"), 1);
    run.step(904);
    let summary = run.log.finish();
    assert_eq!(ages(&run.path), [10, 15, 0]);
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a session with a NAM peer has no state. It is asked at its first frame, writes none
// and counts no failure, and its strip never says that a state is old.
// REQ: OA-REG-156
#[test]
fn a_session_with_a_part_that_is_not_written_takes_no_state() {
    let dir = scratch("state-refused");
    let mut run = taking(&dir);
    run.log.sync_beside_step();
    let (local, far) = (oa_nam::Facility(*b"CZWG"), oa_nam::Facility(*b"KZMP"));
    let peer = LogInput::NamPeer(oa_nam::session::default_config(local, far));
    run.log.apply(&mut run.runtime, &peer);
    for second in [1, 301, 602, 1000] {
        shown(&mut run, second);
    }
    idle(&run);
    assert_eq!(run.log.states_for_test(), (true, 0, 0));
    assert_eq!(named(&dir, ".state"), 0);
    assert!(run.file(1).exists());
    let _ = run.log.finish();
    assert_eq!(ages(&run.path), [] as [i64; 0]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The states there are inside file 0 of the run, the newest first, by the second they are of.
fn inside(run: &Run) -> Vec<PathBuf> {
    between(&run.file(0))
        .into_iter()
        .map(|held| held.1)
        .collect()
}

/// A run that takes a state every 2 s of its session.
fn taking_between(dir: &Path) -> Run {
    let mut run = taking(dir);
    run.log.set_behind_after_for_test(u64::MAX);
    run.log.states_each_for_test(2);
    run
}

// Derivation: a state is taken every 2 s inside the first file. Only the newest two are there, each
// whole and of its place in the file; the state a file begins with stays.
// REQ: OA-REG-156
#[test]
fn only_the_newest_two_states_inside_a_file_are_kept() {
    let dir = scratch("state-between-kept");
    let mut run = taking_between(&dir);
    run.log.sync_beside_step();
    for second in 1..=9 {
        shown(&mut run, second);
        idle(&run);
    }
    let kept = inside(&run);
    assert_eq!(kept.len(), 2);
    let places = kept.iter().map(|path| read(path)).collect::<Vec<_>>();
    assert!(places[0].next_sequence > places[1].next_sequence);
    assert!(places.iter().all(|at| at.file == 0 && at.offset > 0));
    assert_eq!(run.log.states_for_test(), (true, 0, 0));
    for second in [301, 303, 305, 307] {
        shown(&mut run, second);
        idle(&run);
    }
    assert!(state_path(&run.path, 1).exists());
    let summary = run.log.finish();
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the log of an engine that has come to serve takes its first state at its first frame,
// without waiting out the interval, and the next one the interval later.
// REQ: OA-REG-156
#[test]
fn a_served_log_takes_its_first_state_at_its_first_frame() {
    let dir = scratch("state-between-first");
    let mut run = taking(&dir);
    run.log.sync_beside_step();
    run.log.states_between_files();
    for (second, there) in [(1, 1), (2, 1), (31, 2)] {
        shown(&mut run, second);
        idle(&run);
        assert_eq!(inside(&run).len(), there, "{second}");
    }
    let _ = run.log.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a folder is put where the oldest state was, which no removal of a file takes away. It
// is counted once, left, and the states after it are written and removed as before.
// REQ: OA-REG-156
#[test]
fn a_state_that_cannot_be_removed_is_counted_and_left() {
    let dir = scratch("state-unremoved");
    let mut run = taking_between(&dir);
    run.log.sync_beside_step();
    for second in 1..=5 {
        shown(&mut run, second);
        idle(&run);
    }
    let oldest = inside(&run).pop().unwrap();
    std::fs::remove_file(&oldest).unwrap();
    std::fs::create_dir(&oldest).unwrap();
    for second in 6..=11 {
        shown(&mut run, second);
        idle(&run);
    }
    assert_eq!(run.log.unremoved_for_test(), 1);
    assert!(oldest.is_dir());
    assert_eq!(inside(&run).len(), 3);
    let _ = run.log.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the write of the first state is stalled until the test lets it go. The cutoffs behind
// it are not held by it, the states due meanwhile are left out and counted, and the one stalled is
// written whole when let go.
// REQ: OA-REG-156
#[test]
fn a_state_due_while_one_is_being_written_is_left_out_and_counted() {
    let dir = scratch("state-between-stall");
    let mut run = taking_between(&dir);
    let stalled = crate::step_io::arm_held_after(&dir, "state-piece", 0);
    for second in 1..=9 {
        let began = Instant::now();
        shown(&mut run, second);
        assert!(began.elapsed() < Duration::from_secs(1), "{second}");
    }
    let (idle_now, skipped, failed) = run.log.states_for_test();
    assert!(
        !idle_now && skipped > 0 && failed == 0,
        "{skipped} {failed}"
    );
    stalled.release();
    idle(&run);
    assert_eq!(inside(&run).len(), 1);
    let summary = run.log.finish();
    assert_eq!((&summary.stop, summary.unlogged), (&None, 0));
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}
