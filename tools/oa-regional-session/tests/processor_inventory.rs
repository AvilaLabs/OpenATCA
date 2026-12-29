#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_adapt::local_inventory::{verify_local_startup, LocalInventoryStatus};
use oa_adapt::manifest::{
    issue_new_package, verify_current, write_new_package, ChangeClass, IssueComponents,
    IssueRequest,
};
use oa_airspace::model::{
    bit_push, boundary_source, edge_interp, empty_model, level, stratum, time_code, Meta, PosE7,
    SegIx, Span, StrIx, VertexIx, ALT_NONE,
};
use oa_airspace::snapshot::encode;
use oa_regional_session::cli::{
    run_session_with_profile_options, ModelSource, MsawSource, RegionalCliProfile,
};
use oa_regional_session::processor_inventory::check_active_runtime_adaptation;
use oa_regional_session::runtime::{
    regional_adaptation_sha256, regional_new_from_issued_package, DEFAULT_REGIONAL_RUN_PROFILE,
};
use oa_regional_session::surveillance::SurveillanceConfig;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn fresh(label: &str) -> PathBuf {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "oa-regional-techops-{label}-{}-{id}",
        std::process::id()
    ))
}

/// A model of nothing but its center's boundary, a square about 44 N, 93 W.
fn snapshot(buffer_m: u32) -> Vec<u8> {
    let mut model = empty_model(Meta {
        nasr_effective: 20_261_029,
        cifp_cycle: 2611,
        artcc: "ZAU".to_owned(),
        buffer_m,
        nasr_sha256: [0x11; 32],
        cifp_sha256: [0x22; 32],
    });
    for (lat, lon) in [(46, -95), (46, -91), (42, -91), (42, -95)] {
        model.vertices.push(PosE7 {
            lat: lat * 10_000_000,
            lon: lon * 10_000_000,
        });
    }
    model.strings.text.push_str("ZAU");
    model.strings.offsets.push(3);
    let b = &mut model.boundaries;
    b.source.push(boundary_source::NASR_ARB);
    b.stratum.push(stratum::ARTCC_LOW);
    b.edge_interp.push(edge_interp::UNKNOWN);
    b.multiple.push(0);
    b.facility.push(StrIx::new(0));
    b.name.push(StrIx::new(0));
    b.floor_ft.push(ALT_NONE);
    b.ceiling_ft.push(ALT_NONE);
    b.vertices.push(Span {
        start: VertexIx::new(0),
        len: 4,
    });
    b.segs.push(Span {
        start: SegIx::new(0),
        len: 0,
    });
    bit_push(&mut b.floor_agl, false);
    bit_push(&mut b.ceiling_agl, false);
    b.time_code.push(time_code::UNKNOWN);
    b.level.push(level::UNKNOWN);
    bit_push(&mut b.incomplete, false);
    encode(&model).expect("synthetic model snapshot")
}

fn normalized_input() -> Vec<u8> {
    b"OA-RS\t1\nv1\t1000000000\t1000000000\t1\tSURVEILLANCE\t00000000000000000000000000000000\tABC101\tZAU1\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\n".to_vec()
}

fn config() -> SurveillanceConfig {
    SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 180.0,
    }
}

/// Facility ZAU preset: default volume 3 NM = 5556 m and 1000 ft over the whole globe.
const CA_PRESET: &[u8] = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\n";

/// Issues a v3 package with `CA_PRESET` on top of a legacy package, returning its root and pin.
fn issue_with_preset(label: &str, buffer_m: u32, change_ref: &str) -> (PathBuf, [u8; 32]) {
    let legacy_root = fresh(&format!("{label}-legacy"));
    let legacy_pin = write_new_package(
        &legacy_root,
        &snapshot(buffer_m),
        "legacy",
        "ZAU",
        change_ref,
    )
    .expect("create legacy synthetic package");
    let root = fresh(label);
    let (_, pin) = issue_new_package(
        &root,
        &IssueComponents {
            snapshot: &snapshot(buffer_m),
            ca_preset: Some(CA_PRESET),
            ..IssueComponents::default()
        },
        &IssueRequest {
            release: "issued-1",
            facility: "ZAU",
            change_ref,
            previous_root: &legacy_root,
            previous_manifest_sha256: legacy_pin,
            change_class: ChangeClass::Initial,
            issuer_principal_id: "issuer-1",
            approver_principal_id: "approver-2",
            reason: "synthetic issue",
        },
    )
    .expect("issue package with CA preset");
    let _ = fs::remove_dir_all(legacy_root);
    (root, pin)
}

