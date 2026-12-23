#![forbid(unsafe_code)]
//! CLI shell for normalized regional-session input staging and composed offline execution.
//!
//! Program class: offline tool (it reads files and writes files; no operator works at it).

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use oa_regional_session::{
    flush_receipt_group, parse_event_line_counted_into, push_event_with_text,
    session_cursor_new_with_profile_limits, session_source_refused, session_total_events,
    summarize_input_batch_with_limit, FrameEvidence, InputError, MAX_EVENTS_PER_RECEIPT,
    MAX_EVENT_LINE_BYTES, MAX_RECORDED_PROFILE_EVENTS, MAX_SESSION_EVENTS,
    RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT,
};

/// The names of the five sources in the order of the per-source tables.
const SOURCE_NAMES: [&str; 5] = ["surveillance", "flight", "route", "weather", "adaptation"];

const MAX_INPUT_BYTES: u64 = 16 * 1024 * 1024;
/// Explicit one-hour profile input envelope. This bounds the retained byte buffer independently
/// of the existing ten-million-event parser ceiling; input is refused rather than truncated.
const MAX_RECORDED_HOUR_INPUT_BYTES: u64 =
    oa_regional_session::recordings_cli::MAX_RECORDED_HOUR_BYTES as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RowAccounting {
    admitted: u64,
    refused: u64,
    unexamined: u64,
    denominator: u64,
}

#[derive(Debug)]
enum CliError {
    Usage,
    Io(io::Error),
    InputTooLarge {
        max_bytes: u64,
    },
    InvalidUtf8,
    BadHeader,
    MissingHeader,
    BadLine {
        line: usize,
        error: InputError,
        accounting: RowAccounting,
    },
    Ordering {
        line: usize,
        message: &'static str,
        accounting: RowAccounting,
    },
    OutputExists,
    TooManyEvents,
    Runtime(String),
}

// A7.2: cold command-line configuration, size guard waived.
struct Arguments {
    radar_fusion: Option<oa_regional_session::radar_fusion::RadarFusionOptions>,
    weather: Option<(PathBuf, oa_regional_session::weather::WeatherSetup)>,
    input: PathBuf,
    output: PathBuf,
    model: Option<oa_regional_session::cli::ModelSource>,
    safety: oa_regional_session::cli::MsawSource,
    performance: Option<PathBuf>,
    options: oa_regional_session::cli::RegionalSessionOptions,
    quarantine_release: Option<oa_regional_session::cli::QuarantineReleaseOptions>,
    /// `run`: write the input log here. `replay-log`: read it from here.
    input_log: Option<PathBuf>,
    /// `replay-log`: compare against this live run's evidence file.
    check_evidence: Option<PathBuf>,
    /// `run`: a new file for the entry audit chain.
    entry_audit: Option<PathBuf>,
    replay_log: bool,
}

#[derive(Default)]
struct ReplayArgs {
    profile: Option<oa_regional_session::cli::RegionalCliProfile>,
    start_ns: Option<i64>,
    end_ns: Option<i64>,
    warmup_start_ns: Option<i64>,
    review_view: Option<oa_regional_session::cli::RegionalReviewView>,
}

fn arguments() -> Result<Arguments, CliError> {
    arguments_from(env::args_os().skip(1))
}

