#![forbid(unsafe_code)]
//! Minimal shell commands for the bounded synthetic PVER and verified log report.
//!
//! Exit codes: 0 success; 1 refused or failed; 2 certified with exceptions; 3 not certified, or an
//! audit status that is not a verified exact checkpoint.

use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [command, status_args @ ..] if command == "techops-status" => {
            techops_status_command(status_args)
        }
        [command, mode, package_root, manifest_pin] if command == "pver" => {
            pver_command(mode, package_root, manifest_pin)
        }
        [command, path, count, tail] if command == "report" => report_command(path, count, tail),
        [command, log, count, tail, registry_path, registry_pin, principal, time_ns, service, mode, expected_path, observations_path, exceptions, max_bytes]
            if command == "certify" =>
        {
            certify_command(&CertifyArgs {
                log,
                count,
                tail,
                registry_path,
                registry_pin,
                principal,
                time_ns,
                service,
                mode,
                expected_path,
                observations_path,
                exceptions,
                max_bytes,
            })
        }
        _ => {
            usage();
            ExitCode::FAILURE
        }
    }
}

/// An argument was malformed: print the plain message and refuse.
fn refuse(message: &str) -> ExitCode {
    eprintln!("{message}");
    ExitCode::FAILURE
}

/// A command ran and failed: print the prefixed error and refuse.
fn fail(error: &str) -> ExitCode {
    eprintln!("oa-certification: {error}");
    ExitCode::FAILURE
}

fn techops_status_command(status_args: &[String]) -> ExitCode {
    let mut output = std::io::stdout().lock();
    match oa_certification::audit_status::run_techops_status(status_args, &mut output) {
        Ok(None) => ExitCode::SUCCESS,
        Ok(Some(status)) => {
            eprintln!("oa-certification: audit status is not verified: {status}");
            ExitCode::from(EXIT_NOT_CERTIFIED)
        }
        Err(error) => fail(&error),
    }
}

fn pver_command(mode: &str, package_root: &str, manifest_pin: &str) -> ExitCode {
    let mode = match mode {
        "full" => oa_certification::PverMode::Full,
        "abbreviated" => oa_certification::PverMode::Abbreviated,
        _ => {
            usage();
            return ExitCode::FAILURE;
        }
    };
    let Some(pin) = parse_digest(manifest_pin) else {
        return refuse("manifest pin must be exactly 64 lowercase hexadecimal characters");
    };
    match oa_certification::run_bound_performance(mode, Path::new(package_root), pin) {
        Err(error) => fail(&error.to_string()),
        Ok(result) => {
            print_pver(mode, &result);
            if result.passed() {
                ExitCode::SUCCESS
            } else {
                fail("synthetic PVER checks did not pass")
            }
        }
    }
}

fn print_pver(mode: oa_certification::PverMode, result: &oa_certification::PverResult) {
    println!("mode={mode:?} passed={} targets={}/{} refusals={} losses={} catalog_version={} catalog_adaptation_version={:?} catalog_sha256={} adaptation_sha256={} profile_binding_sha256={}",
        result.passed(), result.targets_passed(), result.targets_checked(), result.tracker_refusals(),
        result.tracker_loss_rows(), result.catalog_version(), result.adaptation_version(), oa_sha256::to_hex(&result.catalog_sha256()),
        digest_text(result.adaptation_sha256()), digest_text(result.profile_binding_sha256()));
    println!("tracker_config_sha256={} runner_build_claim_sha256={} runner_artifact_state={:?} runner_artifact_sha256={}", oa_sha256::to_hex(&result.tracker_config_sha256()), oa_sha256::to_hex(&result.runner_build_claim_sha256()), result.runner_artifact_state(), digest_text(result.runner_artifact_sha256()));
    for target in result.target_results() {
        let map = target.target_map;
        println!("target={} state={:?} output_time_ns={:?} position_error_um={:?} position_tolerance_um={} velocity_error_um_s={:?} velocity_tolerance_um_s={} registration_qc=target_lat_e7:{},target_lon_e7:{},expected_lat_e7:{:?},expected_lon_e7:{:?},observed_lat_e7:{:?},observed_lon_e7:{:?},expected_east_um_s:{},expected_north_um_s:{},observed_east_um_s:{:?},observed_north_um_s:{:?},east_position_residual_um:{:?},north_position_residual_um:{:?},east_velocity_residual_um_s:{:?},north_velocity_residual_um_s:{:?}", target.target_id, target.state, target.output_time_ns, target.position_error_um, target.position_tolerance_um, target.velocity_error_um_s, target.velocity_tolerance_um_s,
            map.target_lat_e7, map.target_lon_e7, map.expected_lat_e7, map.expected_lon_e7,
            map.observed_lat_e7, map.observed_lon_e7, map.expected_east_um_s, map.expected_north_um_s,
            map.observed_east_um_s, map.observed_north_um_s, map.east_position_residual_um,
            map.north_position_residual_um, map.east_velocity_residual_um_s, map.north_velocity_residual_um_s);
    }
}

