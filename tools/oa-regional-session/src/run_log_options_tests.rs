//! Every option of `run` that writes a record before the first cutoff, alone, with each other one
//! and with all of them: the log of the run replays to the evidence of the run (OA-REG-077). The
//! order of the records is fixed by the program, so a pair of options is a pair of records in the
//! one order they can be in.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::cli::{
    replay_runtime, replay_runtime_log, run_session_with_radar, DisplayOptions, ModelSource,
    MsawSource, QuarantineReleaseOptions, RegionalCliProfile, RegionalSessionOptions, SessionInput,
};
use crate::input_log_file::evidence_path;
use crate::radar_fusion::RadarFusionOptions;
use crate::radar_input::{serialize_row, RadarRow, RadarSide, SITES_HEADER};
use std::path::{Path, PathBuf};

const SECOND: i64 = 1_000_000_000;
const REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n51\toperate\n52\tmonitor\n";
const CRDA: &[u8] = b"pair\nmode tie\napproach A lat_e7=413000000 lon_e7=-860000000 course_mdeg=270000 length_m=5000 half_width_m=500 floor_ft=-2000 ceiling_ft=60000\napproach B lat_e7=413050000 lon_e7=-860000000 course_mdeg=330000 length_m=5000 half_width_m=500 floor_ft=-2000 ceiling_ft=60000\n";
const WAKE: &[u8] = b"caution_margin_m 926\nfinal 27 lat_e7=413000000 lon_e7=-860000000 course_mdeg=270000 length_m=19000 half_width_m=500 floor_ft=0 ceiling_ft=20000\n";

/// The options of `run` that log something before the first cutoff, and the two that change what
/// a log's chain holds.
const OPTIONS: [&str; 14] = [
    "--entry-audit",
    "--crda-config",
    "--code-bank",
    "--radar-fusion",
    "--radar-registration",
    "--primary-paths",
    "--wake-config",
    "--sua-file",
    "--position-profile",
    "--separation-config",
    "--synthetic-msaw",
    "--route-limit-m",
    "--performance",
    "--quarantine-release-source",
];

/// The example recording, or its first three seconds for a set of a few options, with its controller
/// entries only when there is a chain to record them on. With radar, a second north marker of the
/// one site. With a release, three positions in place of the example, whose own rows also wait to be
/// released, and a last row that does not parse: the number of the last line is that row's.
fn recording(dir: &Path, on: &[&str]) -> (String, u64) {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv");
    let source = String::from_utf8(oa_sealed::read(example).unwrap()).unwrap();
    let mut text = if on.contains(&"--radar-fusion") {
        let sites =
            format!("{SITES_HEADER}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t5\t200\t0.000\t0.00000\n");
        std::fs::write(dir.join("sites.tsv"), &sites).unwrap();
        let digest = oa_sha256::to_hex(&oa_sha256::sha256(sites.as_bytes()));
        format!("OA-RS\t2\nRADAR_SITES\t{digest}\tsites.tsv\n{}\n", marker())
    } else {
        "OA-RS\t1\n".to_owned()
    };
    if on.contains(&"--quarantine-release-source") {
        for second in 1..=3 {
            let t = second * SECOND;
            text.push_str(&format!("v1\t{t}\t{t}\t{second}\tSURVEILLANCE\t00000000000000000000000000000001\tABC101\tZAU1\tPOS\t410000000\t-869990000\t10000\t100000\t0\t0\tCALLSIGN\tABC101\n"));
        }
        text.push_str("v1\t4000000000\t4000000000\t99\tNOPE\tx\tx\tx\tx\n");
    } else {
        let last = if on.len() > 3 { i64::MAX } else { 3 * SECOND };
        for line in source.lines().skip(1) {
            let receipt = line.split('\t').nth(2).unwrap().parse::<i64>().unwrap();
            let command = line.contains("\tCOMMAND\t");
            if receipt <= last && (!command || on.contains(&"--entry-audit")) {
                text.push_str(line);
                text.push('\n');
            }
        }
    }
    let lines = u64::try_from(text.lines().count()).unwrap();
    (text, lines)
}

/// A north marker of the site at half a second.
fn marker() -> String {
    use oa_asterix::{encode_block, ms_to_time128, Block, SourceId};
    let record = oa_asterix::cat034::Cat034 {
        source: SourceId { sac: 1, sic: 0 },
        message_type: oa_asterix::cat034::NORTH_MARKER,
        time_of_day: Some(ms_to_time128(500)),
        ..Default::default()
    };
    serialize_row(&RadarRow {
        receipt_ns: SECOND / 2,
        sac: 1,
        sic: 0,
        block: encode_block(&Block::Cat034(vec![record])).unwrap(),
    })
}