/// The arguments after the program name.
fn arguments_from(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> Result<Arguments, CliError> {
    let command = args.next().ok_or(CliError::Usage)?;
    let replay_log = command.to_str() == Some("replay-log");
    let execute = match command.to_str() {
        Some("run" | "replay-log") => true,
        Some("stage") => false,
        _ => return Err(CliError::Usage),
    };
    let mut input_log = None;
    let mut check_evidence = None;
    let mut entry_audit = None;
    let mut input = None;
    let mut output = None;
    let mut model = None;
    let mut issued_package = None;
    let mut issued_manifest_pin = None;
    let mut processor_id = None;
    let mut safety = None;
    let mut performance = None;
    let mut replay = ReplayArgs::default();
    let mut quarantine_source = None;
    let mut quarantine_instance = None;
    let mut quarantine_item = None;
    let mut manual_handoff_ref = None;
    let mut audit_registry = None;
    let mut audit_registry_pin = None;
    let mut audit_log = None;
    let mut audit_count = None;
    let mut audit_tail = None;
    let mut audit_principal = None;
    let mut audit_role = None;
    let mut audit_time_ns = None;
    let mut frame_size = None;
    let mut position = None;
    let mut route = RouteArgs::default();
    let mut crda = None;
    let mut mci = None;
    let mut code_bank = None;
    let mut sua = None;
    let mut wake = None;
    let mut weather_dir: Option<PathBuf> = None;
    let mut weather_mode = None;
    let mut separation = None;
    let mut radar_fusion = false;
    let mut radar_registration = false;
    // No count of arguments is kept: every flag is taken once (a repeat falls to the refusal arm),
    // and there are fewer than 64 flags, so the loop ends within 64 turns on its own.
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--input") if input.is_none() => input = args.next().map(PathBuf::from),
            Some("--out") if output.is_none() => output = args.next().map(PathBuf::from),
            Some("--snapshot") if execute && model.is_none() => {
                model = Some(oa_regional_session::cli::ModelSource::Snapshot(
                    args.next().map(PathBuf::from).ok_or(CliError::Usage)?,
                ))
            }
            Some("--synthetic-model") if execute && model.is_none() => {
                model = Some(oa_regional_session::cli::ModelSource::Synthetic)
            }
            Some("--issued-package") if execute && issued_package.is_none() => {
                issued_package = args.next().map(PathBuf::from)
            }
            Some("--issued-manifest-sha256") if execute && issued_manifest_pin.is_none() => {
                issued_manifest_pin = args.next().and_then(|value| value.into_string().ok())
            }
            Some("--processor-id") if execute && processor_id.is_none() => {
                processor_id = args
                    .next()
                    .and_then(|value| value.into_string().ok())
                    .and_then(|value| value.parse::<u32>().ok())
            }
            Some("--synthetic-msaw") if execute && safety.is_none() => {
                safety = Some(oa_regional_session::cli::MsawSource::Synthetic)
            }
            Some("--msaw-inputs") if execute && safety.is_none() => {
                safety = Some(oa_regional_session::cli::MsawSource::Manifest(
                    args.next().map(PathBuf::from).ok_or(CliError::Usage)?,
                ));
            }
            // The chain each controller entry of the input is recorded on (OA-AUDIT-017). A replay
            // starts its own from the log.
            Some("--entry-audit") if execute && !replay_log && entry_audit.is_none() => {
                entry_audit = Some(args.next().map(PathBuf::from).ok_or(CliError::Usage)?);
            }
            Some("--input-log") if execute && input_log.is_none() => {
                input_log = Some(args.next().map(PathBuf::from).ok_or(CliError::Usage)?);
            }
            Some("--check-evidence") if replay_log && check_evidence.is_none() => {
                check_evidence = Some(args.next().map(PathBuf::from).ok_or(CliError::Usage)?);
            }
            Some("--frame-size") if frame_size.is_none() => {
                let value = args
                    .next()
                    .and_then(|value| value.into_string().ok())
                    .ok_or(CliError::Usage)?;
                frame_size = Some(parse_frame_size(&value)?);
            }
            Some("--position-profile") if execute && position.is_none() => {
                let path = args.next().map(PathBuf::from).ok_or(CliError::Usage)?;
                position = Some(oa_scope_replay::cli::read_position_profile(&path).map_err(
                    |error| {
                        eprintln!("position profile refused: {error}");
                        CliError::Usage
                    },
                )?);
            }
            // The 3 NM separation settings (OA-CA-090, OA-CA-091). A replay reads them from the log.
            Some("--separation-config") if execute && separation.is_none() => {
                let path = args.next().map(PathBuf::from).ok_or(CliError::Usage)?;
                let bytes = oa_regional_session::cli::read_guarded(&path, 4096)
                    .map_err(CliError::Runtime)?;
                separation = Some(
                    oa_regional_session::separation_mode::parse_settings(&bytes)
                        .map_err(CliError::Runtime)?,
                );
            }
            // The converging-runway ghost config (OA-DSP-130). A replay is given the same file again:
            // the log holds only its digest, and a different file is refused by name.
            Some("--crda-config") if execute && crda.is_none() => {
                let path = args.next().map(PathBuf::from).ok_or(CliError::Usage)?;
                let bytes = oa_regional_session::cli::read_guarded(
                    &path,
                    oa_regional_session::crda_session::MAX_CONFIG_BYTES,
                )
                .map_err(CliError::Runtime)?;
                crda = Some(
                    oa_regional_session::crda_session::parse_config(&bytes)
                        .map_err(|e| CliError::Runtime(format!("{}: {e}", path.display())))?,
                );
            }
            // The Mode C intruder alert config (OA-DSP-134). Nothing is drawn: the alerts are
            // counted and the totals are in the run's report.
            Some("--mci-config") if execute && mci.is_none() => {
                let path = args.next().map(PathBuf::from).ok_or(CliError::Usage)?;
                let bytes = oa_regional_session::cli::read_guarded(
                    &path,
                    oa_regional_session::mci_session::MAX_CONFIG_BYTES,
                )
                .map_err(CliError::Runtime)?;
                mci = Some(
                    oa_regional_session::mci_session::parse_config(&bytes)
                        .map_err(CliError::Runtime)?,
                );
            }
            // The facility's beacon code bank (OA-FLT-065). A refusal names its line and stops the
            // start; a replay is given the same file again and another is refused by name.
            Some("--code-bank") if execute && code_bank.is_none() => {
                let path = args.next().map(PathBuf::from).ok_or(CliError::Usage)?;
                let bytes = oa_regional_session::cli::read_guarded(
                    &path,
                    oa_regional_session::code_bank_session::MAX_BANK_BYTES,
                )
                .map_err(CliError::Runtime)?;
                code_bank = Some(
                    oa_regional_session::code_bank_session::parse_bank_file(&bytes)
                        .map_err(|e| CliError::Runtime(format!("{}: {e}", path.display())))?,
                );
            }
            // The special use area file (OA-DSP-136). A replay is given the same file again and
            // another is refused by name.
            Some("--sua-file") if execute && sua.is_none() => {
                let path = args.next().map(PathBuf::from).ok_or(CliError::Usage)?;
                let bytes = oa_regional_session::cli::read_guarded(
                    &path,
                    oa_regional_session::sua::MAX_FILE_BYTES,
                )
                .map_err(CliError::Runtime)?;
                sua = Some(
                    oa_regional_session::sua::parse_file(&bytes)
                        .map_err(|e| CliError::Runtime(format!("{}: {e}", path.display())))?,
                );
            }
            // The wake cue config (OA-DSP-155). A replay is given the same file again: the log
            // holds only its digest, and a different file is refused by name.
            Some("--wake-config") if execute && wake.is_none() => {
                let path = args.next().map(PathBuf::from).ok_or(CliError::Usage)?;
                let bytes = oa_regional_session::cli::read_guarded(
                    &path,
                    oa_regional_session::wake_session::MAX_CONFIG_BYTES,
                )
                .map_err(CliError::Runtime)?;
                wake = Some(
                    oa_regional_session::wake_session::parse_config(&bytes)
                        .map_err(|e| CliError::Runtime(format!("{}: {e}", path.display())))?,
                );
            }
            // Fuse the radar rows of a version-2 recording with its ADS-B (OA-REG-098). Without it
            // the radar is counted and not tracked, and the session is what it was.
            // Weather (OA-WX-021): a directory of MRMS files; the log holds what was read.
            Some("--weather") if execute && weather_dir.is_none() => {
                weather_dir = Some(args.next().map(PathBuf::from).ok_or(CliError::Usage)?);
            }
            Some("--weather-mode") if execute && weather_mode.is_none() => {
                weather_mode = Some(
                    args.next()
                        .and_then(|v| oa_regional_session::weather::parse_mode(v.to_str()?))
                        .ok_or(CliError::Usage)?,
                );
            }
            Some("--radar-fusion") if execute && !radar_fusion => radar_fusion = true,
            // Estimate and apply radar registration, and draw its notices. Off unless given.
            Some("--radar-registration") if execute && !radar_registration => {
                radar_registration = true
            }
            Some("--performance") if execute && performance.is_none() => {
                performance = Some(args.next().map(PathBuf::from).ok_or(CliError::Usage)?);
            }
            Some(
                flag @ ("--profile"
                | "--replay-start-ns"
                | "--replay-end-ns"
                | "--replay-warmup-start-ns"
                | "--review-view"),
            ) if execute => {
                parse_replay_option(flag, &mut args, &mut replay)?;
            }
            Some("--quarantine-release-source") if execute && quarantine_source.is_none() => {
                quarantine_source = args
                    .next()
                    .and_then(|value| value.into_string().ok())
                    .and_then(|value| match value.as_str() {
                        "flight-data" => Some(oa_quarantine::InputSource::FlightData),
                        "surveillance" => Some(oa_quarantine::InputSource::Surveillance),
                        _ => None,
                    });
                if quarantine_source.is_none() {
                    return Err(CliError::Usage);
                }
            }
            Some("--quarantine-release-instance") if execute && quarantine_instance.is_none() => {
                quarantine_instance = Some(
                    args.next()
                        .and_then(|value| value.into_string().ok())
                        .and_then(|value| value.parse::<u16>().ok())
                        .filter(|value| *value > 0)
                        .ok_or(CliError::Usage)?,
                );
            }
            Some("--quarantine-release-item") if execute && quarantine_item.is_none() => {
                quarantine_item = Some(
                    args.next()
                        .and_then(|value| value.into_string().ok())
                        .and_then(|value| value.parse::<u64>().ok())
                        .filter(|value| *value > 0)
                        .ok_or(CliError::Usage)?,
                );
            }
            Some("--manual-handoff-ref") if execute && manual_handoff_ref.is_none() => {
                manual_handoff_ref = Some(
                    args.next()
                        .and_then(|value| value.into_string().ok())
                        .filter(|value| !value.is_empty() && value.len() <= 256)
                        .ok_or(CliError::Usage)?,
                );
            }
            Some(
                flag @ ("--route-limit-m"
                | "--route-raise-after"
                | "--route-clear-after"
                | "--route-max-gap-s"
                | "--route-work-cap"),
            ) if execute && !replay_log => {
                let value = args
                    .next()
                    .and_then(|value| value.into_string().ok())
                    .ok_or(CliError::Usage)?;
                route.set(flag, &value)?;
            }
            Some("--audit-registry") if execute && audit_registry.is_none() => {
                audit_registry = args.next().map(PathBuf::from);
            }
            Some("--audit-registry-sha256") if execute && audit_registry_pin.is_none() => {
                audit_registry_pin = Some(
                    args.next()
                        .and_then(|value| value.into_string().ok())
                        .and_then(|value| parse_audit_digest(&value).ok())
                        .ok_or(CliError::Usage)?,
                );
            }
            Some("--audit-log") if execute && audit_log.is_none() => {
                audit_log = args.next().map(PathBuf::from);
            }
            Some("--audit-count") if execute && audit_count.is_none() => {
                audit_count = Some(
                    args.next()
                        .and_then(|value| value.into_string().ok())
                        .and_then(|value| value.parse::<u64>().ok())
                        .ok_or(CliError::Usage)?,
                );
            }
            Some("--audit-tail") if execute && audit_tail.is_none() => {
                audit_tail = Some(
                    args.next()
                        .and_then(|value| value.into_string().ok())
                        .and_then(|value| parse_audit_digest(&value).ok())
                        .ok_or(CliError::Usage)?,
                );
            }
            Some("--audit-principal") if execute && audit_principal.is_none() => {
                audit_principal = Some(
                    args.next()
                        .and_then(|value| value.into_string().ok())
                        .and_then(|value| value.parse::<u64>().ok())
                        .filter(|value| *value > 0)
                        .ok_or(CliError::Usage)?,
                );
            }
            Some("--audit-role") if execute && audit_role.is_none() => {
                audit_role = Some(
                    match args
                        .next()
                        .and_then(|value| value.into_string().ok())
                        .as_deref()
                    {
                        Some("monitor") => oa_audit_core::Role::Monitor,
                        Some("operate") => oa_audit_core::Role::Operate,
                        Some("configure") => oa_audit_core::Role::Configure,
                        _ => return Err(CliError::Usage),
                    },
                );
            }
            Some("--audit-time-ns") if execute && audit_time_ns.is_none() => {
                audit_time_ns = Some(
                    args.next()
                        .and_then(|value| value.into_string().ok())
                        .and_then(|value| value.parse::<u64>().ok())
                        .filter(|value| *value > 0)
                        .ok_or(CliError::Usage)?,
                );
            }
            _ => return Err(CliError::Usage),
        }
    }
    if replay_log && (input_log.is_none() || input.is_some() || output.is_some()) {
        return Err(CliError::Usage);
    }
    if !replay_log && check_evidence.is_some() {
        return Err(CliError::Usage);
    }
    let input = if replay_log {
        PathBuf::new()
    } else {
        input.ok_or(CliError::Usage)?
    };
    let output = if replay_log {
        PathBuf::new()
    } else {
        output.ok_or(CliError::Usage)?
    };
    let issued_fields_present =
        issued_package.is_some() || issued_manifest_pin.is_some() || processor_id.is_some();
    if model.is_some() && issued_fields_present {
        return Err(CliError::Usage);
    }
    if issued_fields_present {
        let root = issued_package.ok_or(CliError::Usage)?;
        let pin = issued_manifest_pin.ok_or(CliError::Usage)?;
        let expected_manifest_sha256 =
            oa_adapt::manifest::parse_pin(&pin).map_err(|_| CliError::Usage)?;
        let processor_id = processor_id.ok_or(CliError::Usage)?;
        if processor_id == 0 {
            return Err(CliError::Usage);
        }
        model = Some(oa_regional_session::cli::ModelSource::IssuedPackage {
            root,
            expected_manifest_sha256,
            processor_id,
        });
    }
    if execute && model.is_none() {
        return Err(CliError::Usage);
    }
    let any_quarantine_release = quarantine_source.is_some()
        || quarantine_instance.is_some()
        || quarantine_item.is_some()
        || manual_handoff_ref.is_some()
        || audit_registry.is_some()
        || audit_registry_pin.is_some()
        || audit_log.is_some()
        || audit_count.is_some()
        || audit_tail.is_some()
        || audit_principal.is_some()
        || audit_role.is_some()
        || audit_time_ns.is_some();
    let quarantine_release = if any_quarantine_release {
        let source = quarantine_source.ok_or(CliError::Usage)?;
        let source_instance = quarantine_instance.ok_or(CliError::Usage)?;
        let item_id = quarantine_item.ok_or(CliError::Usage)?;
        let audit_registry_path = audit_registry.ok_or(CliError::Usage)?;
        let registry_pin = audit_registry_pin.ok_or(CliError::Usage)?;
        let principal = audit_principal.ok_or(CliError::Usage)?;
        let principal_registry = load_quarantine_principal_registry(
            &audit_registry_path,
            registry_pin,
            principal,
            audit_role,
        )?;
        let registry_text = read_pinned_registry_text(&audit_registry_path, registry_pin)?;
        Some(oa_regional_session::cli::QuarantineReleaseOptions {
            source,
            identity: oa_quarantine::InputIdentity {
                source,
                source_instance,
                item_id,
            },
            manual_handoff_ref: manual_handoff_ref.ok_or(CliError::Usage)?,
            audit_log: audit_log.ok_or(CliError::Usage)?,
            audit_checkpoint: oa_audit_core::Checkpoint {
                count: audit_count.ok_or(CliError::Usage)?,
                tail: audit_tail.ok_or(CliError::Usage)?,
            },
            principal_registry,
            registry_text,
            principal,
            time_ns: audit_time_ns.ok_or(CliError::Usage)?,
        })
    } else {
        None
    };
    let profile = replay
        .profile
        .unwrap_or(oa_regional_session::cli::RegionalCliProfile::Default);
    let mut options = session_options_with_warmup_and_view(
        profile,
        replay.start_ns,
        replay.end_ns,
        replay.warmup_start_ns,
        replay.review_view,
    )?;
    options.display = oa_regional_session::cli::DisplayOptions {
        frame_size,
        position,
    };
    options.route_conform = route.setup()?;
    options.crda = crda;
    options.mci = mci;
    options.code_bank = code_bank;
    options.sua = sua;
    options.wake = wake;
    options.separation = separation;
    if radar_registration && !radar_fusion {
        eprintln!("--radar-registration needs --radar-fusion");
        return Err(CliError::Usage);
    }
    if weather_dir.is_none() && weather_mode.is_some() {
        eprintln!("--weather-mode needs --weather");
        return Err(CliError::Usage);
    }
    let weather = weather_dir.map(|dir| {
        let mode = weather_mode.unwrap_or(oa_regional_session::weather::DEFAULT_MODE);
        (dir, oa_regional_session::weather::WeatherSetup::new(mode))
    });
    let radar_fusion =
        radar_fusion.then_some(oa_regional_session::radar_fusion::RadarFusionOptions {
            registration: radar_registration,
        });
    Ok(Arguments {
        radar_fusion,
        weather,
        input,
        output,
        model,
        safety: safety.unwrap_or(oa_regional_session::cli::MsawSource::Disabled),
        performance,
        options,
        quarantine_release,
        input_log,
        check_evidence,
        entry_audit,
        replay_log,
    })
}