fn run_issued(
    package_root: &std::path::Path,
    pin: [u8; 32],
    processor_id: u32,
    out: &std::path::Path,
) -> Result<(), String> {
    run_session_with_profile_options(
        &normalized_input(),
        out,
        &ModelSource::IssuedPackage {
            root: package_root.to_path_buf(),
            expected_manifest_sha256: pin,
            processor_id,
        },
        &MsawSource::Disabled,
        None,
        RegionalCliProfile::Default,
    )
}

// REQ: OA-ADAPT-003, OA-TECHOPS-001, OA-TECHOPS-002, OA-MIG-502
#[test]
fn actual_cli_startup_and_runtime_emit_timestamped_processor_report() {
    let output = fresh("cli-output");
    let (package_root, pin) = issue_with_preset("cli-package", 92_600, "I1I2-CLI-1");

    run_issued(&package_root, pin, 17, &output).expect("issued runtime completes");

    let report = fs::read_to_string(output.join("processor-report.tsv")).expect("processor report");
    assert!(report.contains("phase\tOBSERVED\tSTARTUP"));
    assert!(report.contains("phase\tOBSERVED\tON_DEMAND"));
    assert!(report.contains("observed_at_unix_ns\tOBSERVED\t"));
    assert!(report.contains("loaded_runtime_model_snapshot_sha256\tOBSERVED\t"));
    assert!(report.contains("verified_component_coverage\tOBSERVED\tmodel_snapshot_only"));
    assert!(report.contains("other_loaded_components\tUNAVAILABLE\t"));
    assert!(report.contains("ca_configuration_state\tUNAVAILABLE\t"));
    assert!(report.contains("composite_adaptation_status\tUNAVAILABLE\t"));
    assert!(report.contains("disk_adaptation_sha256\tOBSERVED\t"));
    assert!(report.contains("processor_identity\tUNAVAILABLE\t"));
    assert!(report.contains("model_snapshot_status\tOBSERVED\tMatch"));
    assert!(output.join("COMPLETE").exists());

    // The scope started over the package's own center, not where an unpackaged run does
    // (OA-MIG-502): without the rule these lines name 41 N, 87 W.
    let settings = fs::read_to_string(output.join("settings.tsv")).expect("run settings");
    assert!(settings.contains("\ncentre_lat_e7\t440000000\n"));
    assert!(settings.contains("\ncentre_lon_e7\t-930000000\n"));

    // The run settings show what conflict alert ran with: the preset's 5556 m and 1000 ft, the
    // 120 s look-ahead, the preset source and the digest of the exact preset bytes.
    let settings = fs::read_to_string(output.join("settings.tsv")).expect("run settings");
    assert!(settings.contains("\nCA_h_m\t5556\n"));
    assert!(settings.contains("\nCA_v_ft\t1000\n"));
    assert!(settings.contains("\nCA_lookahead_ns\t120000000000\n"));
    assert!(settings.contains("\nCA_source\tpreset\n"));
    assert!(settings.contains(&format!(
        "\nCA_preset_sha256\t{}\n",
        oa_sha256::to_hex(&oa_sha256::sha256(CA_PRESET))
    )));

    let _ = fs::remove_dir_all(package_root);
    let _ = fs::remove_dir_all(output);
}

