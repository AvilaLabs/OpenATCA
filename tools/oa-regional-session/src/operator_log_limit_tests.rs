//! The console takes control lines up to `MAX_CONTROL_ACTION_BYTES`; the input log refuses
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
//! console text over its own bound. This shows, through the real operated session with an input
//! log, what each kind of line does at 128, 129 and 1,024 bytes (OA-REG-078).

use super::*;

/// The synthetic session with a new input log at `log`, advanced five frames.
fn logged_runner(name: &str, log: &Path) -> (SessionRunner, PathBuf) {
    let source = String::from_utf8(
        oa_sealed::read(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap(),
    )
    .unwrap();
    let recording: String = source
        .lines()
        .filter(|line| !line.contains("\tCOMMAND\t"))
        .filter(|line| {
            line.split('\t')
                .nth(1)
                .and_then(|ns| ns.parse::<u64>().ok())
                .is_none_or(|ns| ns <= 5_000_000_000)
        })
        .map(|line| format!("{line}\n"))
        .collect();
    let output = std::env::temp_dir().join(format!("oa-log-limit-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let _ = fs::remove_file(log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(log));
    let batches = parse_recording(recording.as_bytes()).unwrap();
    let (mut runner, _, _) = init_runner(
        &output,
        &crate::cli::ModelSource::Synthetic,
        batches,
        Some(log),
    )
    .unwrap();
    for _ in 0..5 {
        run_line(&mut runner, "NEXT");
    }
    (runner, output)
}

fn run_line(runner: &mut SessionRunner, line: &str) {
    let action = parse_action(line).unwrap();
    assert!(!runner.action(action, stamp_at(0)).unwrap());
}

fn stamp_at(monotonic_us: u64) -> ClockStamp {
    ClockStamp {
        wall_ms: 1_000,
        monotonic_ns: monotonic_us * 1000,
    }
}

/// `head` (the verb) then white space, then `tail`, exactly `size` bytes long.
fn padded(head: &str, tail: &str, size: usize) -> String {
    let line = format!("{head}{}{tail}", " ".repeat(size - head.len() - tail.len()));
    assert_eq!(line.len(), size);
    line
}

const SQUARE: &str = "40.0,-88.0/42.0,-88.0/42.0,-86.0/40.0,-86.0";

fn control_lines() -> Vec<(&'static str, String, String)> {
    vec![
        (
            "CA_GROUP",
            "CA_GROUP".into(),
            "1 operate 60 ABC101,ABC102 EXERCISE".into(),
        ),
        (
            "CA_INHIBIT",
            "CA_INHIBIT".into(),
            format!("1 operate 60 0 60000 {SQUARE} EXERCISE"),
        ),
        (
            "TERRAIN_INHIBIT",
            "TERRAIN_INHIBIT".into(),
            format!("1 operate 60 0 60000 {SQUARE} EXERCISE"),
        ),
        (
            "CA_REMOVE",
            "CA_REMOVE".into(),
            "1 operate group 1 EXERCISE".into(),
        ),
    ]
}

// Derivation: each of the four control verbs is padded with white space after the verb to 128,
// 129 and 1,024 bytes and typed into a session writing an input log. The console takes all
// three sizes. The command reaches the log as a structured alert-control record (principal,
// time, reason of at most 32 bytes, request), never as console text, so the log's 128-byte
// console bound does not see it; only the overlay text the console shows (cut to 128 characters)
// is console text. The log therefore holds, per line, one alert-control
// record and one console record (24 of the 63 records measured; the rest are the audit start and
// the five cutoffs), and does not stop, and the
// replay equals the live evidence. The stock facility policy refuses all four verbs with its reason;
// a refused command is logged exactly as an accepted one (the record is made before the decision).
// REQ: OA-REG-078
#[test]
fn a_control_line_of_128_129_and_1024_bytes_is_logged_and_replays_to_the_same_evidence() {
    let log = std::env::temp_dir().join(format!("oa-log-limit-all-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner("all", &log);
    let mut typed = 0;
    for (verb, head, tail) in control_lines() {
        for size in [128, 129, 1024] {
            let line = padded(&head, &tail, size);
            assert_eq!(action_limit(&line), MAX_CONTROL_ACTION_BYTES, "{verb}");
            run_line(&mut runner, &line);
            typed += 1;
            let rows = journal_rows(&runner, "CA_CONTROL");
            assert_eq!(
                rows.len(),
                typed,
                "{verb} {size}: the console took the line"
            );
        }
    }
    let summary = runner.log.take().unwrap().finish();
    assert_eq!(summary.stop, None, "the log did not stop");
    assert_eq!(summary.unlogged, 0);
    assert_eq!(summary.records, 63);
    let replayed = replay_input_log(
        &log,
        &crate::cli::ModelSource::Synthetic,
        Some(&crate::input_log_file::evidence_path(&log)),
    );
    assert_eq!(
        replayed,
        Ok(format!(
            "replay matches live evidence: {} records",
            summary.records
        ))
    );
    let _ = fs::remove_dir_all(output);
}

fn journal_rows(runner: &SessionRunner, kind: &str) -> Vec<String> {
    String::from_utf8(operator_journal_bytes(&runner.journal).to_vec())
        .unwrap()
        .lines()
        .filter(|line| line.starts_with(&format!("{kind}\t")))
        .map(str::to_owned)
        .collect()
}

// Derivation: a line that is not one of the four control verbs is bounded by `MAX_ACTION_BYTES`
// (128) when it is typed: 128 bytes parse, 129 are refused with the bound named before they take
// effect, so no such line reaches the log. HOLD is one of these (its longest form is under 128).
// A control line one byte over 1,024 is refused the same way. `SELECT` is the plain case.
// REQ: OA-REG-078
#[test]
fn a_line_over_its_own_bound_is_refused_before_it_takes_effect() {
    let hold = |n: usize| padded("HOLD", "ABC XYZ", n);
    let select = |n: usize| padded("SELECT", "ABC101", n);
    for build in [&hold as &dyn Fn(usize) -> String, &select] {
        assert_ne!(
            parse_action(&build(128)).err(),
            Some("action must be at most 128 printable ASCII bytes".to_owned())
        );
        assert_eq!(
            parse_action(&build(129)),
            Err("action must be at most 128 printable ASCII bytes".to_owned())
        );
    }
    for (_, head, tail) in control_lines() {
        assert_eq!(
            parse_action(&padded(&head, &tail, 1025)),
            Err("action must be at most 1024 printable ASCII bytes".to_owned())
        );
    }
}

// Derivation: the log's console bound and the console's own bound on the text it shows are both
// 128. The log refuses what the console shows only if the console shows more, which
// `with_results` and `update_overlay` (each cut to 128 characters, every one ASCII) do not.
// REQ: OA-REG-078
#[test]
fn the_log_console_bound_is_the_bound_of_the_text_the_console_shows() {
    assert_eq!(crate::input_log::MAX_CONSOLE_BYTES, MAX_ACTION_BYTES);
}