/// The route conformance options (OA-FLT-062): all five or none. There is no default for any.
#[derive(Default)]
struct RouteArgs {
    limit_mm: Option<u32>,
    raise_after: Option<u8>,
    clear_after: Option<u8>,
    gap_s: Option<u32>,
    work_cap: Option<u16>,
}

/// Whole millimetres of a plain decimal number of metres (digits, then a point and more digits),
/// rounded half up at the fourth decimal; `None` for any other text.
fn metres_to_mm(text: &str) -> Option<u64> {
    let (whole, frac) = match text.split_once('.') {
        Some((w, f)) if !f.is_empty() => (w, f),
        Some(_) => return None,
        None => (text, ""),
    };
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(frac) {
        return None;
    }
    // More digits than a limit can hold is far past the range: saturate so the caller refuses it.
    let metres: u64 = whole.parse().unwrap_or(u64::MAX / 2000);
    let mut tenths = frac
        .bytes()
        .map(|b| u64::from(b - b'0'))
        .chain(std::iter::repeat(0));
    let milli = tenths.by_ref().take(3).fold(0, |acc, d| acc * 10 + d);
    let round = u64::from(tenths.next().unwrap_or(0) >= 5);
    metres
        .min(u64::MAX / 2000)
        .checked_mul(1000)?
        .checked_add(milli + round)
}

impl RouteArgs {
    fn set(&mut self, flag: &str, value: &str) -> Result<(), CliError> {
        let usage = || CliError::Usage;
        match flag {
            "--route-limit-m" if self.limit_mm.is_none() => {
                // Metres to the millimetre, as the input log keeps it, read as digits so no float
                // is built from the argument.
                let refused = || {
                    CliError::Runtime(format!(
                        "route conformance limit refused: --route-limit-m {value} is outside 0 to {} m",
                        u32::MAX / 1000
                    ))
                };
                let lower = value.to_ascii_lowercase();
                let unusable = lower.starts_with('-')
                    || lower.trim_start_matches('+').starts_with("nan")
                    || lower.trim_start_matches('+').starts_with("inf");
                if unusable {
                    return Err(refused());
                }
                let mm = metres_to_mm(value).ok_or_else(usage)?;
                self.limit_mm = Some(u32::try_from(mm).map_err(|_| refused())?);
            }
            "--route-raise-after" if self.raise_after.is_none() => {
                self.raise_after = Some(value.parse().map_err(|_| usage())?);
            }
            "--route-clear-after" if self.clear_after.is_none() => {
                self.clear_after = Some(value.parse().map_err(|_| usage())?);
            }
            "--route-max-gap-s" if self.gap_s.is_none() => {
                self.gap_s = Some(value.parse().map_err(|_| usage())?);
            }
            "--route-work-cap" if self.work_cap.is_none() => {
                self.work_cap = Some(value.parse().map_err(|_| usage())?);
            }
            _ => return Err(CliError::Usage),
        }
        Ok(())
    }

    /// All of them or none; a partial set is refused naming what is missing.
    fn setup(
        &self,
    ) -> Result<Option<oa_regional_session::route_conform::RouteConformSetup>, CliError> {
        let given = [
            self.limit_mm.is_some(),
            self.raise_after.is_some(),
            self.clear_after.is_some(),
            self.gap_s.is_some(),
            self.work_cap.is_some(),
        ];
        if given.iter().all(|given| !given) {
            return Ok(None);
        }
        let names = [
            "--route-limit-m",
            "--route-raise-after",
            "--route-clear-after",
            "--route-max-gap-s",
            "--route-work-cap",
        ];
        let missing: Vec<&str> = names
            .iter()
            .zip(given)
            .filter(|(_, given)| !given)
            .map(|(name, _)| *name)
            .collect();
        match (
            self.limit_mm,
            self.raise_after,
            self.clear_after,
            self.gap_s,
            self.work_cap,
        ) {
            (Some(limit_mm), Some(raise_after), Some(clear_after), Some(gap_s), Some(work_cap)) => {
                Ok(Some(
                    oa_regional_session::route_conform::RouteConformSetup {
                        limit_mm,
                        raise_after,
                        clear_after,
                        gap_s,
                        work_cap,
                    },
                ))
            }
            _ => Err(CliError::Runtime(format!(
                "route conformance refused: every route option must be given, missing {}",
                missing.join(" ")
            ))),
        }
    }
}

fn parse_replay_option(
    flag: &str,
    args: &mut impl Iterator<Item = std::ffi::OsString>,
    replay: &mut ReplayArgs,
) -> Result<(), CliError> {
    match flag {
        "--profile" if replay.profile.is_none() => {
            let value = args
                .next()
                .and_then(|value| value.into_string().ok())
                .ok_or(CliError::Usage)?;
            replay.profile = Some(parse_cli_profile(&value)?);
        }
        "--replay-start-ns" if replay.start_ns.is_none() => {
            replay.start_ns = Some(
                args.next()
                    .and_then(|value| value.into_string().ok())
                    .and_then(|value| value.parse::<i64>().ok())
                    .ok_or(CliError::Usage)?,
            );
        }
        "--replay-end-ns" if replay.end_ns.is_none() => {
            replay.end_ns = Some(
                args.next()
                    .and_then(|value| value.into_string().ok())
                    .and_then(|value| value.parse::<i64>().ok())
                    .ok_or(CliError::Usage)?,
            );
        }
        "--replay-warmup-start-ns" if replay.warmup_start_ns.is_none() => {
            replay.warmup_start_ns = Some(
                args.next()
                    .and_then(|value| value.into_string().ok())
                    .and_then(|value| value.parse::<i64>().ok())
                    .ok_or(CliError::Usage)?,
            );
        }
        "--review-view" if replay.review_view.is_none() => {
            let value = args
                .next()
                .and_then(|value| value.into_string().ok())
                .ok_or(CliError::Usage)?;
            replay.review_view = Some(parse_review_view(&value)?);
        }
        _ => return Err(CliError::Usage),
    }
    Ok(())
}

fn parse_review_view(
    value: &str,
) -> Result<oa_regional_session::cli::RegionalReviewView, CliError> {
    match value {
        "zau" => Ok(oa_regional_session::cli::RegionalReviewView::ZauOverview),
        "zau-detailed" => Ok(oa_regional_session::cli::RegionalReviewView::ZauDetailed),
        "ord" => Ok(oa_regional_session::cli::RegionalReviewView::OrdCentered),
        _ => Err(CliError::Usage),
    }
}

fn parse_cli_profile(
    value: &str,
) -> Result<oa_regional_session::cli::RegionalCliProfile, CliError> {
    match value {
        "recorded-peak-rendered" => {
            Ok(oa_regional_session::cli::RegionalCliProfile::RecordedPeakRendered)
        }
        "recorded-hour-rendered" => {
            Ok(oa_regional_session::cli::RegionalCliProfile::RecordedHourRendered)
        }
        _ => Err(CliError::Usage),
    }
}

#[cfg(test)]
fn session_options(
    profile: oa_regional_session::cli::RegionalCliProfile,
    start_ns: Option<i64>,
    end_ns: Option<i64>,
) -> Result<oa_regional_session::cli::RegionalSessionOptions, CliError> {
    session_options_with_warmup_and_view(profile, start_ns, end_ns, None, None)
}

#[cfg(test)]
fn session_options_with_warmup(
    profile: oa_regional_session::cli::RegionalCliProfile,
    start_ns: Option<i64>,
    end_ns: Option<i64>,
    warmup_start_ns: Option<i64>,
) -> Result<oa_regional_session::cli::RegionalSessionOptions, CliError> {
    session_options_with_warmup_and_view(profile, start_ns, end_ns, warmup_start_ns, None)
}

fn session_options_with_warmup_and_view(
    profile: oa_regional_session::cli::RegionalCliProfile,
    start_ns: Option<i64>,
    end_ns: Option<i64>,
    warmup_start_ns: Option<i64>,
    review_view: Option<oa_regional_session::cli::RegionalReviewView>,
) -> Result<oa_regional_session::cli::RegionalSessionOptions, CliError> {
    let recorded_hour = match (start_ns, end_ns) {
        (None, None) if warmup_start_ns.is_none() => None,
        (Some(start_ns), Some(end_ns)) => Some(
            oa_regional_session::cli::RecordedHourWindow::new_with_warmup(
                start_ns,
                end_ns,
                warmup_start_ns,
            )
            .map_err(|_| CliError::Usage)?,
        ),
        _ => return Err(CliError::Usage),
    };
    if (profile == oa_regional_session::cli::RegionalCliProfile::RecordedHourRendered)
        != recorded_hour.is_some()
    {
        return Err(CliError::Usage);
    }
    Ok(oa_regional_session::cli::RegionalSessionOptions {
        profile,
        recorded_hour,
        review_view,
        display: oa_regional_session::cli::DisplayOptions::default(),
        route_conform: None,
        crda: None,
        mci: None,
        code_bank: None,
        sua: None,
        wake: None,
        separation: None,
    })
}

/// `WxH` in whole pixels, each from 1 to 16384; the session's own frame checks bound the rest.
fn parse_frame_size(text: &str) -> Result<(u32, u32), CliError> {
    let (width, height) = text.split_once('x').ok_or(CliError::Usage)?;
    let plain = |part: &str| {
        (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u32>().ok())
            .flatten()
            .filter(|value| (1..=16_384).contains(value))
    };
    Ok((
        plain(width).ok_or(CliError::Usage)?,
        plain(height).ok_or(CliError::Usage)?,
    ))
}

fn input_byte_limit(profile: oa_regional_session::cli::RegionalCliProfile) -> u64 {
    match profile {
        oa_regional_session::cli::RegionalCliProfile::RecordedHourRendered => {
            MAX_RECORDED_HOUR_INPUT_BYTES
        }
        oa_regional_session::cli::RegionalCliProfile::Default
        | oa_regional_session::cli::RegionalCliProfile::RecordedPeakRendered => MAX_INPUT_BYTES,
    }
}

fn parse_audit_digest(value: &str) -> Result<[u8; 32], ()> {
    if value.len() != 64 {
        return Err(());
    }
    let mut digest = [0; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        let offset = index.checked_mul(2).ok_or(())?;
        let high = value.as_bytes().get(offset).copied().ok_or(())?;
        let low = value.as_bytes().get(offset + 1).copied().ok_or(())?;
        *byte = (hex_nibble(high).ok_or(())? << 4) | hex_nibble(low).ok_or(())?;
    }
    Ok(digest)
}

