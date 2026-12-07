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

/// Control lines that make journal rows with a digest (CTL, SELECT-free) and console redraws, and
/// lines that are not control redraws between them.
fn script() -> Vec<String> {
    vec![
        padded("CA_GROUP", "1 operate 60 ABC101,ABC102 EXERCISE", 128),
        "HALO ABC101 25".into(),
        "NEXT".into(),
        padded(
            "CA_INHIBIT",
            &format!("53 configure 60 0 60000 {SQUARE} EXERCISE"),
            129,
        ),
        "TRAIL 3".into(),
        padded("CA_REMOVE", "53 configure group 1 EXERCISE", 1024),
        "NEXT".into(),
        "CLEAR ALL".into(),
    ]
}

/// Runs the script. With `deferring` the digests wait and the frame's presentation is stood in
/// for by `settle_every` lines: the run settles after that many lines (0: only when an input that
/// is not a control redraw, or the end, makes it).
fn run(name: &str, deferring: bool, settle_every: usize, fail: bool) -> Left {
    let log = std::env::temp_dir().join(format!("oa-defer-{name}-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner_with(name, &log, true);
    if deferring {
        runner.defer_digests().unwrap();
    }
    if fail {
        crate::runtime::regional_fail_held_digests(&mut runner.runtime, true);
    }
    let mut held = false;
    for (n, line) in script().iter().enumerate() {
        run_line(&mut runner, line);
        // A row of the journal holds the place of a digest that is still to come.
        held |= String::from_utf8_lossy(operator_journal_bytes(&runner.journal))
            .contains(&"g".repeat(64));
        if deferring && settle_every != 0 && (n + 1) % settle_every == 0 {
            runner.settle_digests().unwrap();
        }
    }
    assert_eq!(held, deferring, "the digests waited exactly when asked to");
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
        .filter(|row| !row.starts_with("REFUSAL"))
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

// Derivation: the same script is run with the digests taken at once and with them left until
// the frame is shown, settled after every line, after every second line, and only when an input
// that is not a control redraw or the end of the run makes it. The log is the same size and the
// evidence and the journal are equal byte for byte in all four runs: the digest of a row is put in the place its
// row held, and the evidence line is written before the line of any later record.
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
        assert_eq!(later.evidence, at_once.evidence, "{name}: evidence");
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