fn report_command(path: &str, count: &str, tail: &str) -> ExitCode {
    let Ok(count) = count.parse::<u64>() else {
        return refuse("record count must be a nonnegative integer");
    };
    let Some(tail) = parse_digest(tail) else {
        return refuse("tail must be exactly 64 lowercase hexadecimal characters");
    };
    let checkpoint = oa_audit_core::Checkpoint { count, tail };
    match oa_certification::certification_report(Path::new(path), checkpoint) {
        Ok(report) => {
            print!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => fail(&error.to_string()),
    }
}

/// The fourteen positional arguments of `certify`, still unparsed.
struct CertifyArgs<'a> {
    log: &'a str,
    count: &'a str,
    tail: &'a str,
    registry_path: &'a str,
    registry_pin: &'a str,
    principal: &'a str,
    time_ns: &'a str,
    service: &'a str,
    mode: &'a str,
    expected_path: &'a str,
    observations_path: &'a str,
    exceptions: &'a str,
    max_bytes: &'a str,
}

/// The validated scalar arguments of `certify`.
struct CertifyScalars {
    registry_pin: oa_sha256::Digest,
    principal_id: u64,
    time_ns: u64,
    mode: oa_certification::PverMode,
    max_software_bytes: u64,
    expected_checkpoint: oa_audit_core::Checkpoint,
}

