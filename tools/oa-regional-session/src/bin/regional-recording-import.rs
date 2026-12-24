#![forbid(unsafe_code)]
//! Bounded recorded OAF to OA-RS importer and create-new evidence publisher (shell, B1/B3/C6).
//!
//! Program class: offline tool (it converts recordings into session input files).

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use oa_audit_log::offline::{plain, record_offline};
use oa_regional_session::recordings_cli::{
    convert_recorded_hour_window_scoped, convert_recordings, validate_recorded_hour_window,
    WindowRecordingCliOutput, MAX_WINDOW_OUTPUT_BYTES,
};
use oa_regional_session::recordings_reader::{
    RecordingInput, RecordingSource, MAX_RECORDING_FRAMES, MAX_RECORDING_INPUT_BYTES,
    MAX_RECORDING_STREAMS,
};
use oa_regional_session::recordings_stream::{
    NormalizedStreamSummary, MAX_H2_EXPANDED_INPUT_BYTES, MAX_H2_FRAME_WORK_UNITS,
    MAX_H2_INPUT_FRAMES, MAX_H2_INPUT_STREAMS, MAX_H2_PHYSICAL_INPUT_BYTES,
};
use oa_regional_session::session::{MAX_EVENTS_PER_RECEIPT, MAX_SESSION_EVENTS};
use oa_regional_session::surveillance::{MAX_FRAMES, MAX_FRAME_GAP_NS};

const MAX_NORMALIZED_BYTES: usize = 16 * 1024 * 1024;
const MAX_PROVENANCE_BYTES: usize = 32 * 1024 * 1024;
const MAX_QUARANTINE_BYTES: usize = 64 * 1024 * 1024;
const MAX_REPORT_BYTES: usize = 64 * 1024;
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const MAX_EXECUTABLE_BYTES: u64 = 128 * 1024 * 1024;
const HASH_CHUNK_BYTES: usize = 64 * 1024;
/// Exit status of an import that wrote its evidence but lost data to a cap or to the
/// source-after-receipt rule: never the success status, and distinct from a refused run (2).
const EXIT_INCOMPLETE: i32 = 3;

/// The report and manifest line that states whether the import lost data, and why.
fn import_status(reasons: &[String]) -> String {
    if reasons.is_empty() {
        "import_status\tOK\n".to_owned()
    } else {
        format!("import_status\tINCOMPLETE\t{}\n", reasons.join(";"))
    }
}

/// The marker file that closes an evidence bundle; an incomplete import never carries the
/// complete marker.
fn marker_name(
    reasons: &[String],
    complete: &'static str,
    incomplete: &'static str,
) -> &'static str {
    if reasons.is_empty() {
        complete
    } else {
        incomplete
    }
}

// A7.2: cold shell command-line values, with at most thirty-two source paths.
struct Arguments {
    inputs: Vec<RecordingInput>,
    centre: Option<[u8; 4]>,
    output: Option<PathBuf>,
    window: Option<(i64, i64)>,
    flight_centre_scope: Option<[u8; 4]>,
    radar: Option<RadarArgs>,
}

/// Radar to merge into the recording: the `oa-sensorsim --grid` site table and CAT048 files.
// A7.2: cold shell command-line values.
struct RadarArgs {
    sites: PathBuf,
    files: Vec<PathBuf>,
    drop_surveillance: bool,
}

/// The radar recording and its evidence, built before anything is written.
struct RadarBundle {
    recording: String,
    report: String,
    sites_name: String,
    sites_bytes: Vec<u8>,
}

/// Most CAT048 files, one per site of the largest table.
const MAX_RADAR_FILES: usize = oa_regional_session::radar_input::MAX_RADAR_TABLE_SITES;
/// Most bytes in one CAT048 file (a whole-US hour is about 100 MiB per 543 sites).
const MAX_RADAR_FILE_BYTES: usize = 268_435_456;

fn parse_epoch_ns(value: &std::ffi::OsStr, label: &str) -> Result<i64, String> {
    let text = value
        .to_str()
        .ok_or_else(|| format!("{label} must be ASCII decimal nanoseconds"))?;
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("{label} must be ASCII decimal nanoseconds"));
    }
    text.parse::<i64>()
        .map_err(|_| format!("{label} exceeds signed nanosecond range"))
}

fn parse_centre(value: &std::ffi::OsStr, label: &str) -> Result<[u8; 4], String> {
    let text = value
        .to_str()
        .ok_or_else(|| format!("{label} must be UTF-8"))?;
    let raw = text.as_bytes();
    if raw.is_empty() || raw.len() > 4 {
        return Err(format!(
            "{label} must be one to four ASCII alphanumeric bytes"
        ));
    }
    let mut code = [0u8; 4];
    code.iter_mut()
        .zip(raw)
        .for_each(|(target, source)| *target = *source);
    if !oa_regional_session::input::is_valid_centre_code(&code) {
        return Err(format!("{label} code has invalid padding"));
    }
    Ok(code)
}

fn centre_text(code: &[u8; 4]) -> Result<String, String> {
    if !oa_regional_session::input::is_valid_centre_code(code) {
        return Err("centre code has invalid padding".into());
    }
    let length = code
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(code.len());
    core::str::from_utf8(code.get(..length).ok_or("centre code bounds")?)
        .map(str::to_owned)
        .map_err(|_| "centre code encoding".into())
}

fn validate_window(start: i64, end: i64) -> Result<(i64, i64), String> {
    validate_recorded_hour_window(start, end)
}