fn load_quarantine_principal_registry(
    path: &Path,
    pin: [u8; 32],
    principal: u64,
    role_claim: Option<oa_audit_core::Role>,
) -> Result<oa_audit_core::PrincipalRegistry, CliError> {
    let registry = oa_audit_log::shell::load_principal_registry(path, pin)
        .map_err(|error| CliError::Runtime(format!("quarantine principal registry: {error}")))?;
    let role = oa_audit_core::authorize_principal(
        &registry,
        principal,
        oa_audit_core::Action::QuarantineRelease,
    )
    .map_err(|error| CliError::Runtime(format!("quarantine authorization: {error:?}")))?;
    if role_claim.is_some_and(|claim| claim != role) {
        return Err(CliError::Runtime(
            "quarantine role claim does not match pinned registry".into(),
        ));
    }
    Ok(registry)
}

/// The registry file's bytes, which the pin covers, for the input log.
fn read_pinned_registry_text(path: &Path, pin: [u8; 32]) -> Result<Vec<u8>, CliError> {
    let bytes =
        oa_regional_session::cli::read_guarded(path, oa_audit_core::MAX_PRINCIPAL_REGISTRY_BYTES)
            .map_err(CliError::Runtime)?;
    if oa_sha256::sha256(&bytes) != pin {
        return Err(CliError::Runtime(
            "quarantine principal registry changed after it was pinned".into(),
        ));
    }
    Ok(bytes)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => byte.checked_sub(b'0'),
        b'a'..=b'f' => byte
            .checked_sub(b'a')
            .and_then(|value| value.checked_add(10)),
        b'A'..=b'F' => byte
            .checked_sub(b'A')
            .and_then(|value| value.checked_add(10)),
        _ => None,
    }
}

fn read_input(path: &Path, max_bytes: u64) -> Result<Vec<u8>, CliError> {
    let (file, len) = oa_sealed::open_regular(path).map_err(CliError::Io)?;
    if len > max_bytes {
        return Err(CliError::InputTooLarge { max_bytes });
    }
    let bytes = read_bounded_bytes(file, max_bytes)?;
    Ok(bytes)
}

fn read_bounded_bytes(reader: impl Read, max_bytes: u64) -> Result<Vec<u8>, CliError> {
    let take_bytes = max_bytes
        .checked_add(1)
        .ok_or(CliError::InputTooLarge { max_bytes })?;
    let mut bytes = Vec::new();
    reader
        .take(take_bytes)
        .read_to_end(&mut bytes)
        .map_err(CliError::Io)?;
    let byte_count =
        u64::try_from(bytes.len()).map_err(|_| CliError::InputTooLarge { max_bytes })?;
    if byte_count > max_bytes {
        return Err(CliError::InputTooLarge { max_bytes });
    }
    Ok(bytes)
}

fn count_nonempty_rows<'a>(lines: impl Iterator<Item = &'a str>) -> Result<u64, CliError> {
    let mut count = 0u64;
    for line in lines {
        if !line.is_empty() {
            count = count.checked_add(1).ok_or(CliError::TooManyEvents)?;
        }
    }
    Ok(count)
}

fn row_accounting(admitted: u64, unexamined: u64) -> Result<RowAccounting, CliError> {
    let denominator = admitted
        .checked_add(1)
        .and_then(|count| count.checked_add(unexamined))
        .ok_or(CliError::TooManyEvents)?;
    Ok(RowAccounting {
        admitted,
        refused: 1,
        unexamined,
        denominator,
    })
}

fn row_failure_accounting<'a>(
    cursor: &oa_regional_session::SessionCursor,
    remaining_lines: impl Iterator<Item = &'a str>,
) -> Result<RowAccounting, CliError> {
    row_accounting(
        session_total_events(cursor),
        count_nonempty_rows(remaining_lines)?,
    )
}

#[cfg(test)]
fn parse_input(bytes: &[u8]) -> Result<Vec<FrameEvidence>, CliError> {
    parse_input_with_limit(bytes, MAX_SESSION_EVENTS)
}

#[cfg(test)]
fn parse_input_with_limit(bytes: &[u8], max_events: usize) -> Result<Vec<FrameEvidence>, CliError> {
    parse_input_with_profile_limits(bytes, max_events, MAX_EVENTS_PER_RECEIPT)
}

#[cfg(test)]
fn parse_input_with_profile_limits(
    bytes: &[u8],
    max_events: usize,
    max_events_per_receipt: usize,
) -> Result<Vec<FrameEvidence>, CliError> {
    parse_input_counted(
        bytes,
        max_events,
        max_events_per_receipt,
        &mut 0,
        &mut oa_regional_session::operator::SetAsideRows::default(),
    )
}

/// As the profile parse, adding to `altitude_out_of_range` each position whose altitude was
/// outside the bounds and was dropped (the position is kept). A row whose content does not parse
/// is set aside in `aside` by line and kind, as OA-REG-072 does for a run, and the parse goes on;
/// the header, the encoding, a sealed or source-after-receipt time, a row past the size bound and
/// the order of the rows that do parse still stop it.
fn parse_input_counted(
    bytes: &[u8],
    max_events: usize,
    max_events_per_receipt: usize,
    altitude_out_of_range: &mut u64,
    aside: &mut oa_regional_session::operator::SetAsideRows,
) -> Result<Vec<FrameEvidence>, CliError> {
    let bytes = oa_regional_session::training::live_recording_bytes(bytes, "--input")
        .map_err(CliError::Runtime)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| CliError::InvalidUtf8)?;
    let mut lines = text.split('\n');
    match lines.next() {
        Some("OA-RS\t1") => {}
        Some(_) => return Err(CliError::BadHeader),
        None => return Err(CliError::MissingHeader),
    }
    let mut cursor = session_cursor_new_with_profile_limits(max_events, max_events_per_receipt)
        .map_err(|_| CliError::TooManyEvents)?;
    let mut evidence = Vec::new();
    let mut row_text = oa_regional_session::RouteTexts::new();
    let mut line_number = 1usize;
    while let Some(raw) = lines.next() {
        line_number = line_number.checked_add(1).ok_or(CliError::TooManyEvents)?;
        if raw.is_empty() {
            continue;
        }
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.len() > MAX_EVENT_LINE_BYTES {
            set_aside_row(aside, line_number, evidence.len(), InputError::RowTooLong);
            continue;
        }
        if cursor_total(&cursor)
            >= u64::try_from(max_events).map_err(|_| CliError::TooManyEvents)?
        {
            let accounting = row_failure_accounting(&cursor, lines)?;
            return Err(CliError::Ordering {
                line: line_number,
                message: "session event capacity reached",
                accounting,
            });
        }
        row_text.clear();
        let event = match parse_event_line_counted_into(line, Some(&mut row_text)) {
            Ok((event, out_of_range)) => {
                *altitude_out_of_range =
                    altitude_out_of_range.saturating_add(u64::from(out_of_range));
                event
            }
            Err(error @ (InputError::SealedTimestamp | InputError::SourceAfterReceipt)) => {
                let accounting = row_failure_accounting(&cursor, lines)?;
                return Err(CliError::BadLine {
                    line: line_number,
                    error,
                    accounting,
                });
            }
            Err(error) => {
                set_aside_row(aside, line_number, evidence.len(), error);
                continue;
            }
        };
        let completed = match push_event_with_text(&mut cursor, event, &row_text) {
            Ok(completed) => completed,
            // A source over its share of the total loses this event alone (OA-TRK-451): it is
            // counted in the report by source and the rows after it are read as before.
            Err(oa_regional_session::SessionError::SourceShareFull) => continue,
            Err(error) => {
                let message = match error {
                    oa_regional_session::SessionError::CursorClosed => "session cursor is closed",
                    oa_regional_session::SessionError::InvalidTime => {
                        "event time is negative or source time is after receipt time"
                    }
                    oa_regional_session::SessionError::SealedTimestamp => {
                        "sealed source or receipt timestamp refused"
                    }
                    oa_regional_session::SessionError::ReceiptRegression => {
                        "receipt time moved backward"
                    }
                    oa_regional_session::SessionError::EqualTimeOrderRegression => {
                        "equal-time source order moved backward"
                    }
                    oa_regional_session::SessionError::SequenceRegression => {
                        "source sequence is not increasing"
                    }
                    oa_regional_session::SessionError::ReceiptGroupFull => {
                        "receipt group capacity reached"
                    }
                    oa_regional_session::SessionError::EventCountOverflow => {
                        "event counter overflow"
                    }
                    oa_regional_session::SessionError::SessionFull => {
                        "session event capacity reached"
                    }
                    oa_regional_session::SessionError::SourceShareFull => {
                        "source share of the session total reached"
                    }
                    oa_regional_session::SessionError::NoPendingGroup => {
                        "receipt group state invalid"
                    }
                    oa_regional_session::SessionError::RouteTextMissing => {
                        "route text is not held with its event"
                    }
                };
                let accounting = row_failure_accounting(&cursor, lines)?;
                return Err(CliError::Ordering {
                    line: line_number,
                    message,
                    accounting,
                });
            }
        };
        if let Some(batch) = completed {
            evidence.push(
                summarize_input_batch_with_limit(&batch, max_events_per_receipt)
                    .map_err(|_| CliError::TooManyEvents)?,
            );
        }
    }
    if let Some(batch) = flush_receipt_group(&mut cursor).map_err(|_| CliError::TooManyEvents)? {
        evidence.push(
            summarize_input_batch_with_limit(&batch, max_events_per_receipt)
                .map_err(|_| CliError::TooManyEvents)?,
        );
    }
    aside.share_refused = session_source_refused(&cursor);
    Ok(evidence)
}

/// Keeps a row that did not parse by line and kind (never its text): the first
/// `MAX_REJECTED_ROWS` are listed, the rest only counted.
fn set_aside_row(
    aside: &mut oa_regional_session::operator::SetAsideRows,
    line_number: usize,
    closed_groups: usize,
    kind: InputError,
) {
    if aside.rows.len() < oa_regional_session::runtime::MAX_REJECTED_ROWS {
        let line = u64::try_from(line_number).unwrap_or(u64::MAX);
        aside.rows.push((
            oa_regional_session::runtime::RejectedRow { line, kind },
            closed_groups,
        ));
    } else {
        aside.unlisted = aside.unlisted.saturating_add(1);
    }
}

/// The error with its line number turned from a line of the radar-stripped text into the line of
/// the recording file.
fn file_lines(error: CliError, side: &oa_regional_session::radar_input::RadarSide) -> CliError {
    let file = |line: usize| {
        usize::try_from(side.file_line(u64::try_from(line).unwrap_or(u64::MAX))).unwrap_or(line)
    };
    match error {
        CliError::BadLine {
            line,
            error,
            accounting,
        } => CliError::BadLine {
            line: file(line),
            error,
            accounting,
        },
        CliError::Ordering {
            line,
            message,
            accounting,
        } => CliError::Ordering {
            line: file(line),
            message,
            accounting,
        },
        other => other,
    }
}

fn cursor_total(cursor: &oa_regional_session::SessionCursor) -> u64 {
    session_total_events(cursor)
}