/// Parse and bound every scalar before any file is opened; the error is the message to print.
fn parse_certify_scalars(args: &CertifyArgs<'_>) -> Result<CertifyScalars, &'static str> {
    let registry_pin = parse_digest(args.registry_pin)
        .ok_or("registry pin must be exactly 64 lowercase hexadecimal characters")?;
    let principal_id = args
        .principal
        .parse::<u64>()
        .ok()
        .filter(|value| *value != 0)
        .ok_or("principal must be a nonzero unsigned integer claim")?;
    let time_ns = args
        .time_ns
        .parse::<u64>()
        .map_err(|_| "time must be unsigned nanoseconds supplied by caller")?;
    let mode = parse_mode(args.mode).ok_or("mode must be full or abbreviated")?;
    let max_software_bytes = args
        .max_bytes
        .parse::<u64>()
        .map_err(|_| "artifact cap must be an unsigned integer")?;
    if args.service.is_empty()
        || args.service.len() > 96
        || args.exceptions.len() > 1024
        || max_software_bytes == 0
        || max_software_bytes > oa_build_info::MAX_ARTIFACT_BYTES
    {
        return Err("request service, exception text, or artifact cap exceeds fixed bounds");
    }
    let expected_checkpoint =
        parse_checkpoint(args.count, args.tail).ok_or("invalid expected checkpoint")?;
    Ok(CertifyScalars {
        registry_pin,
        principal_id,
        time_ns,
        mode,
        max_software_bytes,
        expected_checkpoint,
    })
}

fn certify_command(args: &CertifyArgs<'_>) -> ExitCode {
    let scalars = match parse_certify_scalars(args) {
        Ok(scalars) => scalars,
        Err(message) => return refuse(message),
    };
    match certify_and_print(args, scalars) {
        Ok(outcome) => outcome_exit_code(outcome),
        Err(error) => fail(&error),
    }
}

/// Build the request from the local files, commit it, and print the committed record. The exit
/// code is decided by the caller only after this has returned.
fn certify_and_print(
    args: &CertifyArgs<'_>,
    scalars: CertifyScalars,
) -> Result<oa_certification::CertificationOutcome, String> {
    let registry = oa_audit_log::shell::load_principal_registry(
        Path::new(args.registry_path),
        scalars.registry_pin,
    )
    .map_err(|error| error.to_string())?;
    let authorization = oa_certification::authorize_configure_registry_claim(
        &registry,
        scalars.registry_pin,
        scalars.principal_id,
    )
    .map_err(|error| error.to_string())?;
    let expected_bytes = read_guarded(
        args.expected_path,
        oa_certification::MAX_AUTH_REGISTRY_BYTES as u64,
    )?;
    let (expected_processor_ids, expected_evidence) = parse_expected_processors(&expected_bytes)
        .map_err(|error| format!("{}: {error}", args.expected_path))?;
    let expected_inventory_sha256 = oa_sha256::sha256(&expected_bytes);
    let observations = read_guarded(
        args.observations_path,
        oa_certification::MAX_AUTH_REGISTRY_BYTES as u64,
    )?;
    let processors = parse_observations(&observations, &expected_evidence)
        .map_err(|error| format!("{}: {error}", args.observations_path))?;
    let request = oa_certification::CertificationRequest {
        authorization,
        time_ns: scalars.time_ns,
        service_id: args.service.to_owned(),
        mode: scalars.mode,
        expected_processor_ids,
        expected_inventory_sha256,
        processors,
        exceptions: args.exceptions.to_owned(),
        max_software_bytes: scalars.max_software_bytes,
    };
    let committed = oa_certification::record_certification(
        Path::new(args.log),
        scalars.expected_checkpoint,
        request,
    )
    .map_err(|error| error.to_string())?;
    print_committed(&committed)?;
    Ok(committed.outcome())
}

fn print_committed(committed: &oa_certification::CommittedCertification) -> Result<(), String> {
    let mut target_rows = [None; oa_techops::MAX_CERTIFICATION_TARGET_ROWS];
    let mut processor_rows = [None; oa_techops::MAX_CERTIFICATION_PROCESSOR_ROWS];
    let committed_view = committed
        .service_view(&mut target_rows, &mut processor_rows)
        .map_err(|error| error.to_string())?;
    let view = committed_view.view();
    let exceptions = view
        .exceptions
        .chars()
        .flat_map(char::escape_default)
        .collect::<String>();
    // A not-run record binds no catalog; its zero digest is never printed as a value.
    let catalog_sha256 = if view.catalog_version == oa_certification::PVER_NOT_RUN_VERSION {
        "absent".to_owned()
    } else {
        oa_sha256::to_hex(&view.catalog_sha256)
    };
    println!("outcome={:?} checkpoint_count={} checkpoint_tail={} audit_sequence={} audit_digest={} audit_durable=true", committed.outcome(), committed.checkpoint().count, oa_sha256::to_hex(&committed.checkpoint().tail), committed.receipt().sequence(), oa_sha256::to_hex(&committed.receipt().digest()));
    println!("techops_certification_view=committed outcome={:?} mode={:?} pver_passed={} targets={}/{} tracker_loss_rows={} tracker_refusals={} catalog_version={} catalog_sha256={} adaptation_version={:?} adaptation_state={:?} adaptation_sha256={} profile_binding_sha256={} tracker_config_sha256={} runner_build_claim_sha256={} runner_artifact_state={:?} runner_artifact_sha256={} expected_inventory_sha256={} processors_expected={} observed={} missing={} duplicate={} unexpected={} principal_id_claim={} authorization_registry_sha256={} authorization_level_claim={} time_ns_claim={} service_id={} exceptions={}",
        view.outcome, view.mode, view.pver_passed, view.targets_passed, view.targets_checked,
        view.tracker_loss_rows, view.tracker_refusals, view.catalog_version,
        catalog_sha256, view.adaptation_version,
        view.adaptation.state, digest_text(view.adaptation.sha256),
        digest_text(view.profile_binding_sha256), oa_sha256::to_hex(&view.tracker_config_sha256),
        oa_sha256::to_hex(&view.runner_build_claim_sha256), view.runner_artifact.state,
        digest_text(view.runner_artifact.sha256), oa_sha256::to_hex(&view.expected_inventory_sha256),
        view.expected_processor_count, view.observed_processor_count, view.missing_processor_count,
        view.duplicate_processor_count, view.unexpected_processor_count, view.principal_id_claim,
        oa_sha256::to_hex(&view.authorization_registry_sha256), view.authorization_level_claim,
        view.time_ns_claim, view.service_id, exceptions);
    for row in view.target_rows.iter().flatten() {
        println!("techops_target_map={row:?}");
    }
    for row in view.processor_rows.iter().flatten() {
        println!("techops_processor_evidence={row:?}");
    }
    Ok(())
}

const EXIT_CERTIFIED_WITH_EXCEPTIONS: u8 = 2;
const EXIT_NOT_CERTIFIED: u8 = 3;

/// Exit 0 only for `Certified`; a committed exception or denial is not a success.
fn outcome_exit_code(outcome: oa_certification::CertificationOutcome) -> ExitCode {
    match outcome {
        oa_certification::CertificationOutcome::Certified => ExitCode::SUCCESS,
        oa_certification::CertificationOutcome::CertifiedWithExceptions => {
            ExitCode::from(EXIT_CERTIFIED_WITH_EXCEPTIONS)
        }
        oa_certification::CertificationOutcome::NotCertified => ExitCode::from(EXIT_NOT_CERTIFIED),
    }
}

fn digest_text(value: Option<oa_sha256::Digest>) -> String {
    value.map_or_else(|| "absent".to_owned(), |digest| oa_sha256::to_hex(&digest))
}

fn usage() {
    eprintln!("usage: oa-certification pver <full|abbreviated> <g2-package-dir> <manifest-sha256> | report <log> <count> <tail-hex> | certify <log> <count> <tail-hex> <local-registry> <registry-sha256-pin> <principal-claim> <time-ns-claim> <service> <full|abbreviated> <expected-roster.tsv> <observations.tsv> <exceptions> <artifact-cap> | techops-status <audit-log> <checkpoint-config> <max-polls 1..86400> <max-records 1..65536>");
    eprintln!("exit codes: 0 success (certify: Certified; techops-status: every poll verified); 1 refused or failed; 2 certify: CertifiedWithExceptions (record committed); 3 certify: NotCertified (record committed), or techops-status: a poll was not a verified exact checkpoint");
}

fn parse_checkpoint(count: &str, tail: &str) -> Option<oa_audit_core::Checkpoint> {
    let count = count.parse::<u64>().ok()?;
    Some(oa_audit_core::Checkpoint {
        count,
        tail: parse_digest(tail)?,
    })
}

fn parse_mode(value: &str) -> Option<oa_certification::PverMode> {
    match value {
        "full" => Some(oa_certification::PverMode::Full),
        "abbreviated" => Some(oa_certification::PverMode::Abbreviated),
        _ => None,
    }
}

fn read_guarded(path: &str, cap: u64) -> Result<Vec<u8>, String> {
    if cap == 0 {
        return Err("input cap is invalid".to_owned());
    }
    if path.is_empty() || path.len() > 4096 {
        return Err("input path exceeds its fixed bound".to_owned());
    }
    let (file, declared) =
        oa_sealed::open_regular(Path::new(path)).map_err(|error| error.to_string())?;
    let before = file.metadata().map_err(|error| error.to_string())?;
    if !before.is_file() || before.len() != declared {
        return Err("guarded input descriptor identity is invalid".to_owned());
    }
    if declared > cap {
        return Err("guarded input exceeds its byte cap".to_owned());
    }
    let mut bytes =
        Vec::with_capacity(usize::try_from(declared).map_err(|_| "input size overflow")?);
    let mut bounded = file
        .try_clone()
        .map_err(|error| error.to_string())?
        .take(cap.checked_add(1).ok_or("input cap overflow")?);
    bounded
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let after = file.metadata().map_err(|error| error.to_string())?;
    let actual_bytes = u64::try_from(bytes.len()).map_err(|_| "input byte count overflow")?;
    if actual_bytes > cap || actual_bytes != declared || !same_file_stamp(&before, &after) {
        return Err("guarded input length or descriptor identity changed".to_owned());
    }
    Ok(bytes)
}

#[cfg(unix)]
fn same_file_stamp(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}

#[cfg(not(unix))]
fn same_file_stamp(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

type ExpectedEvidence = std::collections::BTreeMap<
    u32,
    (
        oa_certification::DigestEvidence,
        oa_certification::DigestEvidence,
    ),
>;

fn parse_expected_processors(bytes: &[u8]) -> Result<(Vec<u32>, ExpectedEvidence), String> {
    let text = std::str::from_utf8(bytes).map_err(|e| {
        format!(
            "expected roster line {} is not UTF-8",
            bytes
                .get(..e.valid_up_to())
                .unwrap_or(bytes)
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count()
                + 1
        )
    })?;
    let mut lines = text.lines();
    if lines.next() != Some("OA-CERT-EXPECTED-PROCESSORS-V1") {
        return Err("expected processor roster schema is unsupported".to_owned());
    }
    let mut ids = Vec::new();
    let mut expected = ExpectedEvidence::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if ids.len() >= 128 {
            return Err("expected processor roster row cap exceeded".to_owned());
        }
        let fields = line.split('\t').collect::<Vec<_>>();
        if fields.len() != 3 {
            return Err("expected processor roster row must have three fields".to_owned());
        }
        let id_text = fields.first().copied().ok_or("processor ID missing")?;
        let id = id_text.parse::<u32>().map_err(|_| "processor ID invalid")?;
        if id == 0 || id_text != id.to_string() {
            return Err("processor ID must be canonical and nonzero".to_owned());
        }
        let software = parse_evidence(
            fields
                .get(1)
                .copied()
                .ok_or("expected software digest missing")?,
        )?;
        let adaptation = parse_evidence(
            fields
                .get(2)
                .copied()
                .ok_or("expected adaptation digest missing")?,
        )?;
        if expected.insert(id, (software, adaptation)).is_some() {
            return Err("expected processor roster contains a duplicate ID".to_owned());
        }
        ids.push(id);
    }
    if ids.is_empty() {
        return Err("expected processor roster is empty".to_owned());
    }
    ids.sort_unstable();
    Ok((ids, expected))
}

fn parse_observations(
    bytes: &[u8],
    expected: &ExpectedEvidence,
) -> Result<Vec<oa_certification::ProcessorSource>, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| {
        format!(
            "observations line {} is not UTF-8",
            bytes
                .get(..e.valid_up_to())
                .unwrap_or(bytes)
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count()
                + 1
        )
    })?;
    let mut lines = text.lines();
    if lines.next() != Some("OA-CERT-OBSERVATIONS-V1") {
        return Err("processor observation schema is unsupported".to_owned());
    }
    let mut out = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if out.len() >= 128 {
            return Err("observation row cap exceeded".to_owned());
        }
        let fields = line.split('\t').collect::<Vec<_>>();
        if fields.len() != 4 {
            return Err("observation row must have four fields".to_owned());
        }
        let id_text = fields.first().copied().ok_or("processor ID missing")?;
        let id = id_text.parse::<u32>().map_err(|_| "processor ID invalid")?;
        if id == 0 || id_text != id.to_string() {
            return Err("processor ID must be canonical and nonzero".to_owned());
        }
        let (expected_software, expected_adaptation) = expected.get(&id).copied().unwrap_or((
            oa_certification::DigestEvidence::missing(),
            oa_certification::DigestEvidence::missing(),
        ));
        let software_path = fields.get(1).copied().ok_or("software path missing")?;
        let adaptation_path = fields.get(2).copied().ok_or("adaptation path missing")?;
        let adaptation_pin = fields.get(3).copied().ok_or("adaptation pin missing")?;
        if software_path.len() > 4096 || adaptation_path.len() > 4096 {
            return Err("observation path exceeds its fixed bound".to_owned());
        }
        let software_artifact_path = if software_path == "-" {
            None
        } else {
            Some(software_path.into())
        };
        let adaptation_package = if adaptation_path == "-" {
            if adaptation_pin != "-" {
                return Err("missing adaptation package must use '-' manifest pin".to_owned());
            }
            None
        } else {
            let pin = parse_digest(adaptation_pin)
                .ok_or_else(|| "adaptation manifest pin is invalid".to_owned())?;
            if pin == [0; 32] {
                return Err("adaptation manifest pin cannot be zero".to_owned());
            }
            Some((adaptation_path.into(), pin))
        };
        out.push(oa_certification::ProcessorSource {
            processor_id: id,
            expected_software,
            software_artifact_path,
            expected_adaptation,
            adaptation_package,
        });
    }
    Ok(out)
}