fn parse_arguments() -> Result<Arguments, String> {
    let mut args = env::args_os().skip(1);
    let mut inputs = Vec::new();
    inputs
        .try_reserve_exact(MAX_H2_INPUT_STREAMS)
        .map_err(|_| "input list allocation refused")?;
    let mut centre = None;
    let mut output = None;
    let mut start = None;
    let mut end = None;
    let mut flight_centre_scope = None;
    let mut radar_sites: Option<PathBuf> = None;
    let mut radar_files: Vec<PathBuf> = Vec::new();
    let mut no_adsb = false;
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--radar-sites") if radar_sites.is_none() => {
                radar_sites = Some(PathBuf::from(
                    args.next().ok_or("missing path after --radar-sites")?,
                ));
            }
            Some("--radar-cat048") => {
                if radar_files.len() >= MAX_RADAR_FILES {
                    return Err("radar file limit exceeded".into());
                }
                radar_files.push(PathBuf::from(
                    args.next().ok_or("missing path after --radar-cat048")?,
                ));
            }
            Some("--no-adsb") if !no_adsb => no_adsb = true,
            Some("--adsb") | Some("--sfdps") => {
                let source = match flag.to_str() { Some("--adsb") => RecordingSource::Adsb, _ => RecordingSource::Sfdps };
                let path = args.next().map(PathBuf::from).ok_or("missing path after source option")?;
                if inputs.len() >= MAX_H2_INPUT_STREAMS { return Err("source stream limit exceeded".into()); }
                inputs.push(RecordingInput { source, path });
            }
            Some("--centre") if centre.is_none() => {
                centre = Some(parse_centre(
                    &args.next().ok_or("missing value after --centre")?,
                    "centre",
                )?);
            }
            Some("--flight-centre") if flight_centre_scope.is_none() => {
                flight_centre_scope = Some(parse_centre(
                    &args.next().ok_or("missing value after --flight-centre")?,
                    "flight centre",
                )?);
            }
            Some("--start") if start.is_none() => {
                start = Some(parse_epoch_ns(
                    &args.next().ok_or("missing value after --start")?,
                    "--start",
                )?);
            }
            Some("--end") if end.is_none() => {
                end = Some(parse_epoch_ns(
                    &args.next().ok_or("missing value after --end")?,
                    "--end",
                )?);
            }
            Some("--out") if output.is_none() => output = Some(PathBuf::from(args.next().ok_or("missing path after --out")?)),
            _ => return Err("usage: regional-recording-import (--adsb FILE | --sfdps FILE)+ [--start EPOCH_NS --end EPOCH_NS] --centre ARTCC [--flight-centre ARTCC] [--radar-sites sites.tsv (--radar-cat048 FILE)+ [--no-adsb]] --out NEW_DIR".into()),
        }
    }
    if inputs.is_empty() {
        return Err("at least one --adsb or --sfdps input is required".into());
    }
    let window = match (start, end) {
        (Some(start), Some(end)) => Some(validate_window(start, end)?),
        (None, None) => None,
        _ => return Err("--start and --end must be provided together".into()),
    };
    let stream_limit = if window.is_some() {
        MAX_H2_INPUT_STREAMS
    } else {
        MAX_RECORDING_STREAMS
    };
    if inputs.len() > stream_limit {
        return Err("source stream limit exceeded".into());
    }
    if window.is_none() && flight_centre_scope.is_some() {
        return Err("--flight-centre requires an explicit --start/--end window".into());
    }
    let radar = match radar_sites {
        Some(sites) if !radar_files.is_empty() => Some(RadarArgs {
            sites,
            files: radar_files,
            drop_surveillance: no_adsb,
        }),
        Some(_) => return Err("--radar-sites requires at least one --radar-cat048".into()),
        None if !radar_files.is_empty() || no_adsb => {
            return Err("--radar-cat048 and --no-adsb require --radar-sites".into())
        }
        None => None,
    };
    Ok(Arguments {
        inputs,
        centre: Some(centre.ok_or("--centre is required")?),
        output: Some(output.ok_or("--out is required")?),
        window,
        flight_centre_scope,
        radar,
    })
}

/// Reads the radar files and merges them into `normalized_tsv`. Nothing is written here.
fn build_radar_bundle(radar: &RadarArgs, normalized_tsv: &str) -> Result<RadarBundle, String> {
    use oa_regional_session::cli::read_guarded;
    use oa_regional_session::radar_input::MAX_SITE_TABLE_BYTES;
    let sites_bytes = read_guarded(&radar.sites, MAX_SITE_TABLE_BYTES)?;
    let sites_name = radar
        .sites
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("the site table path has no file name")?
        .to_owned();
    let mut files = Vec::with_capacity(radar.files.len());
    for path in &radar.files {
        files.push(read_guarded(path, MAX_RADAR_FILE_BYTES)?);
    }
    let (recording, merge) = oa_regional_session::radar_merge::merge_recording(
        normalized_tsv,
        &sites_name,
        &sites_bytes,
        &files,
        radar.drop_surveillance,
    )?;
    let report = merge.tsv(
        &oa_sha256::to_hex(&oa_sha256::sha256(&sites_bytes)),
        &sites_name,
    );
    Ok(RadarBundle {
        recording,
        report,
        sites_name,
        sites_bytes,
    })
}

/// The manifest lines that bind a radar bundle's files.
fn radar_manifest_lines(bundle: &RadarBundle) -> String {
    format!(
        "radar_recording_bytes\t{}\nradar_recording_sha256\t{}\nradar_report_sha256\t{}\nradar_sites_name\t{}\nradar_sites_sha256\t{}\n",
        bundle.recording.len(),
        oa_sha256::to_hex(&oa_sha256::sha256(bundle.recording.as_bytes())),
        oa_sha256::to_hex(&oa_sha256::sha256(bundle.report.as_bytes())),
        bundle.sites_name,
        oa_sha256::to_hex(&oa_sha256::sha256(&bundle.sites_bytes)),
    )
}

/// The chain of the import, in the directory it makes (OA-AUDIT-022).
const AUDIT_FILE: &str = "import-audit.log";
/// Most bytes of a clip's `.source` file that are read.
const MAX_CLIP_SOURCE_BYTES: usize = 1024 * 1024;

/// What the `.source` beside the clip at `path`, whose SHA-256 is `sha256`, says of the archive the
/// clip was cut from.
fn clip_archive(path: &Path, sha256: &str) -> String {
    let mut side = path.as_os_str().to_owned();
    side.push(".source");
    let Ok(bytes) = oa_regional_session::cli::read_guarded(Path::new(&side), MAX_CLIP_SOURCE_BYTES)
    else {
        return "not known, there is no .source file beside it that can be read".to_owned();
    };
    let text = String::from_utf8_lossy(&bytes);
    let field = |name: &str| text.lines().find_map(|line| line.strip_prefix(name));
    match (field("clip_sha256: "), field("archive: ")) {
        (Some(of), Some(archive)) if of == sha256 => plain(archive),
        (Some(_), Some(_)) => "not known, the .source file beside it is of another clip".to_owned(),
        _ => "not known, the .source file beside it does not say".to_owned(),
    }
}

/// What an import made, for its record.
struct Imported<'a> {
    inputs: &'a [RecordingInput],
    /// The place in `inputs` and the SHA-256 of each stream.
    streams: Vec<(u8, [u8; 32])>,
    normalized: [u8; 32],
    manifest: [u8; 32],
    radar: Option<&'a RadarBundle>,
    /// `--no-adsb` was given.
    left_out: bool,
    reasons: &'a [String],
}

