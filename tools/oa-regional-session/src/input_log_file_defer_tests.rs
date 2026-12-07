//! A control redraw's digest taken after the frame is shown (`FileLog::defer_digests`): the log
//! and the evidence are the bytes the digest taken at once gives, in the same order, and a digest
//! that fails is a line, not a gap.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::{evidence_path, FileLog};
use crate::input_log::{Evidence, LogInput};
use crate::runtime::{
    regional_adaptation_sha256, regional_fail_held_digests, regional_held_digests,
    regional_take_held_digests, RegionalRuntime,
};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use oa_display::core::ctl_tools::{CtlCommand, CtlKind};

/// The bytes of a file the test's own run wrote, through the guarded open.
fn read_bytes(path: &std::path::Path) -> Vec<u8> {
    use std::io::Read;
    let mut bytes = Vec::new();
    oa_sealed::open(path)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

fn read_text(path: &std::path::Path) -> String {
    String::from_utf8(read_bytes(path)).unwrap()
}

enum Op {
    Input(LogInput),
    /// The frame is shown: the digests are taken here when deferring.
    Shown,
}

use Op::{Input, Shown};

fn step(load: &ScaleLoad, second: u32) -> Op {
    Input(LogInput::Step {
        batch: load.batch(second).unwrap(),
        stamp: crate::scale_recovery::second_stamp(second),
    })
}

fn console(text: &str) -> Op {
    Input(LogInput::Console(text.into()))
}

fn load() -> ScaleLoad {
    ScaleLoad::new(LoadSpec {
        seed: 11,
        aircraft: 200,
        variant: LoadVariant::Conus,
    })
}

fn started(name: &str) -> (std::path::PathBuf, RegionalRuntime, FileLog) {
    let dir = std::env::temp_dir().join(format!("oa-defer-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap();
    let log = FileLog::create(&dir.join("run.log"), regional_adaptation_sha256(&runtime)).unwrap();
    (dir, runtime, log)
}

/// The log and its evidence after the ops, with the digests taken at once or after the frame.
fn run(name: &str, deferring: bool, ops: &[Op]) -> (Vec<u8>, String) {
    let (dir, mut runtime, mut log) = started(name);
    if deferring {
        log.defer_digests(&mut runtime, true).unwrap();
    }
    for op in ops {
        match op {
            Input(input) => {
                log.apply(&mut runtime, input);
            }
            Shown => {
                assert_eq!(log.settle(&mut runtime), 0);
            }
        }
    }
    let summary = log.finish();
    assert!(summary.stop.is_none());
    let bytes = read_bytes(&dir.join("run.log"));
    let evidence = read_text(&evidence_path(&dir.join("run.log")));
    let _ = std::fs::remove_dir_all(&dir);
    (bytes, evidence)
}

fn plan(load: &ScaleLoad, shown: bool) -> Vec<Op> {
    let mut ops = vec![
        step(load, 1),
        Input(LogInput::CtlApply(CtlCommand::Trail(5))),
        console("A"),
    ];
    ops.extend(shown.then_some(Shown));
    ops.extend([console("B")]);
    ops.extend(shown.then_some(Shown));
    ops.extend([
        Input(LogInput::CtlApply(CtlCommand::Clear(CtlKind::All))),
        console("C"),
        // A third control input before the frame is shown: the two held are settled first.
        console("D"),
    ]);
    ops.extend(shown.then_some(Shown));
    ops.extend([
        step(load, 2),
        Input(LogInput::CtlApply(CtlCommand::Trail(3))),
        Input(LogInput::Deselect),
        // A step between two control inputs and their flip.
        step(load, 3),
        console("E"),
        // The last frame is shown in every plan: a log that closes with one waiting is another test.
        Shown,
    ]);
    ops
}

// Derivation: the digest of a frame is a function of its pixels, so the line is the same whenever
// it is taken, if what is hashed is the frame the redraw made. Each way the digest can wait is
// compared with taking it at once: after every frame, after none (a later input settles the
// ones held, and a third control input finds two held), and with a new input arriving between
// the redraw and the digest.
// REQ: OA-DSP-142
#[test]
fn the_log_and_evidence_of_a_run_are_the_same_bytes_with_the_digests_taken_after_the_frame() {
    let load = load();
    let (log_now, evidence_now) = run("now", false, &plan(&load, true));
    assert!(evidence_now.lines().count() >= 12, "{evidence_now}");
    let controls: Vec<&str> = evidence_now
        .lines()
        .filter(|l| l.contains("\tcontrol\t"))
        .collect();
    assert!(controls.len() >= 9, "{evidence_now}");
    // Every control line is a real digest, not zeros.
    assert!(controls.iter().all(|l| !l.ends_with(&"0".repeat(64))));
    let (log_after, evidence_after) = run("after", true, &plan(&load, true));
    assert_eq!(log_after, log_now);
    differ(&evidence_after, &evidence_now);
    let (log_late, evidence_late) = run("late", true, &plan(&load, false));
    assert_eq!(log_late, log_now);
    differ(&evidence_late, &evidence_now);
}

// The evidence line of a record that waits for its digest is written before the line of any later
// record: with one held, a refused input (it redraws nothing) and a step follow it in the file.
// REQ: OA-DSP-142
#[test]
fn a_line_that_waits_is_written_before_the_lines_of_later_records() {
    let load = load();
    let (dir, mut runtime, mut log) = started("order");
    log.defer_digests(&mut runtime, true).unwrap();
    log.apply(&mut runtime, &step(&load, 1).into_input());
    log.apply(&mut runtime, &console("A").into_input());
    assert_eq!(regional_held_digests(&runtime), 1);
    let path = evidence_path(&dir.join("run.log"));
    let lines = || {
        // The writer is buffered, so the lines of a record are seen once it is flushed.
        read_text(&path).lines().count()
    };
    let before = lines();
    // A refused input is applied while the frame waits; its own line comes after the held one.
    let refused = log.apply(&mut runtime, &LogInput::EnableMsaw { cutoff_ms: 0 });
    assert!(matches!(refused.evidence, Evidence::Refused(_)));
    assert_eq!(regional_held_digests(&runtime), 0);
    let summary = log.finish();
    assert!(summary.stop.is_none());
    let text = read_text(&path);
    let kinds: Vec<&str> = text
        .lines()
        .map(|l| l.split('\t').nth(1).unwrap())
        .collect();
    assert_eq!(&kinds[kinds.len() - 3..], ["frame", "control", "refused"]);
    assert!(text.lines().count() >= before + 2);
    let numbers: Vec<u64> = text
        .lines()
        .filter_map(|l| l.split('\t').next()?.parse().ok())
        .collect();
    assert!(numbers.windows(2).all(|w| w[0] + 1 == w[1]), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

// A digest that fails is the line the failure would have been had the digest been taken at once,
// in its place; one that is gone, or never taken before the log closed, is a line too.
// REQ: OA-DSP-142
#[test]
fn a_digest_that_fails_or_is_lost_is_written_as_a_refusal_in_its_place() {
    let load = load();
    // Failure.
    let (dir, mut runtime, mut log) = started("fail");
    log.defer_digests(&mut runtime, true).unwrap();
    log.apply(&mut runtime, &step(&load, 1).into_input());
    log.apply(&mut runtime, &console("A").into_input());
    log.apply(&mut runtime, &console("B").into_input());
    regional_fail_held_digests(&mut runtime, true);
    assert_eq!(log.settle(&mut runtime), 2);
    regional_fail_held_digests(&mut runtime, false);
    log.apply(&mut runtime, &console("C").into_input());
    assert_eq!(log.settle(&mut runtime), 0);
    // Lost: the held frame is taken from under the log.
    log.apply(&mut runtime, &console("D").into_input());
    let _ = regional_take_held_digests(&mut runtime);
    assert_eq!(log.settle(&mut runtime), 1);
    // Never taken: the log closes with one waiting.
    log.apply(&mut runtime, &console("E").into_input());
    let summary = log.finish();
    assert!(summary.stop.is_none());
    let text = read_text(&evidence_path(&dir.join("run.log")));
    let rows: Vec<Vec<&str>> = text.lines().map(|l| l.split('\t').collect()).collect();
    let tail: Vec<(&str, &str)> = rows[rows.len() - 5..]
        .iter()
        .map(|r| (r[1], r[2]))
        .collect();
    assert_eq!(tail[0], ("refused", "Render(Hash)"));
    assert_eq!(tail[1], ("refused", "Render(Hash)"));
    assert_eq!(tail[2].0, "control");
    assert_eq!(
        tail[3],
        ("refused", "the frame held for its digest is gone")
    );
    assert_eq!(
        tail[4],
        ("refused", "the log closed before the digest was taken")
    );
    let numbers: Vec<u64> = rows.iter().filter_map(|r| r[0].parse().ok()).collect();
    assert!(numbers.windows(2).all(|w| w[0] + 1 == w[1]), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

impl Op {
    fn into_input(self) -> LogInput {
        match self {
            Input(input) => input,
            Shown => panic!("not an input"),
        }
    }
}

/// The first line where two evidence files differ, or nothing.
fn differ(got: &str, want: &str) {
    for (g, w) in got.lines().zip(want.lines()) {
        assert_eq!(g, w);
    }
    assert_eq!(got.lines().count(), want.lines().count());
}

// Derivation: with the log full after two records, the third console redraw applies without a
// record (nothing waits for its line), and the evidence it returns is the digest of its frame,
// the same as the run that takes its digests at once returns, never the empty digest a held
// frame stands in with. The lines before it were written in order.
// REQ: OA-DSP-142
#[test]
fn an_input_the_log_cannot_take_returns_its_digest_and_leaves_nothing_waiting() {
    let load = load();
    let returned = |deferring: bool| {
        crate::input_log_file::set_thread_limits(Some((3, 1 << 32)));
        let (dir, mut runtime, mut log) = started(if deferring { "fulllater" } else { "fullonce" });
        crate::input_log_file::set_thread_limits(None);
        if deferring {
            log.defer_digests(&mut runtime, true).unwrap();
        }
        log.apply(&mut runtime, &step(&load, 1).into_input());
        log.apply(&mut runtime, &console("A").into_input());
        log.apply(&mut runtime, &console("B").into_input());
        // The log is full: this record is not made.
        let applied = log.apply(&mut runtime, &console("C").into_input());
        assert!(!log.last_deferred());
        assert_eq!(regional_held_digests(&runtime), 0);
        assert!(
            log.fill()[0].refused >= 1,
            "the input was applied without a record"
        );
        let digest = match applied.evidence {
            Evidence::Control(digest) => digest,
            other => panic!("{}", other.line()),
        };
        let summary = log.finish();
        assert!(summary.stop.is_some());
        let text = read_text(&evidence_path(&dir.join("run.log")));
        let _ = std::fs::remove_dir_all(&dir);
        (digest, text)
    };
    let (once, once_text) = returned(false);
    let (later, later_text) = returned(true);
    assert_ne!(later, [0u8; 32], "the empty digest of a held frame");
    assert_eq!(later, once);
    assert_eq!(later_text, once_text);
}
