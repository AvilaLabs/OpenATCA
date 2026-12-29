//! The operated session's loop with the entries deferred (OA-REG-116): through the real
//! `SessionRunner` with a real input log, a command entered on the console is accepted when its
//! record is on the chain and its flush is durable, the loop waits on the writers' ring and the
//! nearest deadline and never sleeps, and the log replays. The device read of the live loop is
//! stood in for by [`SessionRunner::wait_pass`], which is the loop's pass without the device.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::begin::console_log;
use super::log_limit_tests::run_line;
use super::*;
use crate::runtime::regional_pending_entries;
use std::time::Duration;

#[path = "operator_crowded_tests.rs"]
mod crowded_tests;

impl SessionRunner {
    /// The loop's pass without the input device: what it does at the top of a pass, the wait on
    /// the writers' ring bounded as the device read is, and what it does when woken.
    pub(super) fn wait_pass(&mut self) -> Result<(), String> {
        self.service()?;
        let wait = self.wait_ms(IDLE_PASS_WAIT_MS);
        if let Some(wake) = self.wake() {
            wake.wait(Duration::from_millis(u64::from(wait)));
        }
        self.service()
    }
}

/// The synthetic session's first two seconds, then a position report for each aircraft every
/// second up to `seconds`, so the console has frames to go through.
pub(super) fn long_recording(seconds: u64) -> String {
    let source = String::from_utf8(
        oa_sealed::read(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap(),
    )
    .unwrap();
    let mut text: String = source
        .lines()
        .filter(|line| !line.contains("\tCOMMAND\t"))
        .filter(|line| {
            line.split('\t')
                .nth(1)
                .and_then(|ns| ns.parse::<u64>().ok())
                .is_none_or(|ns| ns <= 2_000_000_000)
        })
        .map(|line| format!("{line}\n"))
        .collect();
    for t in 3..=seconds {
        let ns = t * 1_000_000_000;
        let a = -870_000_000 + 12_000 * (i64::try_from(t).unwrap() - 1);
        let b = -869_900_000 - 12_000 * (i64::try_from(t).unwrap() - 1);
        let seq = 100 + 2 * t;
        text.push_str(&format!(
            "v1\t{ns}\t{ns}\t{seq}\tSURVEILLANCE\t00000000000000000000000000000001\tABC101\tZAU1\tPOS\t410000000\t{a}\t10000\t100000\t0\t0\tCALLSIGN\tABC101\n"
        ));
        text.push_str(&format!(
            "v1\t{ns}\t{ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000002\tABC102\tZAU1\tPOS\t410000000\t{b}\t10000\t-100000\t0\t0\n",
            seq + 1
        ));
    }
    text
}

/// A runner on a real log with the writer thread, advanced to the first frame, entries deferred
/// when `defer`. The setting is a logged input, as the engine's own will be.
pub(super) fn runner_with(
    name: &str,
    log: &Path,
    seconds: u64,
    defer: bool,
) -> (SessionRunner, PathBuf) {
    let output = std::env::temp_dir().join(format!("oa-loop-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let _ = fs::remove_file(log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(log));
    let batches = parse_recording(long_recording(seconds).as_bytes()).unwrap();
    let (mut runner, _, _) = init_runner(
        &output,
        &crate::cli::ModelSource::Synthetic,
        batches,
        Some(log),
    )
    .unwrap();
    runner
        .log
        .as_mut()
        .unwrap()
        .set_pacing(crate::durable_sync::Pacing::Unpaced);
    // The frames of two runs are compared, whatever the load of the machine was in each.
    runner.frame_time_ns = Some(1_000_000);
    for line in ["NEXT", "NEXT"] {
        run_line(&mut runner, line);
    }
    run_line(&mut runner, "SELECT ABC101");
    run_line(&mut runner, "ACTOR 1");
    // The row of ACTOR says RECORDING until its record is on the disk; a test starts after that,
    // so the row and the picture it is in are the same however slow the disk was.
    let began = Instant::now();
    while !runner.recording.is_empty() {
        assert!(began.elapsed() < Duration::from_secs(10), "{name}: ACTOR");
        runner.poll_recordings().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    if defer {
        runner.input(&LogInput::DeferEntries).unwrap();
    }
    (runner, output)
}

// Derivation: the session with a person at it (the device session, which is the one that defers its
// entries) puts the picture first; the script does not. A log that syncs beside the step has no
// writer to leave the disk to: a person's session is refused on one, with who is told, and a
// script goes on with it.
// REQ: OA-REG-115
#[test]
fn a_session_with_a_person_at_it_puts_the_picture_first_and_a_script_waits_for_the_disk() {
    use crate::durable_sync::Pacing;
    let dir = std::env::temp_dir().join(format!("oa-loop-side-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for (person, side) in [(true, Pacing::Paced), (false, Pacing::Unpaced)] {
        let log = console_log(&dir.join(format!("{person}.log")), [0; 32], person).unwrap();
        assert_eq!(log.pacing(), Some(side), "a person at it: {person}");
        let _ = log.finish();
    }
    let mut beside = FileLog::create(&dir.join("beside.log"), [0; 32]).unwrap();
    beside.sync_beside_step();
    let refused = drive_log(&mut beside, true).unwrap_err();
    assert!(refused.contains("REPORT TO TECHNICIAN"), "{refused}");
    assert_eq!(drive_log(&mut beside, false), Ok(()));
    let _ = beside.finish();
    let _ = fs::remove_dir_all(&dir);
}

/// The line of the entry made at step `i`: a pointout request and its cancellation in turn, both
/// entries the audit records.
pub(super) fn entry_line(i: usize) -> &'static str {
    if i % 2 == 0 {
        "PO_REQUEST 2"
    } else {
        "PO_CANCEL 2"
    }
}

/// Whether nothing waits for a record: no entry, no row shown as recording.
pub(super) fn nothing_waits(runner: &SessionRunner) -> bool {
    runner.recording.is_empty()
        && !runner
            .log
            .as_ref()
            .unwrap()
            .entries_waiting(&runner.runtime)
}

/// For `n` entries on one runner: the milliseconds the NEXT that carries an entry took (the
/// step, with the entry admitted), the milliseconds after it until the entry is shown as accepted,
/// and the two together; each sorted. With `entry` false the NEXT carries none: the step alone.
fn entry_times(name: &str, defer: bool, entry: bool, n: usize) -> [Vec<f64>; 3] {
    let log = std::env::temp_dir().join(format!("oa-loop-{name}-{}.oalog", std::process::id()));
    let (mut runner, output) = runner_with(name, &log, 8 + 2 * n as u64, defer);
    let (mut steps, mut waits, mut totals) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..n {
        if entry {
            run_line(&mut runner, "SELECT ABC101");
            run_line(&mut runner, entry_line(i));
        }
        let began = Instant::now();
        run_line(&mut runner, "NEXT");
        let stepped = Instant::now();
        while !nothing_waits(&runner) && began.elapsed() < Duration::from_secs(5) {
            runner.wait_pass().unwrap();
        }
        let ended = Instant::now();
        steps.push(stepped.duration_since(began).as_secs_f64() * 1e3);
        waits.push(ended.duration_since(stepped).as_secs_f64() * 1e3);
        totals.push(ended.duration_since(began).as_secs_f64() * 1e3);
    }
    runner.finish_log().unwrap();
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(output);
    let mut all = [totals, steps, waits];
    for each in &mut all {
        each.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
    }
    all
}

/// Milliseconds of `n` appends to a file in the temp directory, each followed by a sync: what the
/// disk the runs above wrote to takes for one durable record.
fn sync_times(n: usize) -> Vec<f64> {
    use std::io::Write as _;
    let path = std::env::temp_dir().join(format!("oa-loop-sync-{}", std::process::id()));
    let mut file = fs::File::create(&path).unwrap();
    let mut times = Vec::new();
    for _ in 0..n {
        let began = Instant::now();
        file.write_all(&[7u8; 512]).unwrap();
        file.sync_all().unwrap();
        times.push(began.elapsed().as_secs_f64() * 1e3);
    }
    let _ = fs::remove_file(&path);
    times.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
    times
}

/// The median, over `n` NEXT steps on one runner, of the time each stage of the step took
/// (milliseconds) and of the whole NEXT, with an entry in each when `entry`.
fn stage_medians(
    name: &str,
    defer: bool,
    entry: bool,
    n: usize,
) -> ([f64; crate::stage_clock::STAGE_COUNT], f64) {
    let log = std::env::temp_dir().join(format!("oa-loop-{name}-{}.oalog", std::process::id()));
    let (mut runner, output) = runner_with(name, &log, 8 + 2 * n as u64, defer);
    crate::stage_clock::set_enabled(true);
    let mut per_stage = vec![Vec::new(); crate::stage_clock::STAGE_COUNT];
    let mut totals = Vec::new();
    for i in 0..n {
        if entry {
            run_line(&mut runner, "SELECT ABC101");
            run_line(&mut runner, entry_line(i));
        }
        crate::stage_clock::begin_step();
        let began = Instant::now();
        run_line(&mut runner, "NEXT");
        totals.push(began.elapsed().as_secs_f64() * 1e3);
        for (at, ns) in crate::stage_clock::take().iter().enumerate() {
            per_stage[at].push(*ns as f64 / 1e6);
        }
        while !nothing_waits(&runner) {
            runner.wait_pass().unwrap();
        }
    }
    crate::stage_clock::set_enabled(false);
    runner.finish_log().unwrap();
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(output);
    let median = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
        v[v.len() / 2]
    };
    let mut out = [0.0; crate::stage_clock::STAGE_COUNT];
    for (slot, v) in out.iter_mut().zip(per_stage.iter_mut()) {
        *slot = median(v);
    }
    (out, median(&mut totals))
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let at = ((sorted.len() as f64 * p).ceil() as usize).clamp(1, sorted.len());
    sorted[at - 1]
}

// Entries made on the console with the deferral on are admitted, recorded on the chain by the
// writer, taken by a flush, and applied, by the loop's own passes and nothing else; every one is
// accepted, the chain holds the start and one record each, and the log replays to the evidence the
// run wrote.
// REQ: OA-REG-116
#[test]
fn entries_made_on_the_console_are_accepted_by_the_loop_and_the_log_replays() {
    let log = std::env::temp_dir().join(format!("oa-loop-run-{}.oalog", std::process::id()));
    let (mut runner, output) = runner_with("run", &log, 20, true);
    assert!(
        regional_pending_entries(&runner.runtime).is_some(),
        "the deferral is on"
    );
    let mut applied = 0;
    for i in 0..6 {
        run_line(&mut runner, "SELECT ABC101");
        run_line(&mut runner, entry_line(i));
        run_line(&mut runner, "NEXT");
        let began = Instant::now();
        while !nothing_waits(&runner) {
            assert!(
                began.elapsed() < Duration::from_secs(10),
                "entry {i} waited"
            );
            runner.wait_pass().unwrap();
        }
        applied += 1;
    }
    assert_eq!(applied, 6);
    let chain = output.join(ENTRY_AUDIT_FILE);
    let checkpoint = crate::runtime::regional_entry_checkpoint(&runner.runtime).unwrap();
    let mut records = 0;
    oa_audit_log::shell::read_records(&chain, checkpoint, &mut |_| records += 1).unwrap();
    assert_eq!(
        records, 8,
        "the start, the position selected and one record for each entry"
    );
    runner.finish_log().unwrap();
    let evidence = crate::input_log_file::evidence_path(&log);
    let replayed = replay_input_log_with_files(
        &log,
        &crate::cli::ModelSource::Synthetic,
        Some(&evidence),
        None,
        &ConsoleFiles::default(),
    )
    .unwrap();
    assert!(
        replayed.starts_with("replay matches live evidence"),
        "{replayed}"
    );
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(&evidence);
    let _ = fs::remove_dir_all(output);
}

/// The expired takes of a log, in order: `queued` through the outbox, or `appended` beside it.
fn logged_expired_takes(inputs: &[LogInput]) -> Vec<&'static str> {
    use crate::input_log_audit::AuditInput;
    let expired = |entry: &EntryLog| entry.result == EntryLogResult::Expired;
    inputs
        .iter()
        .filter_map(|input| match input {
            LogInput::Audit(AuditInput::QueueEntry(entry)) if expired(entry) => Some("queued"),
            LogInput::RecordEntry(entry) if expired(entry) => Some("appended"),
            _ => None,
        })
        .collect()
}

// Derivation: a take waits 5 s for its ENTER, so one at 5 s finds it expired. The console
// waits for no record there, so with the entries deferred the record goes through the outbox, as an
// input of its own; appended beside the outbox it would be refused and the take not recorded. The
// offer, the expired take and the request after it are on the chain behind the start, in that order.
// REQ: OA-REG-116, OA-AUDIT-018
#[test]
fn a_take_left_to_expire_with_deferral_on_is_queued_recorded_and_replayed() {
    let log = std::env::temp_dir().join(format!("oa-loop-expired-{}.oalog", std::process::id()));
    let (mut runner, output) = runner_with("expired", &log, 20, true);
    let mut at = |second: u64, line: &str| {
        let stamp = ClockStamp {
            wall_ms: 1_000,
            monotonic_ns: second * 1_000_000_000,
        };
        let action = parse_action(line).unwrap();
        assert!(!runner.action(action, stamp).unwrap(), "{line}");
        let began = Instant::now();
        while !nothing_waits(&runner) {
            assert!(began.elapsed() < Duration::from_secs(20), "{line} waited");
            runner.wait_pass().unwrap();
        }
    };
    for (second, line) in [
        (0, "HO_OFFER 2"),
        (0, "NEXT"),
        (0, "SELECT ABC101"),
        (0, "ACTOR 2"),
        (10, "HO_TAKE 2"),
        (15, "ENTER"),
        (15, "NEXT"),
        (16, "SELECT ABC101"),
        (16, "ACTOR 1"),
        (16, "PO_REQUEST 2"),
        (16, "NEXT"),
    ] {
        at(second, line);
    }
    let expired = journal_rows(&runner, "TAKE_EXPIRED");
    assert_eq!(expired, ["queued"], "the console says its record waits");
    let chain = output.join(ENTRY_AUDIT_FILE);
    let checkpoint = crate::runtime::regional_entry_checkpoint(&runner.runtime).unwrap();
    let mut results = Vec::new();
    oa_audit_log::shell::read_records(&chain, checkpoint, &mut |record| {
        let details = &record.event.details[..usize::from(record.event.details_len)];
        results.push(String::from_utf8_lossy(details).contains("EXPIRED"));
    })
    .unwrap();
    assert_eq!(
        results,
        [false, false, false, false, true, false, false],
        "start, ACTOR 1, offer, ACTOR 2, expired take, ACTOR 1, request"
    );
    runner.finish_log().unwrap();
    assert_eq!(
        logged_expired_takes(&logged_inputs(&runner, &log)),
        ["queued"]
    );
    let evidence = crate::input_log_file::evidence_path(&log);
    let replayed = replay_input_log_with_files(
        &log,
        &crate::cli::ModelSource::Synthetic,
        Some(&evidence),
        None,
        &ConsoleFiles::default(),
    )
    .unwrap();
    assert!(
        replayed.starts_with("replay matches live evidence"),
        "{replayed}"
    );
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(&evidence);
    let _ = fs::remove_dir_all(output);
}

// Every ring is lost: the loop still gets there, by the bound its wait always has (the idle pass,
// or the entry's deadline when that is nearer), and the entries are accepted.
// REQ: OA-REG-116
#[test]
fn a_loop_whose_wake_is_never_rung_still_accepts_every_entry() {
    let log = std::env::temp_dir().join(format!("oa-loop-mute-{}.oalog", std::process::id()));
    let (mut runner, output) = runner_with("mute", &log, 20, true);
    runner.log.as_ref().unwrap().wake().mute();
    for i in 0..3 {
        run_line(&mut runner, "SELECT ABC101");
        run_line(&mut runner, entry_line(i));
        run_line(&mut runner, "NEXT");
        let began = Instant::now();
        while !nothing_waits(&runner) {
            assert!(
                began.elapsed() < Duration::from_secs(10),
                "entry {i} waited"
            );
            runner.wait_pass().unwrap();
        }
    }
    runner.finish_log().unwrap();
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(output);
}

/// The console rows the journal holds, oldest first.
pub(super) fn console_rows(runner: &SessionRunner) -> Vec<String> {
    String::from_utf8_lossy(operator_journal_bytes(&runner.journal))
        .lines()
        .filter(|row| row.starts_with("CONSOLE\t"))
        .map(str::to_owned)
        .collect()
}

/// The scope's pixels as the console would present them now.
pub(super) fn pixels_now(runner: &SessionRunner) -> Vec<u8> {
    crate::runtime::regional_pixels(&runner.runtime)
        .unwrap()
        .to_vec()
}

/// The console entries the last frame published to the interface: state and text.
fn published_states(runner: &SessionRunner) -> Vec<(u8, String)> {
    runner
        .runtime
        .presentation_frame()
        .unwrap()
        .entries
        .iter()
        .filter(|e| e.channel == oa_display_interface::ENTRY_CHANNEL_CONSOLE)
        .map(|e| (e.state, e.text.as_str().to_owned()))
        .collect()
}

/// Runs the loop's passes until nothing waits and every entry's row is shown, with no key and no
/// step of the recording.
fn settle_by_the_loop(runner: &mut SessionRunner) {
    let steps = runner.next_batch;
    let began = Instant::now();
    while !nothing_waits(runner) || !runner.waiting_entries.is_empty() {
        assert!(began.elapsed() < Duration::from_secs(10), "an entry waited");
        runner.wait_pass().unwrap();
    }
    assert_eq!(
        runner.next_batch, steps,
        "no step of the recording was made"
    );
}

// The controller presses nothing after the entry: the loop's own passes settle it and the console
// row, which the scope presents, changes from "recording" to the row the entry came to, with no
// step of the recording. An accepted entry reads as accepted and one refused at its time (its
// record did not land in it) as refused. A display on the interface is told at the next frame
// (the entries of the console are published with a frame), which the last step of this test makes.
// REQ: OA-REG-116
#[test]
fn an_entry_settled_by_the_loop_alone_is_shown_as_accepted_or_refused_without_a_key() {
    let log = std::env::temp_dir().join(format!("oa-loop-shown-{}.oalog", std::process::id()));
    let (mut runner, output) = runner_with("shown", &log, 20, true);
    run_line(&mut runner, "SELECT ABC101");
    let held = hold_records(&output);
    run_line(&mut runner, "PO_REQUEST 2");
    run_line(&mut runner, "NEXT");
    let recording = pixels_now(&runner);
    held.release();
    settle_by_the_loop(&mut runner);
    let rows = console_rows(&runner);
    let last = rows.last().unwrap();
    assert!(
        last.contains("PO -> SECTOR2 ACCEPTED") && !last.contains("RECORDING"),
        "{last}"
    );
    assert_ne!(
        pixels_now(&runner),
        recording,
        "the scope shows the new row"
    );
    // Refused: the entry's time is up before its record lands.
    let held = hold_records(&output);
    runner
        .log
        .as_mut()
        .unwrap()
        .set_entry_limit_for_test(Duration::ZERO);
    run_line(&mut runner, "SELECT ABC101");
    run_line(&mut runner, "PO_CANCEL 2");
    run_line(&mut runner, "NEXT");
    // That frame published the accepted one.
    assert!(
        published_states(&runner).iter().any(|(state, text)| *state
            == oa_display_interface::ENTRY_ACCEPTED
            && text.contains("PO -> SECTOR2 ACCEPTED")),
        "{:?}",
        published_states(&runner)
    );
    let began = Instant::now();
    while !regional_pending_entries(&runner.runtime)
        .unwrap()
        .is_empty()
    {
        assert!(began.elapsed() < Duration::from_secs(10), "not refused");
        runner.wait_pass().unwrap();
    }
    held.release();
    settle_by_the_loop(&mut runner);
    let rows = console_rows(&runner);
    let last = rows.last().unwrap();
    assert!(
        last.contains("REFUSED") && !last.contains("RECORDING"),
        "{last}"
    );
    // The next frame publishes the refused one to a display on the interface.
    run_line(&mut runner, "NEXT");
    assert!(published_states(&runner)
        .iter()
        .any(|(state, _)| *state == oa_display_interface::ENTRY_REFUSED));
    runner.finish_log().unwrap();
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(output);
}

/// Run by hand: `cargo test --release -p oa-regional-session --lib -- --ignored --nocapture
/// operator_loop_entry_times`. Prints, in the operated session's loop, the time from the NEXT that
/// carries an entry to the entry shown as accepted, with the deferral off (today) and on, idle
/// and with sixteen busy threads.
#[test]
#[ignore = "a measurement, run by hand"]
fn operator_loop_entry_times() {
    use std::sync::atomic::{AtomicBool, Ordering};
    for spinners in [0usize, 16] {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let threads: Vec<_> = (0..spinners)
            .map(|_| {
                let stop = std::sync::Arc::clone(&stop);
                std::thread::spawn(move || {
                    let mut x = 1u64;
                    while !stop.load(Ordering::Relaxed) {
                        x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                        std::hint::black_box(x);
                    }
                })
            })
            .collect();
        let syncs = sync_times(60);
        eprintln!(
            "{spinners:>2} spinners  one durable append: p50 {:.2} ms  p99 {:.2} ms",
            percentile(&syncs, 0.50),
            percentile(&syncs, 0.99)
        );
        for (name, defer, entry) in [
            ("no entry", false, false),
            ("today", false, true),
            ("deferred", true, true),
        ] {
            let [total, step, wait] =
                entry_times(&format!("m{spinners}{defer}{entry}"), defer, entry, 60);
            for (what, times) in [("total", &total), ("step", &step), ("wait", &wait)] {
                eprintln!(
                    "{spinners:>2} spinners {name:>9} {what:>5}: p50 {:.2} ms  p99 {:.2} ms  worst {:.2} ms",
                    percentile(times, 0.50),
                    percentile(times, 0.99),
                    times[times.len() - 1]
                );
            }
        }
        stop.store(true, Ordering::Relaxed);
        for thread in threads {
            let _ = thread.join();
        }
    }
}

/// Run by hand: `cargo test -p oa-regional-session --lib -- --ignored --nocapture
/// where_the_step_with_an_entry_spends_its_time`. Prints, at idle, the stages of a NEXT that
/// carries an entry (the deferral on) against one that carries none: where the extra goes.
#[test]
#[ignore = "a measurement, run by hand"]
fn where_the_step_with_an_entry_spends_its_time() {
    let (none, none_total) = stage_medians("w-none", false, false, 40);
    let (deferred, deferred_total) = stage_medians("w-defer", true, true, 40);
    let (today, today_total) = stage_medians("w-today", false, true, 40);
    eprintln!(
        "NEXT total p50: no entry {none_total:.2} ms, deferred entry {deferred_total:.2} ms, today's entry {today_total:.2} ms"
    );
    for (at, name) in crate::stage_clock::STAGE_NAMES.iter().enumerate() {
        let (a, b, c) = (none[at], deferred[at], today[at]);
        if (b - a).abs() > 0.2 || (c - a).abs() > 0.2 {
            eprintln!("  {name:>28}: none {a:.2}  deferred {b:.2}  today {c:.2}");
        }
    }
}

// ---- sign-in at the console with the entries deferred ----

/// A runner on a real log with the writer thread, the controllers ALPHA, BRAVO and CHARLIE, the
/// two units as positions of their own sectors, and the preferences file at `prefs`; two frames
/// stepped and the entries deferred.
pub(super) fn signin_runner(name: &str, prefs: &Path) -> (SessionRunner, PathBuf, PathBuf) {
    let log = std::env::temp_dir().join(format!("oa-loop-{name}-{}.oalog", std::process::id()));
    let output = std::env::temp_dir().join(format!("oa-loop-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let registry = std::env::temp_dir().join(format!("oa-loop-{name}-reg-{}", std::process::id()));
    fs::write(
        &registry,
        "controller ALPHA\ncontroller BRAVO\ncontroller CHARLIE\n",
    )
    .unwrap();
    let setup = load_signin(&ConsoleFiles {
        controllers: Some(&registry),
        preferences: Some(prefs),
        ..ConsoleFiles::default()
    })
    .unwrap()
    .unwrap();
    let sectors = crate::sectors::parse_config(
        b"sector SECTOR1\nsector SECTOR2\nposition SECTOR1\nposition SECTOR2\n\
          assign SECTOR1 SECTOR1\nassign SECTOR2 SECTOR2\n",
    )
    .unwrap();
    let batches = parse_recording(long_recording(40).as_bytes()).unwrap();
    let (mut runner, _, _) = init_runner_with_holds(
        &output,
        &crate::cli::ModelSource::Synthetic,
        batches,
        Some(&log),
        None,
        Loaded {
            signin: Some(&setup),
            sectors: Some(&sectors),
            ..Loaded::default()
        },
    )
    .unwrap();
    let _ = fs::remove_file(&registry);
    for line in ["NEXT", "NEXT"] {
        run_line(&mut runner, line);
    }
    runner.input(&LogInput::DeferEntries).unwrap();
    (runner, output, log)
}

/// Holds the writes of the entry chain in `output` until they are released, so that an entry made
/// now is still waiting for its record at the lines after it, however fast the disk is.
fn hold_records(output: &Path) -> crate::step_io::Release {
    crate::step_io::arm_held_after(output, "audit-write", 0)
}

/// Runs the loop's pass until no entry and no row waits for its record.
pub(super) fn settled(runner: &mut SessionRunner) {
    let until = Instant::now() + Duration::from_secs(5);
    while (!nothing_waits(runner) || !runner.waiting_controls.is_empty()) && Instant::now() < until
    {
        runner.wait_pass().unwrap();
    }
    assert!(nothing_waits(runner) && runner.waiting_controls.is_empty());
    runner.archive_settled();
}

/// The rows of the console's journal that start with `kind`.
fn journal_rows(runner: &SessionRunner, kind: &str) -> Vec<String> {
    String::from_utf8_lossy(operator_journal_bytes(&runner.journal))
        .lines()
        .filter(|line| line.starts_with(&format!("{kind}\t")))
        .map(|line| line.split('\t').nth(4).unwrap_or("").to_owned())
        .collect()
}

/// Which file the path names now: the inode, which changes at each rewrite (the file is written
/// beside and renamed over).
fn inode_of(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    let (file, _) = oa_sealed::open_regular(path).unwrap();
    file.metadata().unwrap().ino()
}

// Derivation: with the entries deferred a sign-in, a relief offer and its acceptance each wait for
// their record and show as waiting; none changes the position or the preferences file until it
// takes effect. ALPHA at unit 1 is relieved by BRAVO: the offer carries a briefing and takes
// effect (the file is not touched), the acceptance waits (ALPHA is still responsible, the file as
// it was) and when it takes effect the row says so and ALPHA's preferences are saved, once. A
// sign-out of BRAVO then takes effect at once and saves BRAVO's.
// REQ: OA-REG-116, OA-FLT-066
#[test]
fn a_console_relief_with_deferral_on_saves_the_outgoing_preferences_once_after_the_accept() {
    let prefs = std::env::temp_dir().join(format!("oa-loop-relief-prefs-{}", std::process::id()));
    let _ = fs::remove_file(&prefs);
    fs::write(&prefs, "controller ALPHA\nbrightness 80\n").unwrap();
    let before = oa_sealed::read_to_string(&prefs).unwrap();
    let (mut runner, output, log) = signin_runner("console-relief", &prefs);
    let held = hold_records(&output);
    run_line(&mut runner, "SIGNIN 1 ALPHA");
    assert_eq!(
        journal_rows(&runner, "SIGNIN").len(),
        0,
        "shown as waiting, not yet taken"
    );
    held.release();
    settled(&mut runner);
    assert!(journal_rows(&runner, "SIGNIN")[0].starts_with("SIGNIN UNIT 1"));
    assert_eq!(
        crate::runtime::regional_signin_holder(&runner.runtime, 1)
            .map(|n| crate::sectors::name_text(&n))
            .as_deref(),
        Some("ALPHA")
    );
    run_line(&mut runner, "RELIEF 1 BRAVO");
    settled(&mut runner);
    let rows = journal_rows(&runner, "SIGNIN");
    assert!(rows.iter().any(|r| r.contains("OFFERED")), "{rows:#?}");
    assert_eq!(
        oa_sealed::read_to_string(&prefs).unwrap(),
        before,
        "an offer saves nothing"
    );
    let inode = inode_of(&prefs);
    let held = hold_records(&output);
    run_line(&mut runner, "ACCEPT RELIEF 1 BRAVO");
    assert_eq!(
        oa_sealed::read_to_string(&prefs).unwrap(),
        before,
        "the accept has not taken effect, so nothing is saved"
    );
    assert_eq!(inode_of(&prefs), inode);
    held.release();
    settled(&mut runner);
    let rows = journal_rows(&runner, "SIGNIN");
    assert!(
        rows.iter()
            .any(|r| r.starts_with("ACCEPT RELIEF UNIT 1 ALPHA TO BRAVO")),
        "{rows:#?}"
    );
    let saved = oa_sealed::read_to_string(&prefs).unwrap();
    assert!(
        saved.contains("controller ALPHA\nbrightness 80\nrange "),
        "{saved}"
    );
    let written = inode_of(&prefs);
    assert_ne!(written, inode, "saved after the accept took effect");
    // More passes of the loop write nothing again.
    for _ in 0..3 {
        runner.wait_pass().unwrap();
    }
    assert_eq!(inode_of(&prefs), written, "saved once");
    run_line(&mut runner, "SIGNOUT 1");
    runner.archive_settled();
    assert!(oa_sealed::read_to_string(&prefs)
        .unwrap()
        .contains("controller BRAVO\n"));
    settled(&mut runner);
    runner.finish_log().unwrap();
    let _ = fs::remove_file(&prefs);
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(output);
}

// Derivation: a relief acceptance that waits and a sign-out of the same position entered before
// it takes effect: the sign-out takes effect at once and saves ALPHA's preferences; the
// acceptance is refused in the sign-out's own input, so when its row is settled it says
// REFUSED and saves nothing: the file was written once, by the sign-out.
// REQ: OA-REG-116, OA-FLT-066
#[test]
fn a_refused_console_relief_saves_nothing() {
    let prefs = std::env::temp_dir().join(format!("oa-loop-refused-prefs-{}", std::process::id()));
    let _ = fs::remove_file(&prefs);
    fs::write(&prefs, "controller ALPHA\nbrightness 80\n").unwrap();
    let (mut runner, output, log) = signin_runner("console-refused", &prefs);
    run_line(&mut runner, "SIGNIN 1 ALPHA");
    settled(&mut runner);
    run_line(&mut runner, "RELIEF 1 BRAVO");
    settled(&mut runner);
    let held = hold_records(&output);
    run_line(&mut runner, "ACCEPT RELIEF 1 BRAVO");
    run_line(&mut runner, "SIGNOUT 1");
    held.release();
    runner.archive_settled();
    let after_signout = inode_of(&prefs);
    settled(&mut runner);
    let rows = journal_rows(&runner, "SIGNIN");
    assert!(
        rows.iter().any(|r| r.starts_with("ACCEPT RELIEF REFUSED")),
        "{rows:#?}"
    );
    assert_eq!(
        inode_of(&prefs),
        after_signout,
        "the refused acceptance saved nothing"
    );
    assert_eq!(
        crate::runtime::regional_signin_holder(&runner.runtime, 1),
        None,
        "nobody holds the position"
    );
    runner.finish_log().unwrap();
    let _ = fs::remove_file(&prefs);
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(output);
}

/// The inputs of the log at `log`, in order, read the way a replay reads them.
fn logged_inputs(runner: &SessionRunner, log: &Path) -> Vec<LogInput> {
    let adaptation = crate::runtime::regional_adaptation_sha256(&runner.runtime);
    let source = crate::input_log_file::open_log(log).unwrap();
    let mut reader = crate::input_log::StreamReader::new(source, &adaptation).unwrap();
    let mut inputs = Vec::new();
    while let Some((_, input)) = reader.next_record().unwrap() {
        inputs.push(input);
    }
    inputs
}

// A session whose loop settles its entries logs the deferral itself, after the entry chain is set
// and before any cutoff and any entry; it is not a setting. With no log to record in it does not
// start, with the reason.
// REQ: OA-REG-116
#[test]
fn a_session_that_settles_its_entries_logs_the_deferral_before_its_first_cutoff() {
    let log = std::env::temp_dir().join(format!("oa-loop-defers-{}.oalog", std::process::id()));
    let output = std::env::temp_dir().join(format!("oa-loop-defers-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let _ = fs::remove_file(&log);
    let batches = parse_recording(long_recording(8).as_bytes()).unwrap();
    let (mut runner, _, _) = init_runner_with_holds(
        &output,
        &crate::cli::ModelSource::Synthetic,
        batches,
        Some(&log),
        None,
        Loaded {
            defer_entries: true,
            ..Loaded::default()
        },
    )
    .unwrap();
    assert!(regional_pending_entries(&runner.runtime).is_some());
    run_line(&mut runner, "NEXT");
    runner.finish_log().unwrap();
    let inputs = logged_inputs(&runner, &log);
    let tags: Vec<&str> = inputs
        .iter()
        .map(|input| match input {
            LogInput::SetAudit { .. } => "audit",
            LogInput::DeferEntries => "defer",
            LogInput::Step { .. } | LogInput::StepPerformance { .. } => "cutoff",
            _ => "other",
        })
        .collect();
    let defer = tags.iter().position(|t| *t == "defer").unwrap();
    let audit = tags.iter().position(|t| *t == "audit").unwrap();
    let first_cutoff = tags.iter().position(|t| *t == "cutoff").unwrap();
    assert!(audit < defer && defer < first_cutoff, "{tags:?}");
    assert_eq!(tags.iter().filter(|t| **t == "defer").count(), 1);
    // The first session's writers are done before its folder goes.
    drop(runner);
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(&output);
    // No log: the session does not start. It is given a folder of its own, which is not there.
    let output = std::env::temp_dir().join(format!("oa-loop-no-log-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let batches = parse_recording(long_recording(8).as_bytes()).unwrap();
    let refused = init_runner_with_holds(
        &output,
        &crate::cli::ModelSource::Synthetic,
        batches,
        None,
        None,
        Loaded {
            defer_entries: true,
            ..Loaded::default()
        },
    );
    let why = refused.err().unwrap_or_default();
    assert!(
        why.contains("needs an input log"),
        "no log, no start: {why}"
    );
    let _ = fs::remove_dir_all(&output);
}

// Derivation: the frame ring and the log of a session that has a controller in front of it are made
// by the one start every such session goes through, and that start gives the ring its archive
// writer; so the ring's synchronous calls, named in `loop_files_tests`, are not made by it.
// REQ: OA-REG-116
#[test]
fn a_session_with_a_controller_gives_its_frame_ring_the_archive_writer() {
    let output = std::env::temp_dir().join(format!("oa-loop-files-{}", std::process::id()));
    let log = std::env::temp_dir().join(format!("oa-loop-files-{}.oalog", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let _ = fs::remove_file(&log);
    let batches = parse_recording(long_recording(4).as_bytes()).unwrap();
    let (runner, _, _) = init_runner_with_holds(
        &output,
        &crate::cli::ModelSource::Synthetic,
        batches,
        Some(&log),
        None,
        Loaded {
            defer_entries: true,
            ..Loaded::default()
        },
    )
    .unwrap();
    assert!(runner.frames.is_through_archive());
    drop(runner);
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(&output);
}

/// The answers in the console's journal to the entries on the marks, the words of their record and
/// the rows that say one is being recorded aside.
fn mark_rows(runner: &SessionRunner) -> Vec<String> {
    journal_rows(runner, "CA_CONTROL")
        .into_iter()
        .map(|row| {
            let row = row.to_ascii_uppercase();
            let end = [" AUDIT ", " RECORDING"]
                .into_iter()
                .filter_map(|word| row.find(word))
                .min();
            row.get(..end.unwrap_or(row.len())).unwrap_or("").to_owned()
        })
        .filter(|row| row.contains(" ACCEPTED") || row.contains(" REFUSED"))
        .collect()
}

// Derivation: the same entries at a console whose records are written in the step and at one that
// defers them. The reply to each says the mark's number and its aircraft: a mark, a detail, an end
// refused since another aircraft is selected, a detail set back and an end, the last two after
// they waited for their record in the second. A plan given to a mark of a name says that no other
// mark was made.
// REQ: OA-CA-095, OA-REG-116
#[test]
fn the_reply_to_an_entry_on_a_mark_names_its_aircraft_with_deferral_on_and_off() {
    for defer in [false, true] {
        let log = std::env::temp_dir().join(format!(
            "oa-loop-mark-reply-{defer}-{}.oalog",
            std::process::id()
        ));
        let (mut runner, output) = runner_with(&format!("mark-reply-{defer}"), &log, 12, defer);
        for line in [
            "EMERGENCY",
            "EMERGENCY_FUEL 1 30",
            "SELECT ABC102",
            "EMERGENCY_END 1 LANDED",
            "EMERGENCY_CLEAR 1 FUEL",
            "EMERGENCY_END 1 ABC101 LANDED",
        ] {
            run_line(&mut runner, line);
            settled(&mut runner);
        }
        assert_eq!(
            mark_rows(&runner),
            [
                "EMERGENCY ACCEPTED EMERGENCY E1 ABC101".to_owned(),
                "EMERGENCY_FUEL 1 ACCEPTED EMERGENCY E1 ABC101".to_owned(),
                format!(
                    "EMERGENCY_END 1 REFUSED EMERGENCY E1 ABC101: {}",
                    crate::emergency_marks::WRONG_AIRCRAFT.to_ascii_uppercase()
                ),
                "EMERGENCY_CLEAR 1 ACCEPTED EMERGENCY E1 ABC101".to_owned(),
                "EMERGENCY_END 1 ACCEPTED EMERGENCY E1 ABC101".to_owned(),
            ],
            "deferred {defer}"
        );
        drop(runner);
        let _ = fs::remove_dir_all(&output);
        let _ = fs::remove_file(&log);
    }
}

// Derivation: an end waits for its record, and another position marks the aircraft again before it
// has taken effect. The row that said the end was being recorded says that it was refused, and of
// which mark and aircraft.
// REQ: OA-CA-095, OA-REG-116
#[test]
fn an_end_refused_while_it_waits_names_the_aircraft() {
    let log = std::env::temp_dir().join(format!("oa-loop-mark-lost-{}.oalog", std::process::id()));
    let (mut runner, output) = runner_with("mark-lost", &log, 12, true);
    run_line(&mut runner, "EMERGENCY");
    settled(&mut runner);
    // The record of the end does not reach the disk until the other position has made its entry.
    let disk = hold_records(&output);
    run_line(&mut runner, "EMERGENCY_END 1 LANDED");
    run_line(&mut runner, "ACTOR 2");
    run_line(&mut runner, "SELECT ABC101");
    run_line(&mut runner, "EMERGENCY");
    disk.release();
    settled(&mut runner);
    let rows = mark_rows(&runner);
    assert!(
        rows.iter().any(|row| row.starts_with(
            "EMERGENCY_END 1 REFUSED EMERGENCY E1 ABC101: A LATER ENTRY CANCELLED IT"
        )),
        "{rows:#?}"
    );
    drop(runner);
    let _ = fs::remove_dir_all(&output);
    let _ = fs::remove_file(&log);
}

// REQ: OA-REG-070
#[test]
fn the_copy_of_the_tracker_rows_is_timed_by_itself() {
    use crate::stage_clock::{stage_index, Stage};
    let (medians, _) = stage_medians("row-copy", true, false, 3);
    assert!(medians[stage_index(Stage::RowCopy)] > 0.0);
}