impl Imported<'_> {
    fn fields(&self) -> String {
        let hex = |digest: &[u8; 32]| oa_sha256::to_hex(digest);
        let mut fields = format!(
            "manifest_sha256\t{}\nnormalized_sha256\t{}\n",
            hex(&self.manifest),
            hex(&self.normalized)
        );
        if let Some(radar) = self.radar {
            fields.push_str(&format!(
                "radar_recording_sha256\t{}\nradar_report_sha256\t{}\nsurveillance_not_of_radar\t{}\n",
                hex(&oa_sha256::sha256(radar.recording.as_bytes())),
                hex(&oa_sha256::sha256(radar.report.as_bytes())),
                if self.left_out { "LEFT OUT" } else { "kept" }
            ));
        }
        fields.push_str(&import_status(self.reasons));
        for (index, sha256) in &self.streams {
            let sha256 = hex(sha256);
            let line = match self.inputs.get(usize::from(*index)) {
                Some(RecordingInput {
                    source: RecordingSource::Adsb,
                    path,
                }) => format!("ADSB {sha256}, archive {}", clip_archive(path, &sha256)),
                _ => format!("SFDPS {sha256}"),
            };
            fields.push_str(&format!("input\t{line}\n"));
        }
        fields
    }

    /// Puts the import on the chain in `dir`, ahead of every file the import writes there.
    fn record(&self, dir: &Path) -> Result<(), String> {
        let what = oa_audit_core::SESSION_INPUT_MADE;
        record_offline(&dir.join(AUDIT_FILE), what, &self.fields()).map(|_| ())
    }
}

/// Refuses a manifest past its limit.
fn check_manifest_size(bytes: usize) -> Result<(), String> {
    if bytes > MAX_MANIFEST_BYTES {
        return Err("hour manifest exceeds the 1 MiB limit".into());
    }
    Ok(())
}

/// Writes the radar recording, its report and a copy of its site table (under the name the
/// recording gives it, so the recording is readable where it stands) and checks each.
fn write_radar_files(dir: &Path, bundle: &RadarBundle) -> Result<(), String> {
    for (name, bytes) in [
        ("radar-recording.tsv", bundle.recording.as_bytes()),
        ("radar-report.tsv", bundle.report.as_bytes()),
        (bundle.sites_name.as_str(), bundle.sites_bytes.as_slice()),
    ] {
        let path = dir.join(name);
        write_new(&path, bytes)?;
        verify_file(&path, bytes.len(), &oa_sha256::sha256(bytes))?;
    }
    Ok(())
}

fn digest_file(mut file: File, max_bytes: u64) -> Result<([u8; 32], u64), String> {
    let mut hash = oa_sha256::Sha256::new();
    let mut buffer = [0u8; HASH_CHUNK_BYTES];
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(u64::try_from(read).map_err(|_| "read length overflow")?)
            .ok_or("read length overflow")?;
        if total > max_bytes {
            return Err("file grew beyond its byte limit".into());
        }
        hash.update(buffer.get(..read).ok_or("hash chunk bounds")?)
            .map_err(|error| error.to_string())?;
    }
    Ok((hash.finalize(), total))
}

fn executable_digest() -> Result<[u8; 32], String> {
    let path = env::current_exe().map_err(|error| error.to_string())?;
    let (file, len) =
        oa_sealed::open_regular(&path).map_err(|error| format!("guarded executable: {error}"))?;
    if len > MAX_EXECUTABLE_BYTES {
        return Err("executable exceeds byte limit".into());
    }
    let (digest, read) = digest_file(file, MAX_EXECUTABLE_BYTES)?;
    if read != len {
        return Err("executable changed while hashing".into());
    }
    Ok(digest)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    oa_sealed::refuse(path).map_err(|error| format!("guarded output: {error}"))?;
    // seal-allow: create-new evidence output after guard refusal; it is never used as input.
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|error| error.to_string())?;
    oa_sealed::Sealed::production()
        .verify_open(path, &file)
        .map_err(|error| error.to_string())?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|error| error.to_string())
}

fn verify_file(path: &Path, expected_len: usize, expected_hash: &[u8; 32]) -> Result<(), String> {
    let (file, opened_len) = oa_sealed::open_regular(path)
        .map_err(|error| format!("verify-open {}: {error}", path.display()))?;
    let expected_len = u64::try_from(expected_len).map_err(|_| "expected length overflow")?;
    if opened_len != expected_len {
        return Err(format!(
            "verification length mismatch for {}",
            path.display()
        ));
    }
    let (actual_hash, read_len) = digest_file(file, expected_len)?;
    if read_len != expected_len || &actual_hash != expected_hash {
        return Err(format!("verification hash mismatch for {}", path.display()));
    }
    Ok(())
}

fn append_stream_metadata(
    output: &mut String,
    summary: &NormalizedStreamSummary,
    row_tag: &str,
) -> Result<(), String> {
    use std::fmt::Write as FmtWrite;
    for stream in &summary.recording.streams {
        let source = match stream.source {
            RecordingSource::Adsb => "ADSB",
            RecordingSource::Sfdps => "SFDPS",
        };
        writeln!(
            output,
            "{row_tag}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            stream.stream_index,
            source,
            oa_sha256::to_hex(&stream.sha256),
            stream.bytes,
            stream.expanded_bytes,
            u8::from(stream.gzip),
            stream.messages,
            stream
                .first_frame_receive_ns
                .map_or_else(|| "-".to_owned(), |v| v.to_string()),
            stream
                .last_frame_receive_ns
                .map_or_else(|| "-".to_owned(), |v| v.to_string()),
            stream.max_frame_gap_ns
        )
        .map_err(|_| "stream metadata formatting failed")?;
    }
    Ok(())
}