fn parse_evidence(value: &str) -> Result<oa_certification::DigestEvidence, String> {
    if value == "-" {
        return Ok(oa_certification::DigestEvidence::missing());
    }
    parse_digest(value)
        .map(oa_certification::DigestEvidence::present)
        .ok_or_else(|| {
            "processor digest must be '-' or 64 lowercase hexadecimal characters".to_owned()
        })
}

fn parse_digest(text: &str) -> Option<oa_sha256::Digest> {
    if text.len() != 64
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, slot) in out.iter_mut().enumerate() {
        let start = index.checked_mul(2)?;
        let end = start.checked_add(2)?;
        *slot = u8::from_str_radix(text.get(start..end)?, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;

    // REQ: OA-CERT-003, OA-CERT-008
    #[test]
    fn a_file_that_is_not_utf8_is_refused_naming_its_first_bad_line() {
        assert_eq!(
            parse_expected_processors(b"OA-CERT-EXPECTED-PROCESSORS-V1\n\xFF\n").unwrap_err(),
            "expected roster line 2 is not UTF-8"
        );
        let digest = "01".repeat(32);
        let roster = format!("OA-CERT-EXPECTED-PROCESSORS-V1\n7\t{digest}\t{digest}\n");
        let expected = parse_expected_processors(roster.as_bytes())
            .expect("roster")
            .1;
        assert_eq!(
            parse_observations(b"OA-CERT-OBSERVATIONS-V1\n\n\xC0\xAF\n\xFF\n", &expected)
                .unwrap_err(),
            "observations line 3 is not UTF-8"
        );
    }

    // REQ: OA-CERT-003, OA-CERT-008
    #[test]
    fn expected_roster_is_independent_from_observations_and_both_are_bounded() {
        let digest = "01".repeat(32);
        let input = format!(
            "OA-CERT-EXPECTED-PROCESSORS-V1\n7\t{digest}\t{digest}\n8\t{digest}\t{digest}\n"
        );
        let (ids, expected) =
            parse_expected_processors(input.as_bytes()).expect("separate expected roster");
        assert_eq!(ids, vec![7, 8]);
        let observed = b"OA-CERT-OBSERVATIONS-V1\n7\t/tmp/synthetic.bin\t-\t-\n";
        let parsed = parse_observations(observed, &expected).expect("bounded observations");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].processor_id, 7);
        assert_eq!(
            parsed[0].expected_software.state,
            oa_certification::EvidenceState::Present
        );
        assert!(parse_expected_processors(b"unknown\n").is_err());
        assert!(parse_expected_processors(b"OA-CERT-EXPECTED-PROCESSORS-V1\n7\tx\t-\n").is_err());
        assert!(parse_expected_processors(
            format!("OA-CERT-EXPECTED-PROCESSORS-V1\n7\t{digest}\t-\n7\t{digest}\t-\n").as_bytes()
        )
        .is_err());
        let unknown = parse_observations(
            b"OA-CERT-OBSERVATIONS-V1\n9\t/tmp/unknown\t-\t-\n",
            &expected,
        )
        .expect("unknown remains explicit");
        assert_eq!(
            unknown[0].expected_software.state,
            oa_certification::EvidenceState::Missing
        );
    }
}
