//! The console's control redraws with their digests taken after the frame is shown
//! (`SessionRunner::defer_digests`): through the real operated session with an input log, the
//! log, the evidence and the journal are the bytes the digests taken at once give.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::log_limit_tests::{logged_runner_with, padded, run_line, SQUARE};
use super::*;

/// What a run leaves: the log, its evidence, and the operator journal.
struct Left {
    log: Vec<u8>,
    evidence: Vec<u8>,
    journal: Vec<u8>,
}

/// The bytes of a file the test's own run wrote, through the guarded open.
fn read_bytes(path: &Path) -> Vec<u8> {
    use std::io::Read;
    let mut bytes = Vec::new();
    oa_sealed::open(path)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

/// One step of a run: a console line, or text typed on the console row (which draws it at once).
#[derive(Clone)]
enum Step {
    Line(String),
    Typed(&'static str),
}

fn entry(text: impl Into<String>) -> Step {
    Step::Line(text.into())
}

fn fixed_clock() -> ClockStamp {
    ClockStamp {
        wall_ms: 1_000,
        monotonic_ns: 0,
    }
}

fn step(runner: &mut SessionRunner, step: &Step) {
    match step {
        Step::Line(text) => run_line(runner, text),
        Step::Typed(text) => assert!(runner.echo_line(text, fixed_clock()).unwrap()),
    }
}

/// Control lines that make journal rows with a digest (CTL, SELECT) and console redraws, text
/// typed one redraw after another past what a frame holds, and lines that are not control
/// redraws between them.
fn script() -> Vec<Step> {
    vec![
        entry(padded(
            "CA_GROUP",
            "1 operate 60 ABC101,ABC102 EXERCISE",
            128,
        )),
        entry("HALO ABC101 25"),
        entry("NEXT"),
        entry("SELECT ABC101"),
        Step::Typed("A"),
        Step::Typed("AB"),
        Step::Typed("ABC"),
        Step::Typed("ABCD"),
        entry(padded(
            "CA_INHIBIT",
            &format!("53 configure 60 0 60000 {SQUARE} EXERCISE"),
            129,
        )),
        entry("TRAIL 3"),
        entry(padded("CA_REMOVE", "53 configure group 1 EXERCISE", 1024)),
        entry("NEXT"),
        entry("CLEAR ALL"),
    ]
}

/// Runs the script. With `deferring` the digests wait and the frame's presentation is stood in
/// for by `settle_every` lines: the run settles after that many lines (0: only when an input that
/// is not a control redraw, or the end, makes it).
fn run(name: &str, deferring: bool, settle_every: usize, fail: bool) -> Left {
    run_with(name, deferring, settle_every, fail, false)
}

/// As [`run`]; with `stopped` the input log stops before the first step, as at a limit or a failed
/// write, and the run goes on.
fn run_with(name: &str, deferring: bool, settle_every: usize, fail: bool, stopped: bool) -> Left {
    let log = std::env::temp_dir().join(format!("oa-defer-{name}-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner_with(name, &log, true);
    if deferring {
        runner.defer_digests().unwrap();
    }
    if fail {
        crate::runtime::regional_fail_held_digests(&mut runner.runtime, true);
    }
    if stopped {
        runner
            .log
            .as_mut()
            .unwrap()
            .stop_for_test("stopped for the test");
    }
    let mut held = false;
    for (n, each) in script().iter().enumerate() {
        step(&mut runner, each);
        // A row of the journal holds the place of a digest that is still to come.
        held |= String::from_utf8_lossy(operator_journal_bytes(&runner.journal))
            .contains(&"g".repeat(64));
        if deferring && settle_every != 0 && (n + 1) % settle_every == 0 {
            runner.settle_digests().unwrap();
        }
    }
    assert_eq!(
        held,
        deferring && !stopped,
        "the digests waited exactly when asked to, and never with the log stopped"
    );
    runner.finish_log().unwrap();
    assert!(runner.later.is_empty(), "every digest was put in its row");
    let left = Left {
        journal: operator_journal_bytes(&runner.journal).to_vec(),
        log: read_bytes(&log),
        evidence: read_bytes(&crate::input_log_file::evidence_path(&log)),
    };
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(output);
    left
}

/// The journal without the clock stamps two runs do not share.
fn steady(journal: &[u8]) -> Vec<String> {
    String::from_utf8(journal.to_vec())
        .unwrap()
        .lines()
        .map(|row| {
            // A console row drawn for a refusal is stamped with the clock when it is drawn.
            let mut fields: Vec<&str> = row.split('\t').collect();
            if fields[0] == "CONSOLE" {
                fields[2] = "";
                fields[3] = "";
            }
            fields.join("\t")
        })
        .collect()
}

/// The evidence without the word the clock sets: a display report's line says `on time` or `late`
/// by how long the display took, which two runs do not share; the word is set aside, the rest of
/// the line (the count of items not presented) and every other line are kept as they are.
fn steady_evidence(evidence: &[u8]) -> Vec<String> {
    String::from_utf8(evidence.to_vec())
        .unwrap()
        .lines()
        .map(|line| {
            line.replace(
                "\tdone\tdisplay report on time ",
                "\tdone\tdisplay report timed ",
            )
            .replace(
                "\tdone\tdisplay report late ",
                "\tdone\tdisplay report timed ",
            )
        })
        .collect()
}

// Derivation: the same script is run with the digests taken at once and with them left until
// the frame is shown, settled after every line, after every second line, and only when an input
// that is not a control redraw or the end of the run makes it. The log is the same size and the
// evidence and the journal are equal byte for byte in all four runs: the digest of a row is put in the place its
// row held, and the evidence line is written before the line of any later record. The one word of
// the evidence the clock sets is whether a display report was on time or late (it is taken from how
// long the display took to put its frame on the screen, which a loaded machine stretches); the
// comparison sets that word aside (`steady_evidence`) and holds every other byte.
// REQ: OA-DSP-142
#[test]
fn the_console_with_its_digests_taken_after_the_flip_leaves_the_bytes_the_digests_at_once_leave() {
    let at_once = run("once", false, 0, false);
    assert!(at_once.evidence.len() > 100);
    assert!(
        String::from_utf8_lossy(&at_once.journal).contains("CTL\t"),
        "the script reaches a control row"
    );
    for (name, every) in [("after1", 1), ("after2", 2), ("after0", 0)] {
        let later = run(name, true, every, false);
        // A record carries the clock when it was made, so the logs are the same size, not the same bytes.
        assert_eq!(later.log.len(), at_once.log.len(), "{name}: log");
        assert_eq!(
            steady_evidence(&later.evidence),
            steady_evidence(&at_once.evidence),
            "{name}: evidence"
        );
        let (a, b) = (steady(&later.journal), steady(&at_once.journal));
        let diff: Vec<_> = a.iter().zip(&b).filter(|(x, y)| x != y).take(2).collect();
        assert!(
            diff.is_empty() && a.len() == b.len(),
            "{name}: journal {diff:?}"
        );
        assert!(
            !String::from_utf8_lossy(&later.journal).contains(&"g".repeat(64)),
            "{name}: no place is left holding"
        );
    }
}

// Derivation: with the digest of every held frame made to fail, the run goes on, every evidence
// line a deferred digest would have been is a refusal naming the failure, every record is logged, and the journal's digest places hold dashes, not hex.
// REQ: OA-DSP-142
#[test]
fn a_digest_that_fails_after_the_flip_is_a_refusal_line_and_dashes_and_never_a_gap() {
    let at_once = run("failonce", false, 0, false);
    let failed = run("fail", true, 1, true);
    let lines = |bytes: &[u8]| String::from_utf8_lossy(bytes).lines().count();
    assert_eq!(
        lines(&failed.evidence),
        lines(&at_once.evidence),
        "no line is dropped"
    );
    let evidence = String::from_utf8_lossy(&failed.evidence).into_owned();
    assert!(evidence.contains("refused\t"), "{evidence}");
    let journal = String::from_utf8_lossy(&failed.journal).into_owned();
    assert!(journal.contains(&"-".repeat(64)));
}

/// The digest field of each journal row that has one, by row kind, in order.
fn digest_fields(journal: &[u8]) -> Vec<(String, String)> {
    String::from_utf8_lossy(journal)
        .lines()
        .filter(|row| {
            ["CTL\t", "SELECT\t", "CONSOLE\t"]
                .iter()
                .any(|k| row.starts_with(k))
        })
        .map(|row| {
            let fields: Vec<&str> = row.split('\t').collect();
            (fields[0].to_owned(), (*fields.last().unwrap()).to_owned())
        })
        .collect()
}

// Derivation: with the log stopped, nothing is recorded and no line waits, so a control redraw, a
// SELECT and typed text each leave the digest of their frame in their row, at once, as the run with
// no deferral does; no row carries the zeros of an empty digest or a place held for one.
// REQ: OA-DSP-142
#[test]
fn a_stopped_log_takes_each_digest_at_once_and_never_leaves_zeros() {
    let at_once = run_with("stoponce", false, 0, false, true);
    let later = run_with("stoplater", true, 1, false, true);
    let rows = digest_fields(&later.journal);
    let kinds: std::collections::BTreeSet<&str> = rows.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        kinds.into_iter().collect::<Vec<_>>(),
        ["CONSOLE", "CTL", "SELECT"],
        "the script reaches each kind of row"
    );
    for (kind, digest) in &rows {
        assert_eq!(digest.len(), 64, "{kind} {digest}");
        assert!(
            digest.bytes().all(|b| b.is_ascii_hexdigit()) && digest.bytes().any(|b| b != b'0'),
            "{kind} {digest}"
        );
    }
    assert_eq!(
        digest_fields(&at_once.journal),
        rows,
        "the digests are those taken at once"
    );
    // Each journal says once that the log stopped, in a row with the log's name and what of it was on
    // the disk by then, which two runs do not share.
    let rest = |journal: &[u8]| {
        let (stops, rest): (Vec<_>, Vec<_>) = steady(journal)
            .into_iter()
            .partition(|row| row.starts_with("INPUT_LOG\t"));
        assert_eq!(stops.len(), 1, "{stops:?}");
        rest
    };
    assert_eq!(rest(&later.journal), rest(&at_once.journal));
}

// Derivation: after the failing run, every journal row that waited for a digest holds 64 dashes
// where the evidence has a refusal line for its record, and the other rows hold hex; the evidence
// has the line count of the run that took its digests at once, line for line, except that a
// refusal stands in each place.
// REQ: OA-DSP-142
#[test]
fn a_failed_digest_leaves_dashes_in_its_row_and_a_refusal_in_its_place() {
    let at_once = run("dashonce", false, 0, false);
    let failed = run("dashfail", true, 1, true);
    let dashes = "-".repeat(64);
    let dashed = digest_fields(&failed.journal)
        .iter()
        .filter(|(_, digest)| *digest == dashes)
        .count();
    // A display report's line says `on time` or `late` by the clock of the run, which the two
    // runs do not share; `steady_evidence` sets that word aside and keeps the rest of the line.
    let evidence = steady_evidence(&failed.evidence);
    let before = steady_evidence(&at_once.evidence);
    let refused = evidence
        .iter()
        .filter(|l| l.contains("\trefused\t"))
        .count();
    assert!(
        dashed >= 4 && dashed == refused,
        "{dashed} dashed, {refused} refused"
    );
    assert_eq!(evidence.len(), before.len());
    for (now, then) in evidence.iter().zip(before.iter()) {
        let record = |l: &str| l.split('\t').next().unwrap().to_owned();
        assert_eq!(record(now), record(then), "the record numbers are in order");
        assert!(now == then || now.contains("\trefused\t"), "{now} / {then}");
    }
}

// Derivation: a run that ends in an error with digests waiting settles them: the rows hold the
// digests, the evidence has their lines and the log is closed. With every digest failing, the rows
// hold dashes and the evidence a refusal for each.
// REQ: OA-DSP-142
#[test]
fn a_run_that_ends_in_an_error_settles_the_digests_that_wait_and_closes_the_log() {
    for fail in [false, true] {
        let log = std::env::temp_dir().join(format!(
            "oa-defer-error-{fail}-{}.oalog",
            std::process::id()
        ));
        let (mut runner, output) = logged_runner_with(&format!("error{fail}"), &log, true);
        runner.defer_digests().unwrap();
        let earlier = digest_fields(operator_journal_bytes(&runner.journal)).len();
        if fail {
            crate::runtime::regional_fail_held_digests(&mut runner.runtime, true);
        }
        step(
            &mut runner,
            &entry(padded(
                "CA_GROUP",
                "1 operate 60 ABC101,ABC102 EXERCISE",
                128,
            )),
        );
        assert!(
            String::from_utf8_lossy(operator_journal_bytes(&runner.journal))
                .contains(&"g".repeat(64)),
            "a digest waits"
        );
        let runner = close_session(runner, None).0.unwrap();
        let journal = String::from_utf8_lossy(operator_journal_bytes(&runner.journal)).into_owned();
        assert!(
            !journal.contains(&"g".repeat(64)) && runner.later.is_empty() && runner.log.is_none()
        );
        let rows = digest_fields(journal.as_bytes())[earlier..].to_vec();
        assert!(!rows.is_empty());
        let evidence =
            String::from_utf8_lossy(&read_bytes(&crate::input_log_file::evidence_path(&log)))
                .into_owned();
        let refused = evidence
            .lines()
            .filter(|l| l.contains("\trefused\t"))
            .count();
        if fail {
            assert!(rows.iter().all(|(_, d)| *d == "-".repeat(64)), "{rows:?}");
            assert_eq!(refused, rows.len());
        } else {
            assert!(rows
                .iter()
                .all(|(_, d)| d.bytes().all(|b| b.is_ascii_hexdigit())));
            assert_eq!(refused, 0, "{evidence}");
        }
        let _ = fs::remove_file(&log);
        let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
        let _ = fs::remove_dir_all(output);
    }
}

// Derivation: places waiting for a digest that cannot be settled are all filled with dashes, and
// no other byte of the journal changes.
// REQ: OA-DSP-142
#[test]
fn places_still_waiting_are_dashed_and_nothing_else() {
    let log = std::env::temp_dir().join(format!("oa-defer-dash-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner_with("dash", &log, true);
    let row = format!("CTL\t{}\n", "g".repeat(64));
    operator_journal_push(&mut runner.journal, row.clone()).unwrap();
    operator_journal_push(&mut runner.journal, row).unwrap();
    let start = operator_journal_bytes(&runner.journal).len() - 2 * 69;
    runner.later = vec![Some(start + 4), None, Some(start + 69 + 4)];
    let before = operator_journal_bytes(&runner.journal).to_vec();
    runner.dash_waiting();
    let after = operator_journal_bytes(&runner.journal).to_vec();
    assert!(runner.later.is_empty());
    for (i, (a, b)) in before.iter().zip(&after).enumerate() {
        let waiting = [start + 4, start + 69 + 4]
            .iter()
            .any(|&at| (at..at + 64).contains(&i));
        assert_eq!(*b, if waiting { b'-' } else { *a }, "byte {i}");
    }
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(output);
}

// Derivation: with the journal full, the console rows of typed text are dropped and counted, and
// the digests their redraws left are still taken and their evidence lines written, in order,
// with no place left holding in the journal.
// REQ: OA-DSP-142
#[test]
fn a_journal_row_dropped_for_room_leaves_its_digest_taken_and_its_line_written() {
    let log = std::env::temp_dir().join(format!("oa-defer-drop-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner_with("drop", &log, true);
    runner.defer_digests().unwrap();
    // A journal with no room; the one that moves rows to a log is tested in its module.
    runner.journal.without_log();
    let room = MAX_OPERATOR_JOURNAL_BYTES - JOURNAL_CLOSE_ROOM;
    let have = operator_journal_bytes(&runner.journal).len();
    operator_journal_push(&mut runner.journal, "X".repeat(room - have)).unwrap();
    let dropped = runner.limits.rows_dropped;
    for text in ["A", "AB", "ABC", "ABCD"] {
        assert!(runner.echo_line(text, fixed_clock()).unwrap());
    }
    assert!(runner.limits.rows_dropped >= dropped + 4);
    runner.finish_log().unwrap();
    assert!(runner.later.is_empty());
    assert_eq!(operator_journal_bytes(&runner.journal).len(), room);
    let evidence =
        String::from_utf8_lossy(&read_bytes(&crate::input_log_file::evidence_path(&log)))
            .into_owned();
    let controls = evidence
        .lines()
        .filter(|l| l.contains("\tcontrol\t"))
        .count();
    assert!(controls >= 4 && !evidence.contains("refused"), "{evidence}");
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(output);
}

// Derivation: a run whose last step (the processor inventory) fails with a digest waiting settles
// it before the error leaves: the row holds the digest, or dashes when it cannot be taken, with a
// refusal line in the evidence, and the log is closed; the error is returned as it was.
// REQ: OA-DSP-142
#[test]
fn an_error_after_the_last_frame_settles_the_digests_that_wait_and_returns_the_error() {
    for fail in [false, true] {
        let log =
            std::env::temp_dir().join(format!("oa-defer-last-{fail}-{}.oalog", std::process::id()));
        let (mut runner, output) = logged_runner_with(&format!("last{fail}"), &log, true);
        runner.defer_digests().unwrap();
        let earlier = digest_fields(operator_journal_bytes(&runner.journal)).len();
        if fail {
            crate::runtime::regional_fail_held_digests(&mut runner.runtime, true);
        }
        step(&mut runner, &Step::Typed("A"));
        let runner = close_session(runner, None).0.unwrap();
        assert!(runner.log.is_none() && runner.later.is_empty());
        let rows = digest_fields(operator_journal_bytes(&runner.journal))[earlier..].to_vec();
        assert_eq!(rows.len(), 1);
        let evidence =
            String::from_utf8_lossy(&read_bytes(&crate::input_log_file::evidence_path(&log)))
                .into_owned();
        let refused = evidence
            .lines()
            .filter(|l| l.contains("\trefused\t"))
            .count();
        if fail {
            assert_eq!(rows[0].1, "-".repeat(64));
            assert_eq!(refused, 1, "{evidence}");
        } else {
            assert!(rows[0].1.bytes().all(|b| b.is_ascii_hexdigit()) && refused == 0);
        }
        let _ = fs::remove_file(&log);
        let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
        let _ = fs::remove_dir_all(output);
    }
}

// Derivation: when one digest has no journal place to go to, the digests after it still reach
// theirs, so a row is dashed only where its digest failed; the error is returned, the evidence has
// every digest, and the log is closed.
// REQ: OA-DSP-142
#[test]
fn a_digest_with_no_place_does_not_stop_the_digests_after_it_reaching_theirs() {
    let log = std::env::temp_dir().join(format!("oa-defer-place-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner_with("place", &log, true);
    runner.defer_digests().unwrap();
    step(&mut runner, &Step::Typed("A"));
    step(&mut runner, &Step::Typed("AB"));
    assert_eq!(runner.later.len(), 2);
    // The first row's place is made to lie outside the journal.
    let outside = operator_journal_bytes(&runner.journal).len() + 100_000;
    runner.later[0] = Some(outside);
    let second = runner.later[1].unwrap();
    let settled = runner.finish_log();
    assert_eq!(
        settled,
        Err("operator journal digest outside the window; REPORT TO TECHNICIAN".into())
    );
    let journal = operator_journal_bytes(&runner.journal).to_vec();
    let place = String::from_utf8_lossy(&journal[second..second + 64]).into_owned();
    assert!(place.bytes().all(|b| b.is_ascii_hexdigit()), "{place}");
    let evidence =
        String::from_utf8_lossy(&read_bytes(&crate::input_log_file::evidence_path(&log)))
            .into_owned();
    assert!(
        evidence.contains(&place),
        "the row holds the digest the evidence has"
    );
    assert!(runner.log.is_none() && runner.later.is_empty());
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(output);
}

// Derivation: a journal whose window is nearly full when the script starts moves rows to its log
// as the script's rows come, with the digests of the deferred redraws still to be put in their
// rows. The log followed by the window is the journal the unbounded run leaves (the script's rows
// after the filler), and no place holder is left in either.
// REQ: OA-REG-097
#[test]
fn a_journal_that_moves_rows_to_its_log_leaves_the_rows_and_digests_an_unbounded_one_leaves() {
    let reference = run("window-ref", true, 0, false);
    let log = std::env::temp_dir().join(format!("oa-defer-window-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner_with("window", &log, true);
    let window = 300_000;
    let spill = output.join(crate::operator_journal::JOURNAL_LOG_FILE);
    let mut journal = crate::operator_journal::OperatorJournal::with_window(window);
    journal.spill_to(&spill);
    // The rows the runner started with come first, as they do in the unbounded run.
    let initial = operator_journal_bytes(&runner.journal).to_vec();
    operator_journal_push(&mut journal, String::from_utf8(initial.clone()).unwrap()).unwrap();
    runner.journal = journal;
    runner.defer_digests().unwrap();
    // Filler to a few KiB under the window; the script's rows then do not fit without a move.
    let mut filler = 0;
    while filler + 100 < window - 3_000 {
        let row = format!("FILLER\t{}\n", "f".repeat(90));
        filler += row.len();
        operator_journal_push(&mut runner.journal, row).unwrap();
    }
    for each in script() {
        step(&mut runner, &each);
    }
    runner.finish_log().unwrap();
    assert!(runner.later.is_empty());
    let (path, rows, bytes) = {
        let (path, rows, bytes) = runner.journal.moved().expect("rows were moved to the log");
        (path.to_path_buf(), rows, bytes)
    };
    let mut whole = read_bytes(&path);
    assert_eq!((whole.len(), rows > 0), (bytes, true));
    whole.extend_from_slice(operator_journal_bytes(&runner.journal));
    assert!(operator_journal_bytes(&runner.journal).len() <= window);
    assert!(!String::from_utf8_lossy(&whole).contains(&"g".repeat(64)));
    let mut without_filler = initial.clone();
    without_filler.extend_from_slice(whole.get(initial.len() + filler..).unwrap());
    assert_eq!(steady(&without_filler), steady(&reference.journal));
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
    let _ = fs::remove_dir_all(output);
}