fn append_window_source_report(
    report: &mut String,
    label: &str,
    source: &oa_regional_session::recordings_stream::NormalizedInputCounts,
) -> Result<(), String> {
    use std::fmt::Write as FmtWrite;
    writeln!(report, "{label}_message_frames\t{}", source.message_frames)
        .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "{label}_candidate_events_before_receipt_filter\t{}",
        source.candidate_events_before_receipt_filter
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "{label}_max_candidate_events_per_frame\t{}",
        source.max_candidate_events_per_frame
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "{label}_quarantine_rows\t{}",
        source.quarantine_rows
    )
    .map_err(|_| "hour report formatting failed")?;
    for (index, count) in source.adsb_quality_removed.iter().enumerate() {
        writeln!(report, "{label}_adsb_quality_removed_{index}\t{count}")
            .map_err(|_| "hour report formatting failed")?;
    }
    for (name, count) in oa_flight::OP_NAMES
        .iter()
        .zip(source.sfdps_emitted_operations)
    {
        writeln!(report, "{label}_sfdps_emitted_operation_{name}\t{count}")
            .map_err(|_| "hour report formatting failed")?;
    }
    for (name, count) in oa_flight::OP_NAMES
        .iter()
        .zip(source.sfdps_unsupported_operations)
    {
        writeln!(
            report,
            "{label}_sfdps_unsupported_operation_{name}\t{count}"
        )
        .map_err(|_| "hour report formatting failed")?;
    }
    for (field, value) in [
        ("adsb_rows_in", source.adsb_rows_in),
        ("adsb_rows_dropped", source.adsb_rows_dropped),
        ("adsb_payload_refused", source.adsb_payload_refused),
        ("adsb_rows_over_capacity", source.adsb_rows_over_capacity),
        (
            "adsb_output_capacity_refusals",
            source.adsb_output_capacity_refusals,
        ),
        ("quality_cache_full", source.quality_cache_full),
        (
            "nonmessage_frames_refused",
            source.nonmessage_frames_refused,
        ),
        ("invalid_frame_metadata", source.invalid_frame_metadata),
        ("cutoff_negative_refused", source.cutoff_negative_refused),
        ("cutoff_zero_refused", source.cutoff_zero_refused),
        (
            "cutoff_sealed_receipt_refused",
            source.cutoff_sealed_receipt_refused,
        ),
        ("cutoff_overflow_refused", source.cutoff_overflow_refused),
        (
            "cutoff_sealed_issue_refused",
            source.cutoff_sealed_issue_refused,
        ),
        ("feed_outages", source.feed_outages),
        ("adsb_ground_excluded", source.adsb_ground_excluded),
        (
            "adsb_unknown_ground_refused",
            source.adsb_unknown_ground_refused,
        ),
        (
            "adsb_surface_obstacle_no_baro",
            source.adsb_surface_obstacle_no_baro,
        ),
        ("adsb_ground_contradicted", source.adsb_ground_contradicted),
        (
            "adsb_source_ahead_refused",
            source.adsb_source_ahead_refused,
        ),
        (
            "adsb_source_time_regressions",
            source.adsb_source_time_regressions,
        ),
        ("adsb_rows_order_refused", source.adsb_rows_order_refused),
        (
            "adsb_velocity_unavailable",
            source.adsb_velocity_unavailable,
        ),
        (
            "adsb_unknown_gufi_positions",
            source.adsb_unknown_gufi_positions,
        ),
        ("adsb_squawk_invalid", source.adsb_squawk_invalid),
        ("invalid_position_rows", source.invalid_position_rows),
        ("source_after_receipt", source.source_after_receipt),
        ("sfdps_rows_decoded", source.sfdps_rows_decoded),
        ("sfdps_rows_refused", source.sfdps_rows_refused),
        ("sfdps_rows_no_operations", source.sfdps_rows_no_operations),
        ("sfdps_owner_unknown", source.sfdps_owner_unknown),
        (
            "sfdps_rows_positive_address",
            source.sfdps_rows_positive_address,
        ),
        (
            "sfdps_rows_nonempty_callsign",
            source.sfdps_rows_nonempty_callsign,
        ),
        (
            "sfdps_operations_unusable",
            source.sfdps_operations_unusable,
        ),
        ("invalid_operation_time", source.invalid_operation_time),
        (
            "invalid_operation_identity",
            source.invalid_operation_identity,
        ),
        ("invalid_operation_centre", source.invalid_operation_centre),
        (
            "invalid_operation_address",
            source.invalid_operation_address,
        ),
    ] {
        writeln!(report, "{label}_{field}\t{value}")
            .map_err(|_| "hour report formatting failed")?;
    }
    append_sfdps_diagnostic_report(report, label, source)?;
    for (reason_index, count) in source.quarantine_reason_counts.iter().enumerate() {
        writeln!(report, "{label}_quarantine_reason_{reason_index}\t{count}")
            .map_err(|_| "hour report formatting failed")?;
    }
    Ok(())
}

/// The SFDPS decoder and adapter counts of one source: every one the adapter keeps, so none is
/// a count held only in memory.
fn append_sfdps_diagnostic_report(
    report: &mut String,
    label: &str,
    source: &oa_regional_session::recordings_stream::NormalizedInputCounts,
) -> Result<(), String> {
    use std::fmt::Write as FmtWrite;
    for (field, value) in [
        ("sfdps_field_errors", source.sfdps_field_errors),
        ("sfdps_rejected_messages", source.sfdps_rejected_messages),
        ("sfdps_payload_refused", source.sfdps_payload_refused),
        (
            "sfdps_timestamp_precision_refused",
            source.sfdps_timestamp_precision_refused,
        ),
        (
            "sfdps_frames_over_capacity",
            source.sfdps_frames_over_capacity,
        ),
        ("sfdps_not_decoded", source.sfdps_not_decoded),
        (
            "sfdps_rows_not_decoded_capacity",
            source.sfdps_rows_not_decoded_capacity,
        ),
        ("sfdps_sealed_messages", source.sfdps_sealed_messages),
        ("sfdps_no_status", source.sfdps_no_status),
        ("sfdps_handoff_incomplete", source.sfdps_handoff_incomplete),
        (
            "sfdps_handoff_unknown_unit",
            source.sfdps_handoff_unknown_unit,
        ),
        (
            "sfdps_handoff_receiving_only",
            source.sfdps_handoff_receiving_only,
        ),
        (
            "sfdps_departure_not_active",
            source.sfdps_departure_not_active,
        ),
        ("sfdps_positions_unmapped", source.sfdps_positions_unmapped),
        ("sfdps_unknown_elements", source.sfdps_unknown_elements),
        ("sfdps_unknown_attributes", source.sfdps_unknown_attributes),
        ("sfdps_unknown_overflow", source.sfdps_unknown_overflow),
        (
            "sfdps_unbound_flight_updates",
            source.sfdps_unbound_flight_updates,
        ),
        (
            "sfdps_output_capacity_refusals",
            source.sfdps_output_capacity_refusals,
        ),
    ] {
        writeln!(report, "{label}_{field}\t{value}")
            .map_err(|_| "hour report formatting failed")?;
    }
    Ok(())
}

