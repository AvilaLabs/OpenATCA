//! The console's real loop with the files of its record that do not answer (OA-REG-116, OA-REG-097).
//! Each test runs the session's own loop actions with a real input log and the deferral the device
//! session logs, hangs a file (or all of them together) for good, and compares what the loop did
//! with the same actions on a healthy disk: the frames it made (their digests and the pixels of the
//! scope), what each step took, and what became of an entry that needs its record.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::close_tests::{close, Closing, FOREVER, LIMIT, SLACK};
use super::log_limit_tests::run_line;
use super::loop_tests::{console_rows, entry_line, pixels_now, runner_with};
use super::*;
use crate::step_io::arm_stall;
use std::time::Duration;

/// Which path a stall's scope is.
#[derive(Clone, Copy)]
enum Scope {
    Output,
    Log,
    Evidence,
}

/// The files of the record, by the name the close gives them, the scope of the stall and its label.
/// The preferences are written at sign-out only, which these actions do not make; the test of
/// them is in `archive_tests`.
const FILES: &[(&str, Scope, &str)] = &[
    ("frame files", Scope::Output, "archive-frame"),
    ("frames log", Scope::Output, "archive-frames-log"),
    ("operator journal log", Scope::Output, "archive-journal"),
    ("entry chain", Scope::Output, "audit-write"),
    ("input log sync", Scope::Log, "input-log-sync"),
    ("input log write", Scope::Log, "input-log-write"),
    ("evidence", Scope::Evidence, "evidence-write"),
];

/// The cutoffs not on disk past which the strip says the log is behind in these runs.
const THOUSAND_BEHIND: u64 = 1_000;

/// The time the display's report says it took, in every run: a millisecond.
const REPORT_TOOK_NS: i64 = 1_000_000;

/// The files only the archive writer calls: with one of them hung the entry's record is as on a
/// healthy disk.
const ARCHIVE_FILES: [&str; 3] = ["frame files", "frames log", "operator journal log"];

/// The file the log writer writes after the entry's record is down: with it hung the log writer is
/// given up at its limit, and the entry is recorded all the same.
const EVIDENCE: &str = "evidence";

/// How long an entry waits for its record in the runs whose record cannot be written. Where it can
/// be, the entry has the engine's own limit: a disk that other tests sync to may take longer than
/// this for one record.
const ENTRY_LIMIT: Duration = Duration::from_millis(600);

/// The frames steps made before the entry.
const FRAMES: usize = 8;

/// The cutoffs [`runner_with`] makes, which are on disk before a file is hung. On a slow disk the
/// hang could catch the first of them, and the log then had one more waiting than its bound: it
/// stopped before the entry's time was up. The entry of a stopped log stands on its record on the
/// entry chain and is accepted, which is right and not the case meant here.
const SETUP_CUTOFFS: u64 = 2;

/// Whether an entry's record does not need `file`.
fn behind_the_record(file: &str) -> bool {
    file == EVIDENCE || ARCHIVE_FILES.contains(&file)
}

/// What a run did.
struct Run {
    /// The digest rows of the frames and the digest of the scope's pixels after each step.
    frames: Vec<String>,
    /// What each step took.
    steps: Vec<Duration>,
    /// The console's last row once the entry settled or its time was well past, and how long it
    /// took from the step that carried it.
    entry: String,
    entry_took: Duration,
    /// What the close took and said.
    close_took: Duration,
    close_result: Result<(), String>,
    complete: bool,
    manifest: String,
}

