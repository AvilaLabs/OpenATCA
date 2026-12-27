//! Logs that main wrote before a log named the rule of its entry records, replayed here to the
//! evidence main's code gives, byte for byte (OA-REG-077, OA-REG-116, OA-AUDIT-017, OA-AUDIT-018).
//!
//! The files in `tests/fixtures/main-entry-rule/` were written by origin/main at 38b71a4 on a
//! GitHub runner, from the synthetic sessions of this repository; no recorded data is in them.
//! The evidence was written again, from the same logs, by the code that first kept an alerting
//! aircraft's block through both halves of the flash (OA-DSP-149) and still had the old rule. Only the
//! digests of pictures and of the state moved. A later change of the drawing moves them again.
//! Written again since: a flight under way has its full block at every center (OA-DSP-116), where
//! the rules of these logs gave one at `ZAU` only, and their replay says so first (OA-REG-136). With
//! that one rule put back the evidence written before passed (run 52036056611).
//!
//! * `take`: a console session that defers its entry records. An offer is entered, unit 2 enters a
//!   take and lets it expire, and unit 1 enters a point-out and its cancellation. Main appended the
//!   expired take beside the outbox, which a deferred chain refuses, so no row was queued for it:
//!   the flushes and the entries after it are numbered as if it had not been.
//! * `lost`: such a session with a refused entry whose record is lost at its flush (the flush says
//!   so by its bit; the inputs of the console's log were applied again by main with that bit set).
//!   Main's strip said nothing of it.
//! * `run`: `oa-regional-session run --synthetic-model --input examples/synthetic-session.tsv
//!   --input-log`, which has COMMAND rows and no audit chain. Main took those entries.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use oa_regional_session::cli::{
    ModelSource, MsawSource, RegionalCliProfile, RegionalSessionOptions,
};
use oa_regional_session::operator::{replay_input_log_with_files, ConsoleFiles};
use std::path::PathBuf;

/// The fixture `name` and its evidence, checked to be the files main wrote.
fn main_wrote(name: &str, log_sha256: &str, evidence_sha256: &str) -> (PathBuf, PathBuf) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/main-entry-rule");
    let log = dir.join(format!("{name}.oalog"));
    let evidence = dir.join(format!("{name}.oalog.evidence"));
    let sha256 =
        |path: &PathBuf| oa_sha256::to_hex(&oa_sha256::sha256(&oa_sealed::read(path).unwrap()));
    assert_eq!(sha256(&log), log_sha256);
    assert_eq!(sha256(&evidence), evidence_sha256);
    (log, evidence)
}

/// The line of `report` that follows its first, which says that the rules have changed since. The
/// fixtures are without the other files of their session, which the one line after it names; there
/// is no other.
fn matched(report: Result<String, String>) -> String {
    let report = report.unwrap();
    let (told, report) = report.split_once('\n').unwrap();
    assert!(
        told.starts_with("CALLSIGN AND FLIGHT RULE CHANGED: "),
        "{told}"
    );
    let (matched, missing) = report.split_once('\n').unwrap();
    assert!(
        missing.starts_with("LOOKED FOR BESIDE THE LOG AND NOT FOUND: ")
            && missing.lines().count() == 1,
        "{missing}"
    );
    matched.to_owned()
}

fn replayed_as_a_console(
    log: &std::path::Path,
    evidence: &std::path::Path,
) -> Result<String, String> {
    replay_input_log_with_files(
        log,
        &ModelSource::Synthetic,
        Some(evidence),
        None,
        &ConsoleFiles::default(),
    )
}

// Derivation: main queued no row for the expired take (its evidence says the append was refused),
// so the flush after the point-out takes one row and the entry applied is number 2. A row queued
// here for the take would be the one that flush takes, and the entry would still be waiting.
// REQ: OA-REG-077, OA-REG-116
#[test]
fn a_log_with_an_expired_take_in_a_deferred_session_replays_as_main_ran_it() {
    let (log, evidence) = main_wrote(
        "take",
        "68070f7b5b608f2e69b2ac255ef566072da9876760dd0b1eb760b3b3ed0d1a93",
        "3e4fade0d4b4788510cb35700637512751e14d17bbaaf7a6c5d7a726837ed5f1",
    );
    assert_eq!(
        matched(replayed_as_a_console(&log, &evidence)),
        "replay matches live evidence: 112 records"
    );
}

// Derivation: today a lost record is counted on the strip from the next frame, which changes the
// picture and the state. Main did neither, so neither may the replay of its log.
// REQ: OA-REG-077, OA-AUDIT-018
#[test]
fn a_log_whose_refusal_was_lost_replays_without_the_strip_line_main_did_not_have() {
    let (log, evidence) = main_wrote(
        "lost",
        "1a8dfcf091e772fde1381aaceca4257e4d41c3285a25315dc108f14997aa79fd",
        "8ab2a8df0dd5c236574dfca12b97fd6a752479703446ec0924d5e5ad04d33ec6",
    );
    assert_eq!(
        matched(replayed_as_a_console(&log, &evidence)),
        "replay matches live evidence: 89 records"
    );
}

// Derivation: today a session with no chain refuses every entry (OA-AUDIT-017). Main took them,
// and the log has no chain to replay them on.
// REQ: OA-REG-077, OA-AUDIT-017
#[test]
fn a_run_log_with_entries_and_no_chain_replays_with_the_entries_taken() {
    let (log, evidence) = main_wrote(
        "run",
        "3f2079458456ec3809d65712a412337c0747f5483eed7a87db97a00fd3cada69",
        "d610c54e47dbec7e197f0dad6c99eb1739eaa75cfc96fbd9d1cb437bd1b7b3b3",
    );
    assert_eq!(
        matched(oa_regional_session::cli::replay_input_log(
            &log,
            &ModelSource::Synthetic,
            &MsawSource::Disabled,
            RegionalSessionOptions {
                profile: RegionalCliProfile::Default,
                recorded_hour: None,
                review_view: None,
                display: Default::default(),
                route_conform: None,
                crda: None,
                mci: None,
                code_bank: None,
                sua: None,
                wake: None,
                separation: None,
            },
            Some(&evidence),
        )),
        "replay matches live evidence: 12 records"
    );
}