fn serialize_window_report(output: &WindowRecordingCliOutput) -> Result<String, String> {
    use std::fmt::Write as FmtWrite;
    let summary = &output.summary;
    let counts = summary.recording.counts;
    let mut report = String::from("OA_RECORDING_HOUR_COUNTS\t1\n");
    writeln!(report, "window_start_ns\t{}", output.window_ns.0)
        .map_err(|_| "hour report formatting failed")?;
    writeln!(report, "window_end_ns\t{}", output.window_ns.1)
        .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "flight_scope_mode\t{}",
        if output.flight_centre_scope.is_some() {
            "CENTRE_LOCAL_SFDPS"
        } else {
            "ALL_CENTRES"
        }
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "flight_scope_label\t{}",
        if output.flight_centre_scope.is_some() {
            "CENTRE_LOCAL_SFDPS_REPLAY_OTHER_CENTRE_COPIES_EXCLUDED"
        } else {
            "ALL_CENTRES_SFDPS_REPLAY"
        }
    )
    .map_err(|_| "hour report formatting failed")?;
    let flight_scope_centre = output
        .flight_centre_scope
        .map(|code| centre_text(&code))
        .transpose()?;
    writeln!(
        report,
        "flight_centre_scope\t{}",
        flight_scope_centre.as_deref().unwrap_or("-")
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "stream_normalized_events\t{}",
        summary.normalized_events
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "excluded_other_centre_events\t{}",
        output.excluded_other_centre_events
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "normalized_events\t{}",
        output.selected_normalized_events
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(report, "quarantine_rows\t{}", summary.quarantine_rows)
        .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "manual_handling_required\t{}",
        summary.manual_handling_required
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(report, "unprocessed_frames\t{}", summary.unprocessed_frames)
        .map_err(|_| "hour report formatting failed")?;
    for (label, source, adsb) in [
        ("adsb", &summary.source_counts[0], true),
        ("sfdps", &summary.source_counts[1], false),
    ] {
        append_window_source_report(&mut report, label, source)?;
        report.push_str(&source.feed_loss(adsb).report_lines(label));
    }
    report.push_str(&import_status(&summary.incomplete_reasons()));
    writeln!(report, "frames\t{}", counts.frames).map_err(|_| "hour report formatting failed")?;
    writeln!(report, "messages\t{}", counts.messages)
        .map_err(|_| "hour report formatting failed")?;
    writeln!(report, "status_frames\t{}", counts.status_frames)
        .map_err(|_| "hour report formatting failed")?;
    writeln!(report, "reject_frames\t{}", counts.reject_frames)
        .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "outside_window_frames\t{}",
        counts.outside_window_frames
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "outside_window_messages\t{}",
        counts.outside_window_messages
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "outside_window_status_frames\t{}",
        counts.outside_window_status_frames
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(
        report,
        "outside_window_reject_frames\t{}",
        counts.outside_window_reject_frames
    )
    .map_err(|_| "hour report formatting failed")?;
    writeln!(report, "physical_bytes\t{}", counts.physical_bytes)
        .map_err(|_| "hour report formatting failed")?;
    writeln!(report, "expanded_bytes\t{}", counts.expanded_bytes)
        .map_err(|_| "hour report formatting failed")?;
    writeln!(report, "frame_work_units\t{}", counts.frame_work_units)
        .map_err(|_| "hour report formatting failed")?;
    append_stream_metadata(&mut report, summary, "stream")?;
    if report.len() > MAX_REPORT_BYTES {
        return Err("hour report exceeds the 64 KiB limit".into());
    }
    Ok(report)
}

fn serialize_window_quarantine(output: &WindowRecordingCliOutput) -> String {
    format!(
        "OA-RS-QUARANTINE-AGGREGATE\t1\nwindow_start_ns\t{}\nwindow_end_ns\t{}\nquarantine_rows\t{}\nmanual_handling_required\t{}\nunprocessed_frames\t{}\n",
        output.window_ns.0,
        output.window_ns.1,
        output.summary.quarantine_rows,
        output.summary.manual_handling_required,
        output.summary.unprocessed_frames
    )
}

struct WindowManifestEvidence {
    executable_sha: [u8; 32],
    normalized_hash: [u8; 32],
    provenance_hash: [u8; 32],
    quarantine_hash: [u8; 32],
    report_hash: [u8; 32],
    report_len: usize,
    quarantine_len: usize,
}
// A7.2: cold manifest input that binds the already-serialized output bytes.

fn serialize_window_manifest(
    centre: [u8; 4],
    output: &WindowRecordingCliOutput,
    evidence: WindowManifestEvidence,
) -> Result<String, String> {
    let mut manifest = format!(
        "OA_RECORDING_HOUR_MANIFEST\t1\nmode\tRECEIVE_WINDOW_STREAMED\ncentre\t{}\nflight_scope_mode\t{}\nflight_scope_label\t{}\nflight_centre_scope\t{}\nstream_normalized_events\t{}\nselected_normalized_events\t{}\nexcluded_other_centre_events\t{}\nwindow_start_ns\t{}\nwindow_end_ns\t{}\nnormalized_bytes\t{}\nnormalized_sha256\t{}\nprovenance_bytes\t{}\nprovenance_sha256\t{}\nquarantine_bytes\t{}\nquarantine_sha256\t{}\nreport_bytes\t{}\nreport_sha256\t{}\nexecutable_sha256\t{}\nphysical_input_cap_bytes\t{}\nexpanded_input_cap_bytes\t{}\nframe_cap\t{}\nstream_cap\t{}\nframe_work_cap\t{}\nnormalized_output_cap_bytes\t{}\nprovenance_output_cap_bytes\t{}\n",
        core::str::from_utf8(&centre).map_err(|_| "centre encoding")?,
        if output.flight_centre_scope.is_some() {
            "CENTRE_LOCAL_SFDPS"
        } else {
            "ALL_CENTRES"
        },
        if output.flight_centre_scope.is_some() {
            "CENTRE_LOCAL_SFDPS_REPLAY_OTHER_CENTRE_COPIES_EXCLUDED"
        } else {
            "ALL_CENTRES_SFDPS_REPLAY"
        },
        output
            .flight_centre_scope
            .map(|code| centre_text(&code))
            .transpose()?
            .unwrap_or_else(|| "-".to_owned()),
        output.summary.normalized_events,
        output.selected_normalized_events,
        output.excluded_other_centre_events,
        output.window_ns.0,
        output.window_ns.1,
        output.normalized_tsv.len(),
        oa_sha256::to_hex(&evidence.normalized_hash),
        output.provenance_tsv.len(),
        oa_sha256::to_hex(&evidence.provenance_hash),
        evidence.quarantine_len,
        oa_sha256::to_hex(&evidence.quarantine_hash),
        evidence.report_len,
        oa_sha256::to_hex(&evidence.report_hash),
        oa_sha256::to_hex(&evidence.executable_sha),
        MAX_H2_PHYSICAL_INPUT_BYTES,
        MAX_H2_EXPANDED_INPUT_BYTES,
        MAX_H2_INPUT_FRAMES,
        MAX_H2_INPUT_STREAMS,
        MAX_H2_FRAME_WORK_UNITS,
        MAX_WINDOW_OUTPUT_BYTES,
        MAX_WINDOW_OUTPUT_BYTES
    );
    manifest.push_str(&import_status(&output.summary.incomplete_reasons()));
    append_stream_metadata(&mut manifest, &output.summary, "input_stream")?;
    if manifest.len() > MAX_MANIFEST_BYTES {
        return Err("hour manifest exceeds the 1 MiB limit".into());
    }
    Ok(manifest)
}

