//! A manual quarantine release in a logged session: the input log keeps the handoff with the
//! registry text, the run reports the release, and the log replays to the live evidence.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{
    replay_input_log, run_session_with_radar, ModelSource, MsawSource, QuarantineReleaseOptions,
    RegionalCliProfile, RegionalSessionOptions, SessionInput,
};
use oa_regional_session::input_log_file::evidence_path;
use std::path::PathBuf;

const SECOND: i64 = 1_000_000_000;
const REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n51\toperate\n52\tmonitor\n";

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-quarantine-log-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options() -> RegionalSessionOptions {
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
    }
}

/// Three position rows and, on line 5 of the file, one that does not parse: it is set aside
/// and waits on the flight-data quarantine queue.
fn rows() -> String {
    let mut text = String::from("OA-RS\t1\n");
    for second in 1..=3_i64 {
        let t = second * SECOND;
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{second}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t410000000\t-869990000\t10000\t100000\t0\t0\tCALLSIGN\tABC101\n",
            1
        ));
    }
    text.push_str("v1\t4000000000\t4000000000\t99\tNOPE\tx\tx\tx\tx\n");
    text
}

fn release(identity_item: u64, audit_log: PathBuf) -> QuarantineReleaseOptions {
    let identity = oa_quarantine::InputIdentity {
        source: oa_quarantine::InputSource::FlightData,
        // The session namespace of every CLI run is 1.
        source_instance: 1,
        item_id: identity_item,
    };
    QuarantineReleaseOptions {
        source: identity.source,
        identity,
        manual_handoff_ref: "manual-case-51".to_owned(),
        audit_log,
        audit_checkpoint: oa_audit_core::genesis(),
        principal_registry: oa_audit_core::parse_principal_registry(REGISTRY).unwrap(),
        registry_text: REGISTRY.to_vec(),
        principal: 51,
        time_ns: 24 * SECOND as u64,
    }
}

fn run(dir: &std::path::Path, item: u64, log: Option<&std::path::Path>) -> Result<(), String> {
    run_session_with_radar(
        SessionInput {
            bytes: rows().as_bytes(),
            radar: None,
            input_log: log,
            entry_audit: None,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options(),
        Some(&release(item, dir.join("audit.log"))),
    )
}

// REQ: OA-REG-077
#[test]
fn a_logged_release_reports_the_handoff_and_replays_from_the_log() {
    let dir = temp("logged");
    // Derivation: a row set aside is item `1 << 63 | line`; the bad row is the fifth line.
    let item = (1u64 << 63) | 5;
    let log = dir.join("input.oalog");
    run(&dir, item, Some(&log)).unwrap();
    let report = std::fs::read_to_string(dir.join("out/quarantine-maintenance.tsv")).unwrap();
    assert!(report.starts_with("OA_REGIONAL_QUARANTINE_MAINTENANCE\t1\nsource\tFlightData\n"));
    assert!(
        report.contains("\nitem_id\t9223372036854775813\n"),
        "{report}"
    );
    assert!(report.contains("\nmanual_handoff_ref\tmanual-case-51\naudit_count\t1\n"));
    let evidence = evidence_path(&log);
    let lines = std::fs::read_to_string(&evidence).unwrap();
    assert!(
        lines
            .lines()
            .any(|line| line.contains("quarantine acknowledged")),
        "{lines}"
    );
    let replayed = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(),
        Some(&evidence),
    )
    .expect("the release replays from the log alone");
    assert!(
        replayed.contains("replay matches live evidence"),
        "{replayed}"
    );

    // The same release without a log reports the same handoff.
    let free = temp("free");
    run(&free, item, None).unwrap();
    let free_report = std::fs::read_to_string(free.join("out/quarantine-maintenance.tsv")).unwrap();
    assert_eq!(free_report, report);

    // An identity that is not the queue's front is refused, logged or not.
    let wrong = temp("wrong");
    let error = run(&wrong, item + 1, Some(&wrong.join("input.oalog"))).unwrap_err();
    assert!(
        error.contains("does not match the pending quarantine front"),
        "{error}"
    );
    for path in [dir, free, wrong] {
        let _ = std::fs::remove_dir_all(path);
    }
}