// REQ: OA-CA-036, OA-ADAPT-003
#[test]
fn issued_package_without_a_ca_preset_refuses_startup_and_writes_no_complete_run() {
    let package_root = fresh("no-preset-package");
    let legacy_root = fresh("no-preset-legacy");
    let output = fresh("no-preset-output");
    let legacy_pin = write_new_package(
        &legacy_root,
        &snapshot(92_600),
        "legacy",
        "ZAU",
        "I1I2-CLI-NOPRESET",
    )
    .expect("create legacy base");
    let (_, pin) = issue_new_package(
        &package_root,
        &IssueComponents {
            snapshot: &snapshot(92_600),
            ..IssueComponents::default()
        },
        &IssueRequest {
            release: "issued-1",
            facility: "ZAU",
            change_ref: "I1I2-CLI-NOPRESET",
            previous_root: &legacy_root,
            previous_manifest_sha256: legacy_pin,
            change_class: ChangeClass::Initial,
            issuer_principal_id: "issuer-1",
            approver_principal_id: "approver-2",
            reason: "synthetic initial issue",
        },
    )
    .expect("issue package without a CA preset");

    let error = run_issued(&package_root, pin, 20, &output)
        .expect_err("a package without a CA preset must not start a session");
    assert_eq!(
        error,
        "issued package carries no CA preset; conflict alert will not start on development settings"
    );
    assert!(!output.join("COMPLETE").exists());

    let _ = fs::remove_dir_all(package_root);
    let _ = fs::remove_dir_all(legacy_root);
    let _ = fs::remove_dir_all(output);
}

// REQ: OA-AUDIT-016, OA-ADAPT-003
// Derivation: a package made by `oa-adapt package` verifies against its own pin but has no issue
// record; the session must refuse to start from it and write the startup refusal report.
#[test]
fn unissued_package_refuses_cli_startup_and_writes_fault_report() {
    let package_root = fresh("unissued-package");
    let output = fresh("unissued-output");
    let pin = write_new_package(
        &package_root,
        &snapshot(92_600),
        "legacy",
        "ZAU",
        "UNISSUED-1",
    )
    .expect("create unissued package");
    let verified = verify_current(&package_root, pin).expect("offline verify reads it");
    let refused = regional_new_from_issued_package(
        verified,
        *b"ZAU1",
        config(),
        DEFAULT_REGIONAL_RUN_PROFILE,
    )
    .err();
    assert_eq!(
        refused.as_deref(),
        Some("package has no issue record; startup needs an issued package")
    );

    let error = run_issued(&package_root, pin, 21, &output)
        .expect_err("a package with no issue record must not start a session");
    assert_eq!(
        error,
        "the adaptation package has no issue record; no model activated"
    );
    let report = fs::read_to_string(output.join("processor-report.tsv")).expect("fault report");
    assert!(report.contains("status\tFAULT\tSTARTUP_VERIFICATION_REFUSED"));
    assert!(report.ends_with(oa_regional_session::processor_inventory::NOT_ISSUED_LINE));
    assert!(!output.join("COMPLETE").exists());
    // A package refused for another reason does not say so.
    let other = fresh("unissued-other-pin");
    let error = run_issued(&package_root, [7; 32], 21, &other).expect_err("another pin");
    assert!(!error.contains("issue record"), "{error}");
    let report = fs::read_to_string(other.join("processor-report.tsv")).expect("fault report");
    assert!(!report.contains("issue_record"));

    let _ = fs::remove_dir_all(other);
    let _ = fs::remove_dir_all(package_root);
    let _ = fs::remove_dir_all(output);
}

// REQ: OA-ADAPT-003, OA-TECHOPS-001, OA-TECHOPS-002
#[test]
fn wrong_independent_pin_refuses_cli_startup_and_writes_fault_report() {
    let package_root = fresh("wrong-pin-package");
    let output = fresh("wrong-pin-output");
    let pin = write_new_package(
        &package_root,
        &snapshot(92_600),
        "issued-1",
        "ZAU",
        "I1I2-CLI-2",
    )
    .expect("create synthetic package");

    let result = run_issued(&package_root, [0x44; 32], 18, &output);
    assert!(result
        .expect_err("mismatched independent pin refuses activation")
        .contains("no model activated"));
    let report = fs::read_to_string(output.join("processor-report.tsv")).expect("fault report");
    assert!(report.contains("phase\tSTARTUP_REFUSED"));
    assert!(report.contains("loaded_runtime_model_snapshot_sha256\tUNAVAILABLE"));
    assert!(report.contains("status\tFAULT\tSTARTUP_VERIFICATION_REFUSED"));
    assert!(!output.join("COMPLETE").exists());

    let _ = fs::remove_dir_all(package_root);
    let _ = fs::remove_dir_all(output);
    let _ = pin;
}