fn publish_window_bundle(
    output_dir: &Path,
    centre: [u8; 4],
    output: &WindowRecordingCliOutput,
    executable_sha: [u8; 32],
    radar: Option<&RadarBundle>,
    record: impl FnOnce([u8; 32], [u8; 32]) -> Result<(), String>,
) -> Result<(), String> {
    let quarantine_tsv = serialize_window_quarantine(output);
    if quarantine_tsv.len() > MAX_QUARANTINE_BYTES {
        return Err("aggregate quarantine output exceeds byte limit".into());
    }
    let report = serialize_window_report(output)?;
    let normalized_hash = oa_sha256::sha256(output.normalized_tsv.as_bytes());
    let provenance_hash = oa_sha256::sha256(output.provenance_tsv.as_bytes());
    let quarantine_hash = oa_sha256::sha256(quarantine_tsv.as_bytes());
    let report_hash = oa_sha256::sha256(report.as_bytes());
    let mut manifest = serialize_window_manifest(
        centre,
        output,
        WindowManifestEvidence {
            executable_sha,
            normalized_hash,
            provenance_hash,
            quarantine_hash,
            report_hash,
            report_len: report.len(),
            quarantine_len: quarantine_tsv.len(),
        },
    )?;
    if let Some(bundle) = radar {
        manifest.push_str(&radar_manifest_lines(bundle));
        check_manifest_size(manifest.len())?;
    }
    let manifest_hash = oa_sha256::sha256(manifest.as_bytes());

    create_output_dir(output_dir)?;
    record(normalized_hash, manifest_hash)?;
    let normalized_path = output_dir.join("normalized.tsv");
    let provenance_path = output_dir.join("provenance.tsv");
    let quarantine_path = output_dir.join("quarantine.tsv");
    let report_path = output_dir.join("counts.tsv");
    let manifest_path = output_dir.join("hour-manifest.tsv");
    write_new(&normalized_path, output.normalized_tsv.as_bytes())?;
    write_new(&provenance_path, output.provenance_tsv.as_bytes())?;
    write_new(&quarantine_path, quarantine_tsv.as_bytes())?;
    write_new(&report_path, report.as_bytes())?;
    write_new(&manifest_path, manifest.as_bytes())?;
    if let Some(bundle) = radar {
        write_radar_files(output_dir, bundle)?;
    }
    verify_file(
        &normalized_path,
        output.normalized_tsv.len(),
        &normalized_hash,
    )?;
    verify_file(
        &provenance_path,
        output.provenance_tsv.len(),
        &provenance_hash,
    )?;
    verify_file(&quarantine_path, quarantine_tsv.len(), &quarantine_hash)?;
    verify_file(&report_path, report.len(), &report_hash)?;
    verify_file(&manifest_path, manifest.len(), &manifest_hash)?;

    let directory = oa_sealed::open(output_dir)
        .map_err(|error| format!("open hour output for sync: {error}"))?;
    directory
        .sync_all()
        .map_err(|error| format!("sync hour output directory: {error}"))?;
    let reasons = output.summary.incomplete_reasons();
    let complete_path = output_dir.join(marker_name(&reasons, "HOUR_COMPLETE", "HOUR_INCOMPLETE"));
    let complete = format!("{}\n", oa_sha256::to_hex(&manifest_hash));
    write_new(&complete_path, complete.as_bytes())?;
    verify_file(
        &complete_path,
        complete.len(),
        &oa_sha256::sha256(complete.as_bytes()),
    )?;
    directory
        .sync_all()
        .map_err(|error| format!("sync hour completion directory: {error}"))?;
    Ok(())
}

fn run_window_import(
    inputs: &[RecordingInput],
    centre: [u8; 4],
    window_ns: (i64, i64),
    flight_centre_scope: Option<[u8; 4]>,
    radar: Option<&RadarArgs>,
    output_dir: &Path,
) -> Result<Vec<String>, String> {
    oa_sealed::refuse(output_dir)
        .map_err(|error| format!("guarded hour output directory: {error}"))?;
    let executable_sha = executable_digest()?;
    let output =
        convert_recorded_hour_window_scoped(inputs, centre, window_ns, flight_centre_scope)
            .map_err(|error| format!("window recording conversion: {error:?}"))?;
    let radar_bundle = radar
        .map(|radar| build_radar_bundle(radar, &output.normalized_tsv))
        .transpose()?;
    let reasons = output.summary.incomplete_reasons();
    let streams = &output.summary.recording.streams;
    publish_window_bundle(
        output_dir,
        centre,
        &output,
        executable_sha,
        radar_bundle.as_ref(),
        |normalized, manifest| {
            Imported {
                inputs,
                streams: streams.iter().map(|s| (s.stream_index, s.sha256)).collect(),
                normalized,
                manifest,
                radar: radar_bundle.as_ref(),
                left_out: radar.is_some_and(|radar| radar.drop_surveillance),
                reasons: &reasons,
            }
            .record(output_dir)
        },
    )?;
    eprintln!(
        "window recording import: normalized_events={} selected_events={} excluded_other_centre={} quarantine_rows={} manual_handling={} streams={} frames={} output={}",
        output.summary.normalized_events,
        output.selected_normalized_events,
        output.excluded_other_centre_events,
        output.summary.quarantine_rows,
        output.summary.manual_handling_required,
        output.summary.recording.streams.len(),
        output.summary.recording.counts.frames,
        output_dir.display()
    );
    Ok(reasons)
}

fn create_output_dir(path: &Path) -> Result<(), String> {
    oa_sealed::refuse(path).map_err(|error| format!("guarded output directory: {error}"))?;
    fs::create_dir(path).map_err(|error| format!("create new output directory: {error}"))
}