fn options(on: &[&str]) -> RegionalSessionOptions {
    let given = |name: &str| on.contains(&name);
    RegionalSessionOptions {
        profile: RegionalCliProfile::Default,
        recorded_hour: None,
        review_view: None,
        display: DisplayOptions {
            frame_size: None,
            position: given("--position-profile").then_some(
                oa_scope_replay::position::PositionSettings {
                    pitch_um: 350,
                    distance_mm: 500,
                    brightness_pct: None,
                },
            ),
        },
        route_conform: given("--route-limit-m").then_some(
            crate::route_conform::RouteConformSetup {
                limit_mm: 1_852_000,
                raise_after: 2,
                clear_after: 2,
                gap_s: 3_600,
                work_cap: 1_000,
            },
        ),
        crda: given("--crda-config").then(|| crate::crda_session::parse_config(CRDA).unwrap()),
        mci: None,
        code_bank: given("--code-bank")
            .then(|| crate::code_bank_session::parse_bank_file(b"RANGE 4001 4002\n").unwrap()),
        sua: given("--sua-file").then(|| crate::sua::parse_file(b"ALL\nEXPIRE 1\n").unwrap()),
        wake: given("--wake-config").then(|| crate::wake_session::parse_config(WAKE).unwrap()),
        separation: given("--separation-config")
            .then(crate::separation_mode::SeparationSettings::default),
    }
}

fn release(dir: &Path, line: u64) -> QuarantineReleaseOptions {
    let source = oa_quarantine::InputSource::FlightData;
    QuarantineReleaseOptions {
        source,
        identity: oa_quarantine::InputIdentity {
            source,
            source_instance: 1,
            // A row that was set aside is the item `1 << 63 | line`.
            item_id: (1 << 63) | line,
        },
        manual_handoff_ref: "manual-case-51".to_owned(),
        audit_log: dir.join("release.log"),
        audit_checkpoint: oa_audit_core::genesis(),
        principal_registry: oa_audit_core::parse_principal_registry(REGISTRY).unwrap(),
        registry_text: REGISTRY.to_vec(),
        principal: 51,
        time_ns: 24_000_000_000,
    }
}

/// Runs with the options `on` and replays the log with the same options. A log with radar needs the
/// site table, which the replay is given as the library is (OA-REG-098).
fn run_and_replay(dir: &Path, on: &[&str]) -> Result<String, String> {
    let given = |name: &str| on.contains(&name);
    let (text, last_line) = recording(dir, on);
    let mut radar: Option<RadarSide> =
        crate::radar_input::prepare(text.as_bytes(), &dir.join("in.tsv"))?;
    let fusion = given("--radar-fusion").then_some(
        RadarFusionOptions::new(given("--radar-registration"))
            .with_primary_paths(given("--primary-paths")),
    );
    if let Some(side) = radar.as_mut() {
        side.set_fusion(fusion);
    }
    let safety = if given("--synthetic-msaw") {
        MsawSource::Synthetic
    } else {
        MsawSource::Disabled
    };
    let performance = given("--performance")
        .then(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-performance.tsv"));
    let (log, chain) = (dir.join("run.oalog"), dir.join("entries.log"));
    let released = given("--quarantine-release-source").then(|| release(dir, last_line));
    run_session_with_radar(
        SessionInput {
            bytes: text.as_bytes(),
            radar: radar.as_ref(),
            input_log: Some(&log),
            entry_audit: given("--entry-audit").then_some(chain.as_path()),
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &safety,
        performance.as_deref(),
        options(on),
        released.as_ref(),
    )
    .map_err(|error| format!("the run: {error}"))?;
    let mut runtime = replay_runtime(&ModelSource::Synthetic, &safety, options(on))?;
    if let (Some(side), Some(fusion)) = (radar.as_ref(), fusion) {
        crate::runtime::regional_attach_radar(
            &mut runtime,
            side.sites(),
            side.sites_sha256(),
            fusion,
        )?;
    }
    replay_runtime_log(runtime, &log, &safety, Some(&evidence_path(&log)))
}

/// The sets of options tried: each alone, each pair, all but one, and all.
fn sets() -> Vec<Vec<&'static str>> {
    let mut sets = vec![OPTIONS.to_vec()];
    for (at, one) in OPTIONS.iter().enumerate() {
        sets.push(vec![one]);
        sets.push(OPTIONS.iter().copied().filter(|o| o != one).collect());
        for other in OPTIONS.iter().skip(at + 1) {
            sets.push(vec![one, other]);
        }
    }
    // Registration and primary paths are options of the fusion.
    for set in &mut sets {
        let radar = ["--radar-registration", "--primary-paths"];
        if radar.iter().any(|o| set.contains(o)) && !set.contains(&"--radar-fusion") {
            set.push("--radar-fusion");
        }
    }
    sets
}

// Derivation: with `--entry-audit` the log's first record starts the chain, and a session given a
// wake config looked for its record before the first record that is not one of a run's start. The
// chain was not among those, so the run's own log was refused at record 0. Every other pair is
// here so that the next one is found by the test.
// REQ: OA-REG-077, OA-AUDIT-017, OA-DSP-155
#[test]
fn the_log_of_a_run_replays_with_any_two_of_the_options_that_log_a_record_at_the_start() {
    let base = std::env::temp_dir().join(format!("oa-run-options-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let mut failed = Vec::new();
    let sets = sets();
    assert_eq!(sets.len(), 1 + 2 * 13 + 13 * 12 / 2);
    for (n, on) in sets.iter().enumerate() {
        let dir: PathBuf = base.join(n.to_string());
        std::fs::create_dir(&dir).unwrap();
        match run_and_replay(&dir, on) {
            Ok(said) if said.starts_with("replay matches live evidence") => {}
            Ok(said) => failed.push(format!("{on:?}: {said}")),
            Err(why) => failed.push(format!("{on:?}: {why}")),
        }
        let _ = std::fs::remove_dir_all(dir);
    }
    let _ = std::fs::remove_dir_all(base);
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