// REQ: OA-ADAPT-003, OA-TECHOPS-001, OA-TECHOPS-002
#[test]
fn on_demand_disk_replacement_reports_mismatch_and_keeps_loaded_runtime_model() {
    let next_root = fresh("replacement-next");
    let (package_root, pin) = issue_with_preset("replacement-package", 92_600, "I1I2-REPLACE-1");
    let (verified, activation) =
        verify_local_startup(&package_root, pin, 19).expect("baseline startup verifies");
    let original_fingerprint = verified.identity().snapshot_sha256;
    let runtime = regional_new_from_issued_package(
        verified,
        *b"ZAU1",
        config(),
        DEFAULT_REGIONAL_RUN_PROFILE,
    )
    .expect("runtime consumes verified package model");
    assert_eq!(regional_adaptation_sha256(&runtime), original_fingerprint);

    let (_, next_pin) = issue_new_package(
        &next_root,
        &IssueComponents {
            snapshot: &snapshot(92_601),
            ca_preset: Some(CA_PRESET),
            ..IssueComponents::default()
        },
        &IssueRequest {
            release: "issued-2",
            facility: "ZAU",
            change_ref: "I1I2-REPLACE-2",
            previous_root: &package_root,
            previous_manifest_sha256: pin,
            change_class: ChangeClass::FieldChange,
            issuer_principal_id: "issuer-1",
            approver_principal_id: "approver-2",
            reason: "synthetic field change",
        },
    )
    .expect("issue replacement package");
    fs::copy(
        next_root.join("manifest.oag2"),
        package_root.join("manifest.oag2"),
    )
    .expect("replace disk manifest");
    fs::copy(
        next_root.join("airspace.snapshot"),
        package_root.join("airspace.snapshot"),
    )
    .expect("replace disk snapshot");
    fs::copy(
        next_root.join("ca-preset.oaca"),
        package_root.join("ca-preset.oaca"),
    )
    .expect("replace disk CA preset");

    let report =
        check_active_runtime_adaptation(&runtime, &activation, Some(1_795_000_000_123_456_789))
            .expect("on-demand check runs against retained activation");
    assert_eq!(report.status, LocalInventoryStatus::IssuedManifestMismatch);
    assert_eq!(report.loaded_adaptation_sha256, original_fingerprint);
    assert_eq!(
        report.disk_adaptation_sha256,
        Some(
            verify_current(&next_root, next_pin)
                .expect("replacement verifies")
                .identity()
                .snapshot_sha256
        )
    );
    assert_eq!(regional_adaptation_sha256(&runtime), original_fingerprint);

    let _ = fs::remove_dir_all(package_root);
    let _ = fs::remove_dir_all(next_root);
}

// REQ: OA-TECHOPS-001, OA-TECHOPS-002
#[test]
fn old_unpinned_replay_path_publishes_unavailable_not_a_processor_match() {
    let output = fresh("unpinned-output");
    run_session_with_profile_options(
        &normalized_input(),
        &output,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        RegionalCliProfile::Default,
    )
    .expect("synthetic replay completes");
    let report =
        fs::read_to_string(output.join("processor-report.tsv")).expect("unavailable report");
    assert!(report.contains("phase\tUNAVAILABLE"));
    assert!(report.contains("issued_manifest_sha256\tUNAVAILABLE"));
    assert!(report.contains("status\tUNAVAILABLE"));
    assert!(output.join("COMPLETE").exists());
    let _ = fs::remove_dir_all(output);
}