fn write_report(
    path: &Path,
    frames: &[FrameEvidence],
    altitude_out_of_range: u64,
    aside: &oa_regional_session::operator::SetAsideRows,
) -> Result<(), CliError> {
    oa_sealed::refuse_io(path).map_err(CliError::Io)?;
    if path.exists() {
        return Err(CliError::OutputExists);
    }
    fs::create_dir(path).map_err(CliError::Io)?;
    let report_path = path.join("session-report.tsv");
    oa_sealed::refuse_io(&report_path).map_err(CliError::Io)?;
    // seal-allow: create-new staging report output after its path passed the sealed guard
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&report_path)
        .map_err(CliError::Io)?;
    oa_sealed::Sealed::production()
        .verify_open(&report_path, &file)
        .map_err(CliError::Io)?;
    writeln!(file, "status\tSTAGED_INPUT_ONLY").map_err(CliError::Io)?;
    writeln!(file, "frame_count\t{}", frames.len()).map_err(CliError::Io)?;
    writeln!(
        file,
        "input_events\t{}",
        frames
            .iter()
            .map(|f| u64::from(f.input_events))
            .sum::<u64>()
    )
    .map_err(CliError::Io)?;
    writeln!(file, "altitude_out_of_range\t{altitude_out_of_range}").map_err(CliError::Io)?;
    // Written only when a row was set aside, so a clean input's report is unchanged.
    let set_aside = u64::try_from(aside.rows.len())
        .unwrap_or(u64::MAX)
        .saturating_add(aside.unlisted);
    if set_aside > 0 {
        writeln!(file, "rows_set_aside\t{set_aside}").map_err(CliError::Io)?;
        for (row, _) in &aside.rows {
            writeln!(file, "row_set_aside\t{}\t{:?}", row.line, row.kind).map_err(CliError::Io)?;
        }
    }
    // Written only when a source lost events to its share of the session total (OA-TRK-451).
    for (name, count) in SOURCE_NAMES.iter().zip(aside.share_refused) {
        if count > 0 {
            writeln!(file, "source_share_refused\t{name}\t{count}").map_err(CliError::Io)?;
        }
    }
    writeln!(file, "subsystem_execution\tNOT_IMPLEMENTED").map_err(CliError::Io)?;
    writeln!(file, "receipt_ns\tinput_events\tsurveillance\tflight\troute\tweather\tadaptation\tsource_clock_regressions").map_err(CliError::Io)?;
    for frame in frames {
        write!(file, "{}\t{}", frame.receipt_ns, frame.input_events).map_err(CliError::Io)?;
        for count in frame.source_events {
            write!(file, "\t{count}").map_err(CliError::Io)?;
        }
        writeln!(file, "\t{}", frame.source_clock_regressions).map_err(CliError::Io)?;
    }
    Ok(())
}

/// `replay-log`: rebuilds a session from the input log alone and prints one evidence line per
/// record; with `--check-evidence`, compares with the live run and names the first difference.
fn replay_input_log(
    log: Option<&std::path::Path>,
    model: Option<&oa_regional_session::cli::ModelSource>,
    safety: &oa_regional_session::cli::MsawSource,
    options: oa_regional_session::cli::RegionalSessionOptions,
    check: Option<&std::path::Path>,
) -> Result<(), CliError> {
    let (log, model) = log.zip(model).ok_or(CliError::Usage)?;
    oa_sealed::refuse_io(log).map_err(CliError::Io)?;
    let lines = oa_regional_session::cli::replay_input_log(log, model, safety, options, check)
        .map_err(CliError::Runtime)?;
    println!("{lines}");
    Ok(())
}

fn run() -> Result<(), CliError> {
    let Arguments {
        radar_fusion,
        weather,
        input,
        output,
        model,
        safety,
        performance,
        options,
        quarantine_release,
        input_log,
        check_evidence,
        entry_audit,
        replay_log,
    } = arguments()?;
    if replay_log {
        return replay_input_log(
            input_log.as_deref(),
            model.as_ref(),
            &safety,
            options,
            check_evidence.as_deref(),
        );
    }
    oa_sealed::refuse_io(&input).map_err(CliError::Io)?;
    oa_sealed::refuse_io(&output).map_err(CliError::Io)?;
    if let Some(oa_regional_session::cli::ModelSource::Snapshot(path)) = &model {
        oa_sealed::refuse_io(path).map_err(CliError::Io)?;
    }
    if let Some(oa_regional_session::cli::ModelSource::IssuedPackage { root, .. }) = &model {
        oa_sealed::refuse_io(root).map_err(CliError::Io)?;
    }
    if let Some(path) = &entry_audit {
        oa_sealed::refuse_io(path).map_err(CliError::Io)?;
    }
    if let Some(path) = &performance {
        oa_sealed::refuse_io(path).map_err(CliError::Io)?;
    }
    if let Some(request) = &quarantine_release {
        oa_sealed::refuse_io(&request.audit_log).map_err(CliError::Io)?;
    }
    let bytes = read_input(&input, input_byte_limit(options.profile))?;
    // A version-2 recording carries radar rows; the session reads its other rows exactly as
    // they would be without them.
    let mut radar =
        oa_regional_session::radar_input::prepare(&bytes, &input).map_err(CliError::Runtime)?;
    if radar_fusion.is_some() {
        match radar.as_mut() {
            Some(side) => side.set_fusion(radar_fusion),
            None => {
                return Err(CliError::Runtime(
                    "--radar-fusion needs a version-2 recording with radar".into(),
                ))
            }
        }
    }
    match model {
        Some(source) => oa_regional_session::cli::run_session_with_radar(
            oa_regional_session::cli::SessionInput {
                bytes: &bytes,
                radar: radar.as_ref(),
                input_log: input_log.as_deref(),
                entry_audit: entry_audit.as_deref(),
                weather: weather.as_ref().map(|(dir, setup)| (dir.as_path(), *setup)),
            },
            &output,
            &source,
            &safety,
            performance.as_deref(),
            options,
            quarantine_release.as_ref(),
        )
        .map_err(CliError::Runtime),
        None if weather.is_some() => Err(CliError::Usage),
        None => {
            let max_events = match options.profile {
                oa_regional_session::cli::RegionalCliProfile::Default => MAX_SESSION_EVENTS,
                oa_regional_session::cli::RegionalCliProfile::RecordedPeakRendered
                | oa_regional_session::cli::RegionalCliProfile::RecordedHourRendered => {
                    MAX_RECORDED_PROFILE_EVENTS
                }
            };
            let max_events_per_receipt = match options.profile {
                oa_regional_session::cli::RegionalCliProfile::RecordedHourRendered => {
                    RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT
                }
                oa_regional_session::cli::RegionalCliProfile::Default
                | oa_regional_session::cli::RegionalCliProfile::RecordedPeakRendered => {
                    MAX_EVENTS_PER_RECEIPT
                }
            };
            let mut altitude_out_of_range = 0;
            let mut aside = oa_regional_session::operator::SetAsideRows::default();
            let frames = match parse_input_counted(
                radar
                    .as_ref()
                    .map_or(bytes.as_slice(), |r| r.core_text().as_bytes()),
                max_events,
                max_events_per_receipt,
                &mut altitude_out_of_range,
                &mut aside,
            ) {
                Ok(frames) => frames,
                // A line the session names is a line of the file the technician holds.
                Err(error) => {
                    return Err(match &radar {
                        Some(side) => file_lines(error, side),
                        None => error,
                    })
                }
            };
            if let Some(side) = &radar {
                for (row, _) in &mut aside.rows {
                    row.line = side.file_line(row.line);
                }
                let radar_aside = side.set_aside();
                aside.rows.splice(0..0, radar_aside.rows.iter().copied());
                aside.unlisted = aside.unlisted.saturating_add(radar_aside.unlisted);
                let cap = oa_regional_session::runtime::MAX_REJECTED_ROWS;
                let over = aside.rows.len().saturating_sub(cap);
                aside.rows.truncate(cap);
                aside.unlisted = aside
                    .unlisted
                    .saturating_add(u64::try_from(over).unwrap_or(u64::MAX));
            }
            write_report(&output, &frames, altitude_out_of_range, &aside)?;
            if let Some(side) = &radar {
                let path = output.join("radar-input.tsv");
                oa_sealed::refuse_io(&path).map_err(CliError::Io)?;
                // seal-allow: create-new staging output beside the report after its path passed the sealed guard
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .map_err(CliError::Io)?;
                oa_sealed::Sealed::production()
                    .verify_open(&path, &file)
                    .map_err(CliError::Io)?;
                file.write_all(side.totals_tsv().as_bytes())
                    .and_then(|()| file.sync_all())
                    .map_err(CliError::Io)?;
            }
            Ok(())
        }
    }
}

