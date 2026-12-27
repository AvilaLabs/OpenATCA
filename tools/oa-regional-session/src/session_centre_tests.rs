//! A session of a facility takes the flights of its own center (OA-REG-136).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::input_log::LogInput;
use crate::input_log_codec::{Dec, Enc};
use crate::input_log_file::FileLog;
use crate::runtime::state_part::{flight_state_decode, flight_state_encode};
use crate::runtime::{regional_new, RegionalRuntime};
use crate::surveillance::{SurveillanceConfig, SECOND_NS};

/// A runtime on an adaptation compiled for `artcc`, built as a session and a replay of its log build
/// theirs.
fn adapted(artcc: &str) -> RegionalRuntime {
    let model = oa_airspace::model::empty_model(oa_airspace::model::Meta {
        nasr_effective: 20_261_029,
        cifp_cycle: 2611,
        artcc: artcc.to_owned(),
        buffer_m: 92_600,
        nasr_sha256: [0x11; 32],
        cifp_sha256: [0x22; 32],
    });
    let sha = oa_sha256::sha256(&oa_airspace::snapshot::encode(&model).unwrap());
    let cfg = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 180.0,
    };
    regional_new(model, sha, *b"ZAU1", cfg).unwrap()
}

/// The strip's line of a feed that is all of another center.
const NO_PLAN: &str = "NO FLIGHT PLAN OF CENTER ZJX - CHECK THE FLIGHT FEED - REPORT TO TECHNICIAN";

/// One cutoff with a track and the flight data of its plan from `centre`: how many plans of the
/// session's own center the frame has, and whether its strip says that it has none.
fn step(
    runtime: &mut RegionalRuntime,
    log: &mut FileLog,
    second: i64,
    centre: &str,
) -> (u32, bool) {
    let ns = second * SECOND_NS;
    let head = |seq: u8, source: &str| {
        format!(
            "v1\t{ns}\t{ns}\t{seq}\t{source}\t{:032}\tABC101\t{centre}",
            1
        )
    };
    let rows = [
        format!(
            "{}\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tABC101",
            head(1, "SURVEILLANCE")
        ),
        format!("{}\tFLIGHT\tPLAN\tPLAN00000001\t2", head(2, "FLIGHT")),
        format!(
            "{}\tFLIGHT\tIDENTITY\tABC101\tKAAA\tKBBB",
            head(3, "FLIGHT")
        ),
    ];
    let events = rows.map(|row| crate::input::parse_event_line(&row).unwrap());
    let batch = crate::ReceiptBatch {
        receipt_ns: ns,
        source_clock_regressions: 0,
        events: events.to_vec(),
        route_text: Default::default(),
    };
    let stamp = crate::entry_audit::Stamp::default();
    let applied = log
        .apply_strict(runtime, &LogInput::Step { batch, stamp })
        .unwrap();
    let frame = applied.frame.unwrap();
    let own = frame
        .flight_correlation
        .available_flight_views_for_runtime_centre;
    let told = crate::surveillance::surveillance_strip_notices(&runtime.surveillance)
        .iter()
        .any(|(_, text)| text == NO_PLAN);
    (own, told)
}

/// The start of a live session with its log, as the console and the served engine start one.
fn start(runtime: &mut RegionalRuntime, name: &str) -> (std::path::PathBuf, FileLog) {
    let name = format!("oa-centre-{name}-{}", std::process::id());
    let dir = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let model = crate::runtime::regional_adaptation_sha256(runtime);
    let mut log = FileLog::create(&dir.join("run.oalog"), model).unwrap();
    crate::session_rules::set_session_separation(runtime, Some(&mut log), None).unwrap();
    crate::input_log_audit::start(&mut log, runtime).unwrap();
    crate::operator::start_entry_audit_at(runtime, Some(&mut log), &dir.join("chain.tsv")).unwrap();
    (dir, log)
}

// Derivation: an adaptation for ZJX and the flight data of ZJX, which the feed calls ZJX. The one
// plan is the session's own, and a replay of the session's log comes to the same frames.
// REQ: OA-REG-136
#[test]
fn a_session_of_a_facility_has_the_plans_of_its_own_center() {
    let mut runtime = adapted("ZJX");
    let (dir, mut log) = start(&mut runtime, "own");
    assert_eq!(step(&mut runtime, &mut log, 1, "ZJX"), (1, false));
    assert_eq!(log.finish().stop, None);
    let path = dir.join("run.oalog");
    let evidence = crate::input_log_file::evidence_path(&path);
    let msaw = crate::cli::MsawSource::Disabled;
    let replayed =
        crate::cli::replay_runtime_log(adapted("ZJX"), &path, &msaw, Some(evidence.as_path()));
    assert!(replayed.is_ok(), "{replayed:?}");
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: a log that names rules 9 is of a session that ran under ZAU1 whatever its adaptation,
// so a replay has the plans of ZAU1 and none of ZJX. One that names these rules has it the other way.
// REQ: OA-REG-136
#[test]
fn a_replay_of_a_log_of_earlier_rules_keeps_the_center_zau1() {
    for (number, centre, own) in [
        (9, "ZAU1", 1),
        (9, "ZJX", 0),
        (crate::session_rules::PRESENT, "ZAU1", 0),
        (crate::session_rules::PRESENT, "ZJX", 1),
    ] {
        let mut runtime = adapted("ZJX");
        let name = format!("oa-centre-rules-{number}-{centre}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let model = crate::runtime::regional_adaptation_sha256(&runtime);
        let mut log = FileLog::create(&dir.join("run.oalog"), model).unwrap();
        log.apply_strict(&mut runtime, &LogInput::SessionRules { number })
            .unwrap();
        let (seen, _) = step(&mut runtime, &mut log, 1, centre);
        assert_eq!(seen, own, "rules {number}, {centre}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

// Derivation: the feed gives ZTL alone to a session of ZJX, so no plan is its own and the strip says
// so; one plan of ZJX ends it.
// REQ: OA-REG-136
#[test]
fn a_feed_of_another_center_alone_is_told_on_the_strip() {
    let mut runtime = adapted("ZJX");
    let (dir, mut log) = start(&mut runtime, "other");
    assert_eq!(step(&mut runtime, &mut log, 1, "ZTL"), (0, true));
    assert_eq!(step(&mut runtime, &mut log, 2, "ZJX"), (1, false));
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the state of a session of ZJX is read by a runtime new for the same adaptation, which
// has no center of its own yet, and not by one of another facility.
// REQ: OA-REG-136, OA-REG-150
#[test]
fn a_state_gives_its_center_to_a_runtime_of_the_same_facility_only() {
    let mut runtime = adapted("ZJX");
    let (dir, mut log) = start(&mut runtime, "state");
    step(&mut runtime, &mut log, 1, "ZJX");
    let mut written = Enc::new();
    flight_state_encode(&runtime, &mut written).unwrap();
    let mut same = adapted("ZJX");
    assert!(flight_state_decode(&mut same, &mut Dec::new(&written.bytes)).is_ok());
    assert_eq!(crate::runtime::regional_centre_text(&same), "ZJX");
    let refused = flight_state_decode(&mut adapted("ZTL"), &mut Dec::new(&written.bytes));
    assert!(refused.unwrap_err().text().contains("centre"));
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: an adaptation that names no facility code begins no session.
// REQ: OA-REG-136
#[test]
fn an_adaptation_that_names_no_facility_code_starts_no_session() {
    let mut runtime = adapted("ZJX-1");
    assert!(crate::session_rules::set_session_separation(&mut runtime, None, None).is_err());
}