fn run() -> Result<Vec<String>, String> {
    let args = parse_arguments()?;
    let centre = args.centre.ok_or("--centre is required")?;
    let output_path = args.output.as_ref().ok_or("--out is required")?;
    if let Some(window_ns) = args.window {
        return run_window_import(
            &args.inputs,
            centre,
            window_ns,
            args.flight_centre_scope,
            args.radar.as_ref(),
            output_path,
        );
    }
    oa_sealed::refuse(output_path).map_err(|error| format!("guarded output directory: {error}"))?;
    let executable_sha = executable_digest()?;
    let output = convert_recordings(&args.inputs, centre)
        .map_err(|error| format!("recording conversion: {error:?}"))?;
    if output.normalized_tsv.len() > MAX_NORMALIZED_BYTES {
        return Err("normalized TSV exceeds the 16 MiB session input limit".into());
    }
    if output.provenance_tsv.len() > MAX_PROVENANCE_BYTES {
        return Err("provenance TSV exceeds the 32 MiB publication limit".into());
    }
    if output.quarantine_tsv.len() > MAX_QUARANTINE_BYTES {
        return Err("quarantine TSV exceeds the 64 MiB publication limit".into());
    }

    use std::fmt::Write as FmtWrite;
    let mut report = String::from("OA_RECORDING_IMPORT_REPORT\t1\n");
    writeln!(report, "caps\tcompressed_bytes={}\texpanded_bytes={}\tinput_frames={}\tinput_streams={}\toaf_payload_bytes={}\tnormalized_input_bytes={}\tnormalized_events={}\tevents_per_receipt={}\truntime_groups={}\truntime_gap_ns={}",
        MAX_RECORDING_INPUT_BYTES, MAX_RECORDING_INPUT_BYTES, MAX_RECORDING_FRAMES, MAX_RECORDING_STREAMS,
        oa_feed::MAX_PAYLOAD, MAX_NORMALIZED_BYTES, MAX_SESSION_EVENTS, MAX_EVENTS_PER_RECEIPT, MAX_FRAMES, MAX_FRAME_GAP_NS)
        .map_err(|_| "report formatting failed")?;
    writeln!(
        report,
        "recording_counts\t{:?}",
        output.adaptation.recording
    )
    .map_err(|_| "report formatting failed")?;
    writeln!(report, "adapter_counts\t{:?}", output.adaptation.counts)
        .map_err(|_| "report formatting failed")?;
    let counts = &output.adaptation.counts;
    for (field, value) in [
        ("capacity_dropped", counts.capacity_dropped()),
        ("quality_cache_full", counts.quality_cache_full),
        ("adsb_feed_outages", counts.adsb_feed_outages),
        ("sfdps_feed_outages", counts.sfdps_feed_outages),
    ] {
        writeln!(report, "{field}\t{value}").map_err(|_| "report formatting failed")?;
    }
    for loss in counts.feed_losses() {
        report.push_str(&loss.report_lines(loss.feed));
    }
    let reasons = counts.incomplete_reasons();
    report.push_str(&import_status(&reasons));
    writeln!(
        report,
        "quarantine_stats\t{:?}",
        output.adaptation.quarantine_stats
    )
    .map_err(|_| "report formatting failed")?;
    writeln!(
        report,
        "quarantine_records\t{}",
        output.adaptation.quarantine.len()
    )
    .map_err(|_| "report formatting failed")?;
    let direct_manual_required = output
        .adaptation
        .quarantine
        .iter()
        .filter(|record| record.manual_handling_required)
        .count();
    writeln!(
        report,
        "manual_handling_required\t{}\tstatus={}",
        output.adaptation.quarantine.len(),
        if output.adaptation.quarantine.is_empty() {
            "NONE"
        } else {
            "REVIEW_REQUIRED"
        }
    )
    .map_err(|_| "report formatting failed")?;
    writeln!(report, "queue_full_direct_manual\t{direct_manual_required}")
        .map_err(|_| "report formatting failed")?;
    let [flight_stats, surveillance_stats, adaptation_stats] = output.adaptation.quarantine_stats;
    for (name, stats) in [
        ("FLIGHT", flight_stats),
        ("SURVEILLANCE", surveillance_stats),
        ("ADAPTATION", adaptation_stats),
    ] {
        writeln!(
            report,
            "quarantine_class\t{name}\taccepted={}\tqueued={}\tqueue_full_manual={}\tacknowledged={}\treasons={:?}",
            stats.accepted,
            stats.queued,
            stats.queue_full_manual_events,
            stats.acknowledged,
            stats.reason_counts
        )
        .map_err(|_| "report formatting failed")?;
    }
    for stream in &output.streams {
        let source = match stream.source {
            RecordingSource::Adsb => "ADSB",
            RecordingSource::Sfdps => "SFDPS",
        };
        writeln!(
            report,
            "input_stream\t{}\t{}\t{}\t{}\t{}\t{}",
            stream.stream_index,
            source,
            oa_sha256::to_hex(&stream.sha256),
            stream.compressed_bytes,
            stream.decoded_bytes,
            u8::from(stream.gzip)
        )
        .map_err(|_| "report formatting failed")?;
    }
    if report.len() > MAX_REPORT_BYTES {
        return Err("import report exceeds byte limit".into());
    }

    let radar_bundle = args
        .radar
        .as_ref()
        .map(|radar| build_radar_bundle(radar, &output.normalized_tsv))
        .transpose()?;
    let normalized_hash = oa_sha256::sha256(output.normalized_tsv.as_bytes());
    let provenance_hash = oa_sha256::sha256(output.provenance_tsv.as_bytes());
    let quarantine_hash = oa_sha256::sha256(output.quarantine_tsv.as_bytes());
    let report_hash = oa_sha256::sha256(report.as_bytes());
    let mut manifest = format!(
        "OA_RECORDING_IMPORT_MANIFEST\t1\ncentre\t{}\nnormalized_bytes\t{}\nnormalized_sha256\t{}\nprovenance_bytes\t{}\nprovenance_sha256\t{}\nquarantine_bytes\t{}\nquarantine_sha256\t{}\nreport_bytes\t{}\nreport_sha256\t{}\nexecutable_sha256\t{}\nphysical_input_cap_bytes\t{}\nexpanded_input_cap_bytes\t{}\nframe_cap\t{}\nstream_cap\t{}\nnormalized_input_cap_bytes\t{}\nnormalized_event_cap\t{}\nevents_per_receipt_cap\t{}\nruntime_group_cap\t{}\nruntime_gap_cap_ns\t{}\nquarantine_record_cap\t{}\nquarantine_bytes_cap\t{}\n",
        core::str::from_utf8(&centre).map_err(|_| "centre encoding")?,
        output.normalized_tsv.len(),
        oa_sha256::to_hex(&normalized_hash),
        output.provenance_tsv.len(),
        oa_sha256::to_hex(&provenance_hash),
        output.quarantine_tsv.len(),
        oa_sha256::to_hex(&quarantine_hash),
        report.len(),
        oa_sha256::to_hex(&report_hash),
        oa_sha256::to_hex(&executable_sha),
        MAX_RECORDING_INPUT_BYTES,
        MAX_RECORDING_INPUT_BYTES,
        MAX_RECORDING_FRAMES,
        MAX_RECORDING_STREAMS,
        MAX_NORMALIZED_BYTES,
        MAX_SESSION_EVENTS,
        MAX_EVENTS_PER_RECEIPT,
        MAX_FRAMES,
        MAX_FRAME_GAP_NS,
        oa_regional_session::recordings::MAX_QUARANTINE_RECORDS,
        MAX_QUARANTINE_BYTES
    );
    manifest.push_str(&import_status(&reasons));
    if let Some(bundle) = &radar_bundle {
        manifest.push_str(&radar_manifest_lines(bundle));
    }
    for stream in &output.streams {
        let source = match stream.source {
            RecordingSource::Adsb => "ADSB",
            RecordingSource::Sfdps => "SFDPS",
        };
        writeln!(
            manifest,
            "input_stream\t{}\t{}\t{}\t{}\t{}\t{}",
            stream.stream_index,
            source,
            oa_sha256::to_hex(&stream.sha256),
            stream.compressed_bytes,
            stream.decoded_bytes,
            u8::from(stream.gzip)
        )
        .map_err(|_| "manifest formatting failed")?;
    }
    if manifest.len() > MAX_MANIFEST_BYTES {
        return Err("manifest exceeds byte limit".into());
    }
    let manifest_hash = oa_sha256::sha256(manifest.as_bytes());

    create_output_dir(output_path)?;
    Imported {
        inputs: &args.inputs,
        streams: output
            .streams
            .iter()
            .map(|s| (s.stream_index, s.sha256))
            .collect(),
        normalized: normalized_hash,
        manifest: manifest_hash,
        radar: radar_bundle.as_ref(),
        left_out: args
            .radar
            .as_ref()
            .is_some_and(|radar| radar.drop_surveillance),
        reasons: &reasons,
    }
    .record(output_path)?;
    let normalized_path = output_path.join("normalized.tsv");
    let provenance_path = output_path.join("provenance.tsv");
    let quarantine_path = output_path.join("quarantine.tsv");
    let report_path = output_path.join("counts.tsv");
    let manifest_path = output_path.join("manifest.tsv");
    write_new(&normalized_path, output.normalized_tsv.as_bytes())?;
    write_new(&provenance_path, output.provenance_tsv.as_bytes())?;
    write_new(&quarantine_path, output.quarantine_tsv.as_bytes())?;
    write_new(&report_path, report.as_bytes())?;
    write_new(&manifest_path, manifest.as_bytes())?;
    if let Some(bundle) = &radar_bundle {
        write_radar_files(output_path, bundle)?;
    }
    verify_file(
        &normalized_path,
        output.normalized_tsv.len(),
        &normalized_hash,
    )?;
    verify_file(
        &provenance_path,
        output.provenance_tsv.len(),
        &provenance_hash,
    )?;
    verify_file(
        &quarantine_path,
        output.quarantine_tsv.len(),
        &quarantine_hash,
    )?;
    verify_file(&report_path, report.len(), &report_hash)?;
    verify_file(&manifest_path, manifest.len(), &manifest_hash)?;

    let directory = oa_sealed::open(output_path)
        .map_err(|error| format!("open output directory for sync: {error}"))?;
    directory
        .sync_all()
        .map_err(|error| format!("sync output directory: {error}"))?;
    let complete_path = output_path.join(marker_name(&reasons, "COMPLETE", "INCOMPLETE"));
    let complete = format!("{}\n", oa_sha256::to_hex(&manifest_hash));
    let complete_result = write_new(&complete_path, complete.as_bytes())
        .and_then(|_| {
            verify_file(
                &complete_path,
                complete.len(),
                &oa_sha256::sha256(complete.as_bytes()),
            )
        })
        .and_then(|_| {
            directory
                .sync_all()
                .map_err(|error| format!("sync completion directory: {error}"))
        });
    if let Err(error) = complete_result {
        let cleanup = fs::remove_file(&complete_path);
        let cleanup_sync = directory.sync_all();
        return Err(format!(
            "completion marker failed: {error}; cleanup={cleanup:?}; cleanup_sync={cleanup_sync:?}"
        ));
    }
    eprintln!(
        "recording import complete: events={} quarantine={} streams={} frames={} output={}",
        output.adaptation.events.len(),
        output.adaptation.quarantine.len(),
        output.streams.len(),
        output.frame_count,
        output_path.display()
    );
    Ok(reasons)
}