fn main() {
    // The allocator setting comes before anything of size is allocated (OA-REG-064).
    oa_malloc_tune::fix_large_block_threshold();
    // Any panic ends the whole process at once, with its reason (OA-REG-114).
    oa_regional_session::host_faults::install_panic_abort();
    if let Err(error) = run() {
        let message = match error {
            CliError::Usage => "usage: oa-regional-session run --input FILE --out NEW_DIR (--snapshot FILE | --synthetic-model | --issued-package DIR --issued-manifest-sha256 PIN --processor-id ID) [--entry-audit NEW_FILE] [--msaw-inputs MANIFEST | --synthetic-msaw] [--performance MANIFEST] [--profile recorded-peak-rendered|recorded-hour-rendered --replay-start-ns NS --replay-end-ns NS [--replay-warmup-start-ns NS]] [--review-view zau|zau-detailed|ord] [--radar-fusion [--radar-registration]] [--quarantine-release-source flight-data|surveillance --quarantine-release-instance N --quarantine-release-item N --manual-handoff-ref TEXT --audit-registry FILE --audit-registry-sha256 SHA256 --audit-log FILE --audit-count N --audit-tail SHA256 --audit-principal N [--audit-role operate|configure] --audit-time-ns NS]; stage --input FILE --out NEW_DIR".to_owned(),
            CliError::Io(error) => format!("I/O error: {error}"),
            CliError::InputTooLarge { max_bytes } => format!(
                "input exceeds the {} MiB profile limit",
                max_bytes / (1024 * 1024)
            ),
            CliError::InvalidUtf8 => "input is not UTF-8".to_owned(),
            CliError::BadHeader => "expected header OA-RS<TAB>1".to_owned(),
            CliError::MissingHeader => "input header is missing".to_owned(),
            CliError::BadLine { line, error, accounting } => format!(
                "invalid protocol row at line {line}: {error:?}; normalized_event_rows admitted={} refused={} unexamined={} denominator={}",
                accounting.admitted, accounting.refused, accounting.unexamined, accounting.denominator,
            ),
            CliError::Ordering { line, message, accounting } => format!(
                "{message} at line {line}; normalized_event_rows admitted={} refused={} unexamined={} denominator={}",
                accounting.admitted, accounting.refused, accounting.unexamined, accounting.denominator,
            ),
            CliError::OutputExists => "output directory must not already exist".to_owned(),
            CliError::TooManyEvents => "session exceeds a bounded event or counter limit".to_owned(),
            CliError::Runtime(message) => message,
        };
        eprintln!("oa-regional-session: {message}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

    fn route_args(pairs: &[(&str, &str)]) -> Result<super::RouteArgs, CliError> {
        let mut args = super::RouteArgs::default();
        for (flag, value) in pairs {
            args.set(flag, value)?;
        }
        Ok(args)
    }

    // REQ: OA-FLT-062
    #[test]
    fn the_route_options_are_all_or_none_and_a_part_is_refused_naming_what_is_missing() {
        assert!(route_args(&[])
            .expect("none")
            .setup()
            .expect("none")
            .is_none());
        let all = [
            ("--route-limit-m", "1852.0005"),
            ("--route-raise-after", "3"),
            ("--route-clear-after", "2"),
            ("--route-max-gap-s", "90"),
            ("--route-work-cap", "40"),
        ];
        let setup = route_args(&all)
            .expect("all")
            .setup()
            .expect("all")
            .expect("on");
        assert_eq!(
            (
                setup.limit_mm,
                setup.raise_after,
                setup.clear_after,
                setup.gap_s,
                setup.work_cap
            ),
            (1_852_001, 3, 2, 90, 40)
        );
        for left_out in 0..all.len() {
            let part: Vec<_> = all
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != left_out)
                .map(|(_, pair)| *pair)
                .collect();
            let Err(CliError::Runtime(message)) = route_args(&part).expect("part").setup() else {
                panic!("a part of the options is refused");
            };
            assert!(message.contains(all[left_out].0), "{message}");
            assert_eq!(message.matches("--route-").count(), 1, "{message}");
        }
    }

    // REQ: OA-FLT-062
    #[test]
    fn a_route_option_is_given_once_and_a_bad_value_or_limit_is_refused() {
        assert!(route_args(&[("--route-work-cap", "1"), ("--route-work-cap", "2")]).is_err());
        assert!(route_args(&[("--route-work-cap", "-1")]).is_err());
        assert!(route_args(&[("--route-work-cap", "65536")]).is_err());
        assert!(route_args(&[("--route-raise-after", "256")]).is_err());
        assert!(route_args(&[("--route-limit-m", "x")]).is_err());
        for bad in ["-1", "NaN", "4294968", "inf"] {
            assert!(
                matches!(
                    route_args(&[("--route-limit-m", bad)]),
                    Err(CliError::Runtime(_))
                ),
                "{bad}"
            );
        }
        assert!(route_args(&[("--route-limit-m", "4294967.295")]).is_ok());
    }

    use super::{
        input_byte_limit, load_quarantine_principal_registry, parse_cli_profile, parse_frame_size,
        parse_input, parse_input_with_limit, parse_input_with_profile_limits, read_bounded_bytes,
        read_input, read_pinned_registry_text, session_options, session_options_with_warmup,
        CliError, FrameEvidence, InputError, RowAccounting, MAX_EVENTS_PER_RECEIPT,
        MAX_INPUT_BYTES, MAX_RECORDED_HOUR_INPUT_BYTES, MAX_RECORDED_PROFILE_EVENTS,
        RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT,
    };
    use oa_regional_session::cli::RegionalCliProfile;
    use oa_regional_session::surveillance;
    use std::ffi::OsString;
    use std::fs::OpenOptions;
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    const ROW: &str = "v1\t1000\t900\t{sequence}\tADAPTATION\t00000000000000000000000000000385\tABC123\tZAU1\tFEED\tUP\t1";
    static REGISTRY_TEST_ID: AtomicU64 = AtomicU64::new(0);
    static INPUT_TEST_ID: AtomicU64 = AtomicU64::new(0);
    const HOUR_NS: i64 = 3_600 * 1_000_000_000;

    fn input_test_path(label: &str) -> PathBuf {
        let id = INPUT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "oa-regional-input-{label}-{}-{id}.bin",
            std::process::id()
        ))
    }

    // REQ: OA-REG-019
    #[test]
    fn recorded_hour_has_separate_byte_cap_and_requires_one_exact_window() {
        let default = RegionalCliProfile::Default;
        let peak = parse_cli_profile("recorded-peak-rendered").expect("legacy profile parses");
        let hour = parse_cli_profile("recorded-hour-rendered").expect("hour profile parses");
        assert_eq!(input_byte_limit(default), MAX_INPUT_BYTES);
        assert_eq!(input_byte_limit(peak), MAX_INPUT_BYTES);
        assert_eq!(input_byte_limit(hour), MAX_RECORDED_HOUR_INPUT_BYTES);
        assert!(session_options(default, None, None).is_ok());
        assert!(session_options(peak, None, None).is_ok());
        assert!(session_options(hour, None, None).is_err());
        assert!(session_options(default, Some(0), Some(HOUR_NS)).is_err());
        assert!(session_options(hour, Some(0), None).is_err());
        assert!(session_options(hour, Some(0), Some(HOUR_NS)).is_ok());
        assert!(parse_cli_profile("unbounded").is_err());
    }

    // REQ: OA-REG-019
    #[test]
    fn replay_cli_parser_requires_both_window_flags_only_for_hour_profile() {
        let mut replay = super::ReplayArgs::default();
        let mut profile_value = vec![OsString::from("recorded-hour-rendered")].into_iter();
        super::parse_replay_option("--profile", &mut profile_value, &mut replay)
            .expect("synthetic test value");
        let mut start_value = vec![OsString::from("0")].into_iter();
        super::parse_replay_option("--replay-start-ns", &mut start_value, &mut replay)
            .expect("synthetic test value");
        let mut end_value = vec![OsString::from(HOUR_NS.to_string())].into_iter();
        super::parse_replay_option("--replay-end-ns", &mut end_value, &mut replay)
            .expect("synthetic test value");
        let options = session_options(
            replay.profile.expect("synthetic test value"),
            replay.start_ns,
            replay.end_ns,
        )
        .expect("hour profile has one validated half-open window");
        assert_eq!(options.profile, RegionalCliProfile::RecordedHourRendered);
        assert!(options.recorded_hour.is_some());

        assert!(session_options(RegionalCliProfile::RecordedHourRendered, None, None).is_err());
        assert!(session_options(RegionalCliProfile::Default, Some(0), Some(HOUR_NS)).is_err());
        assert!(session_options(RegionalCliProfile::Default, Some(0), None).is_err());
        assert!(session_options(RegionalCliProfile::Default, None, Some(HOUR_NS)).is_err());
        let mut duplicate_profile = vec![OsString::from("recorded-peak-rendered")].into_iter();
        assert!(
            super::parse_replay_option("--profile", &mut duplicate_profile, &mut replay).is_err()
        );
    }

    // Mutation killed: allowing an unbounded or display-after warmup interval.
    // REQ: OA-REG-019
    #[test]
    fn warmup_option_requires_a_bounded_whole_second_recorded_window() {
        let display_start = HOUR_NS * 4;
        let display_end = display_start + HOUR_NS;
        let warmup_start = display_start - 600 * surveillance::SECOND_NS;
        let options = session_options_with_warmup(
            RegionalCliProfile::RecordedHourRendered,
            Some(display_start),
            Some(display_end),
            Some(warmup_start),
        )
        .expect("ten-minute warmup interval");
        let window = options.recorded_hour.expect("recorded-hour selection");
        assert_eq!(window.warmup_start_ns, Some(warmup_start));
        assert_eq!(
            ((window.start_ns - window.warmup_start_ns.expect("parsed warmup start"))
                / surveillance::SECOND_NS) as usize,
            ((display_start - warmup_start) / surveillance::SECOND_NS) as usize
        );
        assert_eq!(
            window.frame_count(),
            ((display_end - display_start) / surveillance::SECOND_NS) as usize
        );
        assert!(session_options_with_warmup(
            RegionalCliProfile::RecordedHourRendered,
            Some(display_start),
            Some(display_end),
            Some(warmup_start - surveillance::SECOND_NS),
        )
        .is_err());
        assert!(session_options_with_warmup(
            RegionalCliProfile::RecordedHourRendered,
            Some(display_start),
            Some(display_end),
            Some(display_start + surveillance::SECOND_NS),
        )
        .is_err());
        assert!(session_options_with_warmup(
            RegionalCliProfile::RecordedHourRendered,
            Some(display_start),
            Some(display_end),
            Some(warmup_start + 1),
        )
        .is_err());
        assert!(session_options_with_warmup(
            RegionalCliProfile::RecordedHourRendered,
            None,
            None,
            Some(warmup_start),
        )
        .is_err());
    }

    // Mutation killed: silently ignoring the explicit warmup CLI flag.
    // REQ: OA-REG-019
    #[test]
    fn replay_cli_parser_preserves_explicit_warmup_start() {
        let mut replay = super::ReplayArgs::default();
        let warmup_start_ns = 1_700_000_000_000_000_000i64;
        let mut warmup = vec![OsString::from(warmup_start_ns.to_string())].into_iter();
        super::parse_replay_option("--replay-warmup-start-ns", &mut warmup, &mut replay)
            .expect("synthetic warmup flag");
        assert_eq!(replay.warmup_start_ns, Some(warmup_start_ns));
        assert!(super::parse_replay_option(
            "--replay-warmup-start-ns",
            &mut Vec::<OsString>::new().into_iter(),
            &mut replay,
        )
        .is_err());
    }

    // Mutation killed: silently mapping unknown review views to a default camera.
    // REQ: OA-REG-019
    #[test]
    fn replay_cli_parser_accepts_only_named_review_view_presets() {
        let mut replay = super::ReplayArgs::default();
        let mut view = vec![OsString::from("ord")].into_iter();
        super::parse_replay_option("--review-view", &mut view, &mut replay)
            .expect("recognized ORD review preset");
        assert_eq!(
            replay.review_view,
            Some(oa_regional_session::cli::RegionalReviewView::OrdCentered)
        );
        let mut detailed = super::ReplayArgs::default();
        let mut detailed_value = vec![OsString::from("zau-detailed")].into_iter();
        super::parse_replay_option("--review-view", &mut detailed_value, &mut detailed)
            .expect("recognized detailed ZAU review preset");
        assert_eq!(
            detailed.review_view,
            Some(oa_regional_session::cli::RegionalReviewView::ZauDetailed)
        );
        assert!(super::parse_review_view("unspecified-view").is_err());
        assert!(super::parse_replay_option(
            "--review-view",
            &mut Vec::<OsString>::new().into_iter(),
            &mut replay,
        )
        .is_err());
    }

    // REQ: OA-REG-019
    #[test]
    fn bounded_input_reader_accepts_exact_limit_and_refuses_one_more_byte() {
        let limit = 4_u64;
        assert_eq!(
            read_bounded_bytes(Cursor::new(b"abcd"), limit).expect("synthetic test value"),
            b"abcd"
        );
        assert!(matches!(
            read_bounded_bytes(Cursor::new(b"abcde"), limit),
            Err(CliError::InputTooLarge { max_bytes }) if max_bytes == limit
        ));
    }

    // REQ: OA-REG-019
    #[test]
    fn recorded_hour_reader_admits_more_than_legacy_cap_and_refuses_its_own_cap() {
        let path = input_test_path("large");
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .expect("create synthetic sparse input");
        file.set_len(MAX_INPUT_BYTES + 1)
            .expect("set synthetic input length");
        drop(file);

        assert!(matches!(
            read_input(&path, input_byte_limit(RegionalCliProfile::Default)),
            Err(CliError::InputTooLarge { max_bytes }) if max_bytes == MAX_INPUT_BYTES
        ));
        let hour_bytes = read_input(
            &path,
            input_byte_limit(RegionalCliProfile::RecordedHourRendered),
        )
        .expect("hour profile accepts the same bounded input");
        assert_eq!(
            u64::try_from(hour_bytes.len()).expect("synthetic test value"),
            MAX_INPUT_BYTES + 1
        );
        drop(hour_bytes);
        std::fs::remove_file(&path).expect("remove synthetic input");

        let oversized_path = input_test_path("over-cap");
        let oversized = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&oversized_path)
            .expect("create synthetic over-cap input");
        oversized
            .set_len(MAX_RECORDED_HOUR_INPUT_BYTES + 1)
            .expect("set synthetic over-cap length");
        drop(oversized);
        assert!(matches!(
            read_input(
                &oversized_path,
                input_byte_limit(RegionalCliProfile::RecordedHourRendered)
            ),
            Err(CliError::InputTooLarge { max_bytes })
                if max_bytes == MAX_RECORDED_HOUR_INPUT_BYTES
        ));
        std::fs::remove_file(oversized_path).expect("remove synthetic over-cap input");
    }

    // REQ: OA-AUDIT-002, OA-AUDIT-008
    #[test]
    fn quarantine_cli_derives_release_role_from_pinned_registry() {
        let id = REGISTRY_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "oa-regional-quarantine-registry-{}-{id}.tsv",
            std::process::id()
        ));
        let bytes = b"OACERT-LOCAL-PRINCIPALS-V1\n51\toperate\n52\tmonitor\n";
        std::fs::write(&path, bytes).expect("write synthetic registry");
        let pin = oa_sha256::sha256(bytes);
        assert!(load_quarantine_principal_registry(
            &path,
            pin,
            51,
            Some(oa_audit_core::Role::Operate)
        )
        .is_ok());
        assert!(load_quarantine_principal_registry(
            &path,
            pin,
            51,
            Some(oa_audit_core::Role::Monitor)
        )
        .is_err());
        assert!(load_quarantine_principal_registry(
            &path,
            pin,
            52,
            Some(oa_audit_core::Role::Monitor)
        )
        .is_err());
        assert!(load_quarantine_principal_registry(&path, [0; 32], 51, None).is_err());
        let _ = std::fs::remove_file(path);
    }

    // REQ: OA-AUDIT-002, OA-AUDIT-008
    #[test]
    fn the_registry_text_the_log_keeps_is_the_file_the_pin_covers() {
        let id = REGISTRY_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "oa-regional-quarantine-pinned-text-{}-{id}.tsv",
            std::process::id()
        ));
        let bytes = b"OACERT-LOCAL-PRINCIPALS-V1\n51\toperate\n52\tmonitor\n";
        std::fs::write(&path, bytes).expect("write synthetic registry");
        let pin = oa_sha256::sha256(bytes);
        // The exact bytes come back, not a stand-in for them.
        assert_eq!(
            read_pinned_registry_text(&path, pin).expect("pinned file reads"),
            bytes.to_vec()
        );
        // A file one byte off its pin is refused, whichever byte moved.
        for index in [0, bytes.len() / 2, bytes.len() - 1] {
            let mut changed = bytes.to_vec();
            *changed.get_mut(index).expect("index in range") ^= 1;
            std::fs::write(&path, &changed).expect("rewrite synthetic registry");
            let refused = read_pinned_registry_text(&path, pin);
            assert!(
                matches!(&refused, Err(CliError::Runtime(message))
                    if message == "quarantine principal registry changed after it was pinned"),
                "a changed registry must be refused"
            );
        }
        // The pin of the empty file does not admit this file either.
        std::fs::write(&path, bytes).expect("restore synthetic registry");
        assert!(read_pinned_registry_text(&path, oa_sha256::sha256(b"")).is_err());
        let _ = std::fs::remove_file(path);
    }

    fn bad_line_accounting(
        result: Result<Vec<FrameEvidence>, CliError>,
        expected: InputError,
    ) -> RowAccounting {
        match result {
            Err(CliError::BadLine {
                error, accounting, ..
            }) => {
                assert_eq!(error, expected);
                accounting
            }
            _ => RowAccounting {
                admitted: u64::MAX,
                refused: 0,
                unexamined: 0,
                denominator: 0,
            },
        }
    }

    // REQ: OA-REG-027
    #[test]
    fn staged_input_counts_each_position_whose_altitude_was_outside_the_bounds() {
        // Three positions at one receipt: 100,001 ft and -2,001 ft are 1 ft outside and dropped
        // (2 counted), 100,000 ft is inside (not counted). All three rows are admitted.
        let row = |sequence: u32, altitude: i32| {
            format!(
                "v1\t2000000000\t1000000000\t{sequence}\tSURVEILLANCE\t0\tabcdef\tZAU1\tPOS\t410000000\t-870000000\t{altitude}\t123\t-456\t500\n"
            )
        };
        let input = format!(
            "OA-RS\t1\n{}{}{}",
            row(1, 100_001),
            row(2, -2_001),
            row(3, 100_000)
        );
        let mut counted = 0;
        let frames = super::parse_input_counted(
            input.as_bytes(),
            MAX_RECORDED_PROFILE_EVENTS,
            MAX_EVENTS_PER_RECEIPT,
            &mut counted,
            &mut oa_regional_session::operator::SetAsideRows::default(),
        )
        .expect("rows admitted");
        assert_eq!(counted, 2);
        assert_eq!(
            frames
                .iter()
                .map(|f| u64::from(f.input_events))
                .sum::<u64>(),
            3
        );
    }

    fn ordering_accounting(
        result: Result<Vec<FrameEvidence>, CliError>,
        expected: &'static str,
    ) -> RowAccounting {
        match result {
            Err(CliError::Ordering {
                message,
                accounting,
                ..
            }) => {
                assert_eq!(message, expected);
                accounting
            }
            _ => RowAccounting {
                admitted: u64::MAX,
                refused: 0,
                unexamined: 0,
                denominator: 0,
            },
        }
    }

    // REQ: OA-TRN-008
    #[test]
    fn the_evidence_run_refuses_a_recording_with_a_simulated_line() {
        let error = parse_input(b"OA-RS\t1\nSIMULATED\t1\n").expect_err("refused");
        assert!(
            format!("{error:?}").contains("A LIVE SESSION REFUSES SIMULATED INPUT: --input"),
            "{error:?}"
        );
    }

    // REQ: OA-REG-019
    #[test]
    fn selected_event_limit_controls_parser_capacity_without_changing_the_default() {
        let first = ROW.replace("{sequence}", "1");
        let second = ROW.replace("{sequence}", "2");
        let input = format!("OA-RS\t1\n{first}\n{second}\n");
        assert!(parse_input_with_limit(input.as_bytes(), 2).is_ok());
        assert_eq!(
            ordering_accounting(
                parse_input_with_limit(input.as_bytes(), 1),
                "session event capacity reached"
            ),
            RowAccounting {
                admitted: 1,
                refused: 1,
                unexamined: 0,
                denominator: 2,
            }
        );
        assert!(parse_input(input.as_bytes()).is_ok());
    }

    #[test]
    // Mutation killed: restoring pre-runtime cutoff admission drops or refuses dense source rows.
    fn recorded_hour_preflight_keeps_dense_receipt_for_runtime_classification() {
        let rows = (1..=MAX_EVENTS_PER_RECEIPT + 1)
            .map(|sequence| ROW.replace("{sequence}", &sequence.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        let input = format!("OA-RS\t1\n{rows}\n");
        let hour = parse_input_with_profile_limits(
            input.as_bytes(),
            MAX_RECORDED_PROFILE_EVENTS,
            RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT,
        )
        .expect("the source cursor preserves dense receipts for runtime classification");
        assert_eq!(hour.len(), 1);
        assert_eq!(
            hour.first()
                .expect("the dense receipt emits one frame")
                .input_events as usize,
            MAX_EVENTS_PER_RECEIPT + 1
        );

        let default = parse_input_with_profile_limits(
            input.as_bytes(),
            MAX_RECORDED_PROFILE_EVENTS,
            MAX_EVENTS_PER_RECEIPT,
        )
        .expect("parser admission does not classify the receipt against live runtime state");
        assert_eq!(default.len(), hour.len());
        assert_eq!(
            default.first().expect("dense default frame").input_events as usize,
            hour.first().expect("dense recorded frame").input_events as usize
        );
    }

    #[test]
    fn a_source_after_receipt_row_counts_the_refusal_and_unexamined_suffix() {
        let first = ROW.replace("{sequence}", "1");
        let last = ROW.replace("{sequence}", "2");
        let late = first.replace("\t1000\t900\t", "\t900\t1000\t");
        let input = format!("OA-RS\t1\n{first}\n{late}\n{last}\n");
        assert_eq!(
            bad_line_accounting(
                parse_input(input.as_bytes()),
                InputError::SourceAfterReceipt
            ),
            RowAccounting {
                admitted: 1,
                refused: 1,
                unexamined: 1,
                denominator: 3,
            }
        );
    }

    fn staged_rows(
        text: &str,
    ) -> (
        Vec<FrameEvidence>,
        oa_regional_session::operator::SetAsideRows,
    ) {
        let mut aside = oa_regional_session::operator::SetAsideRows::default();
        let frames = super::parse_input_counted(
            text.as_bytes(),
            MAX_RECORDED_PROFILE_EVENTS,
            MAX_EVENTS_PER_RECEIPT,
            &mut 0,
            &mut aside,
        )
        .expect("the stage goes on");
        (frames, aside)
    }

    // Mutation killed: stopping the stage at a row that does not parse, a wrong line number, a
    // row that changes a frame, the listed bound off by one.
    // REQ: OA-REG-072
    #[test]
    fn a_bad_row_is_set_aside_by_line_and_the_staged_frames_are_alike() {
        let good: Vec<String> = (1..=5)
            .map(|n| {
                ROW.replace("1000", &(n * 1000).to_string())
                    .replace("{sequence}", &n.to_string())
            })
            .collect();
        let clean = format!("OA-RS\t1\n{}\n", good.join("\n"));
        let (clean_frames, clean_aside) = staged_rows(&clean);
        assert!(clean_aside.rows.is_empty() && clean_aside.unlisted == 0);
        let faults = [
            ("bad".to_owned(), InputError::BadFieldCount),
            (good[0].replacen("v1", "v9", 1), InputError::BadVersion),
            (
                good[0].replacen("\t900\t", "\tx\t", 1),
                InputError::InvalidInteger,
            ),
            (
                "x".repeat(oa_regional_session::MAX_EVENT_LINE_BYTES + 1),
                InputError::RowTooLong,
            ),
        ];
        for (fault, expected) in &faults {
            for at in [0, 2, good.len()] {
                let mut lines = good.clone();
                lines.insert(at, fault.clone());
                let text = format!("OA-RS\t1\n{}\n", lines.join("\n"));
                let (frames, aside) = staged_rows(&text);
                assert_eq!(aside.unlisted, 0);
                assert_eq!(aside.rows.len(), 1);
                assert_eq!(aside.rows[0].0.line, (at + 2) as u64);
                assert_eq!(aside.rows[0].0.kind, *expected);
                assert_eq!(frames, clean_frames);
            }
        }
        let bound = oa_regional_session::runtime::MAX_REJECTED_ROWS;
        for bad in [bound - 1, bound, bound + 1] {
            let text = format!(
                "OA-RS\t1\n{}\n{}{}\n",
                good[0],
                "bad\n".repeat(bad),
                good[1..].join("\n")
            );
            let (frames, aside) = staged_rows(&text);
            assert_eq!(aside.rows.len(), bad.min(bound));
            assert_eq!(aside.unlisted, (bad - bad.min(bound)) as u64);
            assert_eq!(aside.rows[0].0.line, 3);
            assert_eq!(frames, clean_frames);
        }
    }

    // Derivation: a cursor of 1,000 events guarantees flight, route, weather and adaptation a
    // hundredth each, 10, and surveillance a hundredth in all over its six sensors, 2 for each of
    // the first four and 1 for the last two; a flood of 1,000 rows of one sensor (direct ADS-B) is
    // admitted while the other accounts' unused 48 stay free (four sources of 10, three sensors of
    // 2 and two of 1), so 952 are admitted and 48 are refused
    // as that source's own. The adaptation row after them is under its share, so it is admitted and
    // the run completes: 953 events in all, the 48 counted by source in the report. The refusal of
    // the whole total would have ended the run at row 953.
    // REQ: OA-TRK-451, OA-TRK-466
    #[test]
    fn a_surveillance_flood_past_its_share_leaves_the_rows_after_it_and_is_counted_by_source() {
        const POS: &str = "v1\t{receipt}\t{source}\t{sequence}\tSURVEILLANCE\t00000000000000000000000000003344\tABCDEF\tZAU1\tPOS\t410000000\t-870000000\t-\t123\t-456\t0";
        let mut rows: Vec<String> = (1..=1_000u64)
            .map(|n| {
                POS.replace("{receipt}", &(1_000_000 + n * 1_000).to_string())
                    .replace("{source}", &(999_000 + n * 1_000).to_string())
                    .replace("{sequence}", &n.to_string())
            })
            .collect();
        rows.push(
            ROW.replace("1000", "5000000")
                .replace("900", "4999000")
                .replace("{sequence}", "1"),
        );
        let text = format!("OA-RS\t1\n{}\n", rows.join("\n"));
        let mut aside = oa_regional_session::operator::SetAsideRows::default();
        let frames = super::parse_input_counted(
            text.as_bytes(),
            1_000,
            MAX_EVENTS_PER_RECEIPT,
            &mut 0,
            &mut aside,
        )
        .expect("the run completes");
        let admitted: u64 = frames.iter().map(|f| u64::from(f.input_events)).sum();
        assert_eq!(admitted, 953);
        assert_eq!(aside.share_refused, [48, 0, 0, 0, 0]);
        assert!(aside.rows.is_empty() && aside.unlisted == 0);
        assert_eq!(
            frames.last().map(|f| f.source_events),
            Some([0, 0, 0, 0, 1]),
            "the adaptation row after the flood is admitted"
        );
        let dir = input_test_path("share-refused");
        super::write_report(&dir, &frames, 0, &aside).expect("report");
        let report = std::fs::read_to_string(dir.join("session-report.tsv")).expect("read");
        assert!(
            report.contains("source_share_refused\tsurveillance\t48\n"),
            "{report}"
        );
        assert!(
            !report.contains("source_share_refused\tadaptation"),
            "{report}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn misordered_row_counts_the_refusal_and_unexamined_suffix() {
        let first = ROW.replace("1000", "2000").replace("{sequence}", "1");
        let backwards = ROW.replace("{sequence}", "2");
        let later = ROW.replace("1000", "3000").replace("{sequence}", "3");
        let input = format!("OA-RS\t1\n{first}\n{backwards}\n{later}\n");
        assert_eq!(
            ordering_accounting(parse_input(input.as_bytes()), "receipt time moved backward"),
            RowAccounting {
                admitted: 1,
                refused: 1,
                unexamined: 1,
                denominator: 3,
            }
        );
    }

    #[test]
    // Mutation killed: charging unclassified phase rows against the default semantic budget.
    fn parser_preserves_the_full_receipt_for_runtime_admission() {
        let mut input = String::from("OA-RS\t1\n");
        for sequence in 1..=MAX_EVENTS_PER_RECEIPT {
            input.push_str(&ROW.replace("{sequence}", &sequence.to_string()));
            input.push('\n');
        }
        input.push_str(&ROW.replace("{sequence}", &(MAX_EVENTS_PER_RECEIPT + 1).to_string()));
        input.push('\n');
        input.push_str(&ROW.replace("{sequence}", &(MAX_EVENTS_PER_RECEIPT + 2).to_string()));
        input.push('\n');
        let frames = parse_input(input.as_bytes())
            .expect("runtime owns critical-event classification and capacity refusal");
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames
                .first()
                .expect("one dense receipt frame")
                .input_events as usize,
            MAX_EVENTS_PER_RECEIPT + 2
        );
    }

    // REQ: OA-DSP-127
    #[test]
    fn a_frame_size_is_two_plain_numbers_from_1_to_16384() {
        let ok = |text: &str| parse_frame_size(text).ok();
        assert_eq!(ok("1920x1080"), Some((1920, 1080)));
        assert_eq!(ok("1x16384"), Some((1, 16_384)));
        for bad in [
            "0x600",
            "800x0",
            "16385x600",
            "800x16385",
            "800",
            "x600",
            "800x",
            "+800x600",
            "8 00x600",
            "800x600x1",
            "-1x5",
        ] {
            assert_eq!(ok(bad), None, "{bad}");
        }
    }
}

#[cfg(test)]
#[path = "main_seventh_tests.rs"]
mod seventh_tests;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod weather_flag_tests {
    use super::*;

    // `--weather` names a directory once and `--weather-mode` its mode, on a command that runs a
    // session: a mode alone, a second directory, an unknown mode and `stage` are refused, and a
    // run without it draws none.
    // REQ: OA-WX-021
    #[test]
    fn the_weather_flags_are_taken_once_and_only_by_a_command_that_runs() {
        let parse = |command: &str, extra: &[&str]| {
            let mut all = vec![
                command,
                "--input",
                "in",
                "--out",
                "out",
                "--synthetic-model",
            ];
            all.extend_from_slice(extra);
            arguments_from(all.iter().map(std::ffi::OsString::from)).map(|a| a.weather)
        };
        let (dir, setup) = parse("run", &["--weather", "w", "--weather-mode", "terminal"])
            .ok()
            .unwrap()
            .unwrap();
        assert_eq!(dir, PathBuf::from("w"));
        assert_eq!(setup.mode, oa_wx::Mode::Terminal);
        let (_, setup) = parse("run", &["--weather", "w"]).ok().unwrap().unwrap();
        assert_eq!(setup.mode, oa_regional_session::weather::DEFAULT_MODE);
        assert!(parse("run", &[]).ok().unwrap().is_none());
        assert!(parse("run", &["--weather-mode", "terminal"]).is_err());
        assert!(parse("run", &["--weather", "w", "--weather", "w"]).is_err());
        assert!(parse("run", &["--weather", "w", "--weather-mode", "tower"]).is_err());
        assert!(parse("stage", &["--weather", "w"]).is_err());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod wake_flag_tests {
    use super::*;

    const CONFIG: &str = "caution_margin_m 926\nfinal 27 lat_e7=413000000 lon_e7=-860000000 course_mdeg=270000 length_m=19000 half_width_m=500 floor_ft=0 ceiling_ft=20000\n";

    fn parse(args: &[&str]) -> Result<Arguments, CliError> {
        arguments_from(args.iter().map(std::ffi::OsString::from))
    }

    // `--wake-config` names a file once, on a command that runs a session (OA-DSP-155): the file is
    // read and parsed, a second one is refused, `stage` takes none, and a run without it has none.
    // REQ: OA-DSP-155
    #[test]
    fn the_wake_config_flag_is_taken_once_and_only_by_a_command_that_runs() {
        let path = std::env::temp_dir().join(format!("oa-wake-flag-{}.cfg", std::process::id()));
        std::fs::write(&path, CONFIG).unwrap();
        let file = path.to_str().unwrap();
        let base = ["run", "--input", "in", "--out", "out", "--synthetic-model"];
        let with = |extra: &[&str]| {
            let mut all = base.to_vec();
            all.extend_from_slice(extra);
            parse(&all)
        };
        let one = with(&["--wake-config", file]).ok().unwrap();
        let held = one.options.wake.unwrap();
        assert_eq!(held.sha256(), oa_sha256::sha256(CONFIG.as_bytes()));
        assert_eq!(held.finals().len(), 1);
        assert!(with(&[]).ok().unwrap().options.wake.is_none());
        assert!(with(&["--wake-config", file, "--wake-config", file]).is_err());
        assert!(parse(&[
            "stage",
            "--input",
            "in",
            "--out",
            "out",
            "--wake-config",
            file
        ])
        .is_err());
        assert!(with(&["--wake-config"]).is_err());
        std::fs::write(&path, "caution_margin_m 0\n").unwrap();
        assert!(matches!(
            with(&["--wake-config", file]),
            Err(CliError::Runtime(text)) if text.contains("caution_margin_m 0")
        ));
        let _ = std::fs::remove_file(&path);
    }
}
