//! The state a new file of a log begins with is written beside the session (OA-REG-156).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::tests::{replays_whole, runtime, scratch, Run};
use super::state_path;
use crate::input_log::{InputSide, LogInput};
use crate::input_log_file::{evidence_path, open_evidence};
use crate::input_log_set::NextHeader;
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
    // seal-allow: lists the test's own temp folder
    std::fs::read_dir(dir)
        .unwrap()
        .filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().contains(part)
        })
        .count()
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
// 601 that knows what came of file 1, which a slow disk may not have said by then: a cutoff a second
// goes on until it is there.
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
    wait_for("file 2", || {
        second += 1;
        timed(&mut run, second);
        run.file(2).exists()
    });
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
