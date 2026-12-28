//! A log main wrote before the entry request record existed (row w2-73, OA-DIF-010): the console
//! entries of a session with a hold, a sector move and refused entries, replayed on this branch to
//! the evidence main recorded, byte for byte.
//!
//! The fixture in `tests/fixtures/main-console/` was written by the session of origin/main at
//! db7d677 (the evidence's frame line is re-recorded, see `EVIDENCE_SHA256`) from `script.txt` over the synthetic recording, with the
//! sector configuration `sectors.cfg` and the hold limits of `limits()`; no recorded data is in it.
//! The console rows main printed for it were:
//!
//! ```text
//! SELECT 00ABC101 / ACTOR 1
//! HOLD KUBBS ACCEPTED V1 AUDIT 1
//! HOLD KUBBS REFUSED: the flight already has a hold; amend it
//! HOLDS 1 EFC PASSED 0 DUE 0 | ABC101 KUBBS ALT 5000 EFC 1230Z EFC AHEAD
//! SECTORS V1 2 | SECTOR1 SECTOR1 V1 | SECTOR2 SECTOR2 V1
//! SECTORS PLAN | FLIGHTS 2 GIVEN 2 OUTSIDE 0 NO OWNER 0 DOUBTFUL 0 | NOW SECTOR2 2 | HANDOFFS KEPT 0 NEED ACTION 0
//! SECTORS MOVE ACCEPTED V2 AUDIT 3 | FLIGHTS 2 GIVEN 2 OUTSIDE 0 NO OWNER 0 DOUBTFUL 0 | NOW SECTOR2 2 | +1 MORE
//! SECTORS UNDO ACCEPTED V3 AUDIT 4 | FLIGHTS 2 GIVEN 2 OUTSIDE 0 NO OWNER 0 DOUBTFUL 0 | NOW SECTOR1 2 | +1 MORE
//! SECTORS MOVE REFUSED: sector SECTOR9 is not registered; use a registered sector
//! HOLD CANCEL ACCEPTED V1 AUDIT 6
//! HOLD CANCEL REFUSED: the flight has no hold; enter the hold first
//! ```
#![allow(clippy::unwrap_used, clippy::expect_used)]

use oa_regional_session::cli::ModelSource;
use oa_regional_session::operator::replay_input_log_with_sectors;
use std::path::PathBuf;

/// SHA-256 of the log file main wrote.
const LOG_SHA256: &str = "300111789e27296a4b99ec7cb9617c238b142639c46338e07a687634656ee310";
/// SHA-256 of the evidence file beside it: one line per record, the final state. The log is byte for
/// byte the one main wrote. Of main's evidence, the frame record's picture and state hashes and the control
/// records' chain hashes that follow from them differ, re-recorded (17 Dec 2026, OA-DIF-030) for the status strip's safety rows going from
/// 8 to 10 px, which changes every picture; the record kinds, order and the log itself are main's, and
/// the replay reached every other field of every record unchanged. Main's file hashed to 7715f27f...22bfa4.
/// Re-recorded again (17 Dec 2026, OA-DIF-032) for the aural events the frames now carry (the frame's digest) and
/// the sound marks on the strip (the picture), which move the same records and the chain hashes that follow from
/// them; the file before it hashed to 817ded2f...bc3bab.
/// Re-recorded (OA-DSP-116) for the full block at every center, where only ZAU gave one before: this session is
/// not ZAU's by code, so its own flights' blocks move the frames and the chain hashes that follow. With the old
/// block rule back the file before it is reached again; it hashed to 1a12ba78...c5e1.
const EVIDENCE_SHA256: &str = "cbfe87d13f908850ec5ae701669b1c110bb9df5f2630901da5a6296581baf66f";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/main-console")
        .join(name)
}

fn limits() -> Option<oa_hold::Config> {
    Some(oa_hold::Config {
        efc_warn_ns: 600_000_000_000,
        max_efc_ahead_ns: 86_400_000_000_000,
    })
}

fn sha256_of(path: &PathBuf) -> String {
    oa_sha256::to_hex(&oa_sha256::sha256(&oa_sealed::read(path).unwrap()))
}

// REQ: OA-DIF-010
#[test]
fn a_console_log_main_wrote_replays_here_to_the_evidence_main_recorded() {
    let (log, evidence, config) = (
        fixture("console.oalog"),
        fixture("console.oalog.evidence"),
        fixture("sectors.cfg"),
    );
    // The files are the ones main wrote.
    assert_eq!(sha256_of(&log), LOG_SHA256);
    assert_eq!(sha256_of(&evidence), EVIDENCE_SHA256);
    // Replayed here, every record reaches the evidence main recorded: the same final state.
    let report = replay_input_log_with_sectors(
        &log,
        &ModelSource::Synthetic,
        Some(&evidence),
        limits(),
        Some(&config),
    );
    // The fixtures are without the files of their session, which the replay names.
    // It also tells first that the log is of rules under which only ZAU gave a full block, and of
    // rules under which a position acted by its own name (OA-REG-136).
    let report = report.unwrap();
    let (notice, report) = report.split_once('\n').unwrap();
    assert!(
        notice.starts_with("CALLSIGN AND FLIGHT RULE CHANGED: "),
        "{notice}"
    );
    let (notice, report) = report.split_once('\n').unwrap();
    assert!(notice.starts_with("POSITION RULE CHANGED: "), "{notice}");
    let (matched, missing) = report.split_once('\n').unwrap();
    assert_eq!(matched, "replay matches live evidence: 48 records");
    assert!(
        missing.starts_with("LOOKED FOR BESIDE THE LOG AND NOT FOUND: manifest.tsv, ")
            && missing.lines().count() == 1,
        "{missing}"
    );
    // It is a check: a replay without the sector configuration differs, so the match is not vacuous.
    let without = replay_input_log_with_sectors(
        &log,
        &ModelSource::Synthetic,
        Some(&evidence),
        limits(),
        None,
    );
    assert!(without.unwrap_err().contains("differs"));
}