fn arm(runner_log: &Path, output: &Path, (_, scope, label): (&str, Scope, &'static str)) {
    match scope {
        Scope::Output => arm_stall(output, label, FOREVER),
        Scope::Log => arm_stall(runner_log, label, FOREVER),
        Scope::Evidence => arm_stall(
            &crate::input_log_file::evidence_path(runner_log),
            label,
            FOREVER,
        ),
    }
}

fn run(name: &str, hung: &[(&str, Scope, &'static str)]) -> Run {
    let log = std::env::temp_dir().join(format!("oa-hung-{name}-{}.oalog", std::process::id()));
    let (mut runner, output) = runner_with(name, &log, 40, true);
    runner.close_limit = LIMIT;
    // What the load of the machine changes in a frame is held still, so that a run of the same
    // actions makes the same frames whenever it is made: the time the display's report took (the
    // clock's, in the report) is given, and the strip that says the input log is behind is raised
    // only past a count of cutoffs these runs do not reach (they make nine), however slow the disk
    // is: a file hung is not "the log is behind" and the strip is not what the test compares.
    runner.report_latency_ns = Some(REPORT_TOOK_NS);
    runner
        .log
        .as_mut()
        .unwrap()
        .set_behind_after_for_test(THOUSAND_BEHIND);
    let log_file = runner.log.as_mut().unwrap();
    if hung.iter().any(|file| !ARCHIVE_FILES.contains(&file.0)) {
        log_file.set_writer_limit_for_test(Duration::from_millis(300));
    }
    if hung.iter().any(|file| !behind_the_record(file.0)) {
        log_file.set_entry_limit_for_test(ENTRY_LIMIT);
    }
    let began = Instant::now();
    while runner.log.as_ref().unwrap().durable_cutoffs_for_test() < SETUP_CUTOFFS {
        assert!(began.elapsed() < LIMIT, "{name}: the setup is on disk");
        std::thread::sleep(Duration::from_millis(1));
    }
    for file in hung {
        arm(&log, &output, *file);
    }
    let mut frames = Vec::new();
    let mut steps = Vec::new();
    for _ in 0..FRAMES {
        let began = Instant::now();
        run_line(&mut runner, "NEXT");
        steps.push(began.elapsed());
        frames.push(oa_sha256::to_hex(&oa_sha256::sha256(&pixels_now(&runner))));
    }
    let overlay: Vec<String> = String::from_utf8_lossy(operator_journal_bytes(&runner.journal))
        .lines()
        .filter(|row| row.starts_with("OVERLAY\tFRAME\t"))
        .map(str::to_owned)
        .collect();
    frames.extend(overlay);
    // An entry that needs its record, then the loop's own passes until it settles.
    run_line(&mut runner, "SELECT ABC101");
    run_line(&mut runner, entry_line(0));
    let began = Instant::now();
    run_line(&mut runner, "NEXT");
    // The row is the answer; the record of a refused entry may still be on its way to the disk, so
    // the engine keeps the entry's slot until it is, and "nothing waits" is not the question.
    let settled = |runner: &SessionRunner| {
        console_rows(runner)
            .last()
            .is_some_and(|row| row.contains("ACCEPTED") || row.contains("REFUSED"))
    };
    while !settled(&runner) && began.elapsed() < ENTRY_LIMIT + SLACK * 2 {
        runner.wait_pass().unwrap();
    }
    let entry_took = began.elapsed();
    let entry = console_rows(&runner).last().cloned().unwrap_or_default();
    // Whatever hangs, ACCEPTED is shown only with the entry's record on the chain.
    let recorded = oa_sealed::read(output.join(ENTRY_AUDIT_FILE))
        .is_ok_and(|chain| String::from_utf8_lossy(&chain).contains("result\tACCEPTED"));
    assert!(recorded || !entry.contains("ACCEPTED"), "{name}: {entry}");
    let ended = close(Closing {
        runner,
        output,
        log,
    });
    let run = Run {
        frames,
        steps,
        entry,
        entry_took,
        close_took: ended.took,
        close_result: ended.result.clone(),
        complete: ended.complete(),
        manifest: ended.manifest().unwrap_or_default(),
    };
    assert!(
        ended.took <= LIMIT + SLACK * 3,
        "{name}: the close took {:?}",
        ended.took
    );
    let _ = fs::remove_dir_all(&ended.output);
    run
}

fn longest(times: &[Duration]) -> Duration {
    times.iter().copied().max().unwrap()
}

/// What a step on a hung file may take beyond the healthy run's: the loop makes no call on the
/// disk, so the two differ by the noise of a loaded machine. A loop held by a file is held for
/// seconds at the least (a limit of the disk's is ten), so a second of slack does not hide one.
fn within_noise(hung: Duration, healthy: Duration) -> bool {
    hung <= healthy * 3 + Duration::from_secs(1)
}

fn assert_like_the_healthy_run(healthy: &Run, hung: &Run, what: &str) {
    assert_eq!(hung.frames.len(), healthy.frames.len(), "{what}");
    // Every frame, once: the digest of each frame (which holds its alerts and its strip) and the
    // pixels of the scope after it.
    assert_eq!(
        hung.frames, healthy.frames,
        "{what}: the frames (their alerts and picture) are the healthy run's"
    );
    assert!(
        within_noise(longest(&hung.steps), longest(&healthy.steps)),
        "{what}: healthy {:?}, hung {:?}",
        healthy.steps,
        hung.steps
    );
}

// Derivation: the healthy run is the comparison. With each file of the record hung for good, in
// turn, the loop makes the same frames (the digest of each frame, which holds the alerts as the
// frame has them, and the scope's pixels after it), each step takes what the healthy one took, an
// entry that needs its record is accepted when only a file behind the archive writer hangs and is
// refused within its limit when a file of its record does, and the close ends within its limit and
// says the record incomplete.
// REQ: OA-REG-116
#[test]
fn each_file_of_the_record_hung_in_turn_leaves_the_frames_and_the_steps_as_the_healthy_run_made_them(
) {
    let healthy = run("healthy", &[]);
    assert!(healthy.entry.contains("ACCEPTED"), "{}", healthy.entry);
    assert_eq!(healthy.close_result, Ok(()));
    for file in FILES {
        let hung = run(&file.0.replace(' ', "-"), &[*file]);
        assert_like_the_healthy_run(&healthy, &hung, file.0);
        // The entry's record is a record of the chain and the log's sync: the files the archive
        // writer holds and the evidence (a line the log writer writes after the record is down) do
        // not take part in it.
        if behind_the_record(file.0) {
            assert!(
                hung.entry.contains("ACCEPTED"),
                "{}: {}",
                file.0,
                hung.entry
            );
        } else {
            assert!(
                hung.entry.contains("REFUSED") || hung.entry.contains("RECORDING"),
                "{}: {}",
                file.0,
                hung.entry
            );
            assert!(
                !hung.entry.contains("ACCEPTED"),
                "{}: a command that was not recorded is not accepted: {}",
                file.0,
                hung.entry
            );
            assert!(
                hung.entry_took <= ENTRY_LIMIT + SLACK * 2,
                "{}: the entry settled in {:?}",
                file.0,
                hung.entry_took
            );
        }
        assert!(hung.close_took <= LIMIT + SLACK * 3, "{}", file.0);
    }
}

// Derivation: every file of the record hung at once. The frames are still the healthy run's, the
// steps take what the healthy ones took, the entry is not accepted and is settled within its
// limit, and the close ends within its limit, names what did not answer and writes no completion
// marker.
// REQ: OA-REG-116
#[test]
fn every_file_of_the_record_hung_together_leaves_the_frames_and_the_steps_as_the_healthy_run_made_them(
) {
    let healthy = run("healthy-all", &[]);
    let hung = run("all", FILES);
    assert_like_the_healthy_run(&healthy, &hung, "all files");
    assert!(!hung.entry.contains("ACCEPTED"), "{}", hung.entry);
    assert!(
        hung.entry_took <= ENTRY_LIMIT + SLACK * 2,
        "the entry settled in {:?}",
        hung.entry_took
    );
    assert!(hung.close_took <= LIMIT + SLACK * 3);
    let error = hung.close_result.clone().unwrap_err();
    assert!(error.contains("REPORT TO TECHNICIAN"), "{error}");
    assert!(!hung.complete);
    assert!(
        hung.manifest.contains("close_incomplete\t"),
        "{}",
        hung.manifest
    );
}