fn main() {
    // The allocator setting comes before anything of size is allocated (OA-REG-064).
    oa_malloc_tune::fix_large_block_threshold();
    match run() {
        Ok(reasons) if reasons.is_empty() => {}
        Ok(reasons) => {
            eprintln!(
                "regional-recording-import: INCOMPLETE {}; the evidence is written without its complete marker",
                reasons.join("; ")
            );
            std::process::exit(EXIT_INCOMPLETE);
        }
        Err(error) => {
            eprintln!("regional-recording-import: {error}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    // Derivation: the clip's program writes the digest of the clip and how its archive ended beside
    // it. That is believed of the clip with that digest and of no other, and what is missing is said.
    // REQ: OA-AUDIT-022
    #[test]
    fn an_input_is_said_to_be_of_a_whole_archive_only_when_its_own_source_file_says_so() {
        let clip = env::temp_dir().join(format!("oa-import-clip-{}", std::process::id()));
        let side = clip.with_extension("source");
        let _ = fs::remove_file(&side);
        assert!(clip_archive(&clip, "ab").contains("no .source file"));
        for (text, said) in [
            ("clip_sha256: ab\narchive: complete\n", "complete"),
            (
                "clip_sha256: cd\narchive: complete\n",
                "not known, the .source file beside it is of another clip",
            ),
            (
                "rows_seen: 3\n",
                "not known, the .source file beside it does not say",
            ),
        ] {
            fs::write(&side, text).unwrap();
            assert_eq!(clip_archive(&clip, "ab"), said);
        }
        fs::remove_file(&side).unwrap();
    }

    #[test]
    fn the_manifest_limit_is_exact() {
        assert!(check_manifest_size(MAX_MANIFEST_BYTES).is_ok());
        assert!(check_manifest_size(MAX_MANIFEST_BYTES + 1).is_err());
    }
}
