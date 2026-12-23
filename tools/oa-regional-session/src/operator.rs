//! Operated recorded-session console (shell, B1/B3/C6). Recorded source times remain replay
//! cutoffs; command receipt times are the next recorded cutoff, never a live-clock assertion.

use crate::input::{
    EventKind, Identity, NormalizedEvent, OperatorCommand, SourceKind, MAX_EVENT_LINE_BYTES,
};
use crate::input_log::{apply_with, Applied, Evidence, InputSide, LogInput, Outcome};
use crate::input_log_file::FileLog;
use crate::input_log_more::{EntryLog, EntryLogResult};
use crate::runtime::{
    regional_adaptation_sha256, regional_frame_spec, regional_new_from_issued_package,
    regional_new_with_profile, regional_pixels, RegionalFrame, RegionalRuntime,
};
use crate::session::{flush_receipt_group, session_cursor_new, ReceiptBatch};
use crate::surveillance::{FRAME_HEIGHT, FRAME_WIDTH, MAX_FRAMES};
use oa_airspace::core::model::Model;
use oa_display::console::ConsoleAction;
use oa_display::core::ctl_tools::CtlCommand;
use oa_display::interaction::{
    FlightIdentity, Intent, PendingTake, TakeConfirm, TargetView, ENTRY_MESSAGES,
};
use oa_display_interface::EntryRequest;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Bytes reserved for the report of a frame: its fixed part and the items of a frame that holds
/// the most the presentation frame has room for.
const REPORT_BUFFER: usize =
    oa_display_interface::REPORT_HEADER_LEN + oa_display_interface::REPORT_ITEM_LEN * 672;

pub const MAX_RECORDING_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SCRIPT_BYTES: usize = 64 * 1024;
pub const MAX_SCRIPT_ACTIONS: usize = 4096;
pub const MAX_ACTION_BYTES: usize = 128;
/// The longest line of a conflict-alert control command (`crate::ca_console`), in bytes.
///
/// Derivation, longest legal form of each verb with its widest fields: `CA_INHIBIT ` 11, a
/// principal of 20 digits and a space 21, `configure ` 10, seconds of 10 digits 11, two altitudes
/// of 11 characters (`-2147483648`) and a space each 24, 32 vertices of `-90.0000000,-180.0000000`
/// (24) joined by 31 slashes 799 with a space 800, and a reason of 32: 11, 21, 10, 11, 24, 800 and
/// 32 make 909. The terrain verbs take no area and fit the 128 of every other action: the longest,
/// `TERRAIN_INHIBIT_AIRCRAFT ` 25, 21, 10, an address of at most 8 and a space 9, a case of 15 and a
/// space 16 and a reason of 32 make 113. `CA_GROUP` is shorter: 9, 21, 10, 11, (64 addresses of 7 hex digits and 63
/// commas = 511), 1 and 32 make 595. 1,024 holds both with room for extra white space; every other
/// action keeps [`MAX_ACTION_BYTES`].
pub const MAX_CONTROL_ACTION_BYTES: usize = 1024;
pub const MAX_OPERATOR_QUEUE: usize = 8;
/// How long an entry's own result stays on the console row, in recorded nanoseconds.
const RESULT_SHOW_NS: i64 = 5_000_000_000;
const MAX_RESULTS_SHOWN: usize = 3;
/// The audit chain of controller entries, written beside the journal.
pub const ENTRY_AUDIT_FILE: &str = "entry-audit.log";
/// The record of entries refused at a console limit, a chain of its own beside the entry chain
/// (OA-REG-082): not in any frame's evidence and not in a replay.
pub const REFUSAL_AUDIT_FILE: &str = "refusal-audit.log";
/// Journal room one entry may need. An entry starts only with this much room left below
/// [`JOURNAL_CLOSE_ROOM`]'s line, so a full journal refuses the entry rather than let it take
/// effect unlogged. One entry writes a few rows of at most a few hundred bytes each.
const JOURNAL_ENTRY_ROOM: usize = 256 * 1024;
/// Journal room kept for the QUIT that ends the session. Event and refusal rows stop before it.
const JOURNAL_CLOSE_ROOM: usize = 4096;
/// Console redraws one entry may make. The most is a NEXT that refuses eight queued commands
/// (one redraw each), clears the selection and draws the frame row, with a take expiring before
/// it: 11. Every other entry makes at most four.
const PRESENTATION_ENTRY_UPDATES: usize = 16;
/// The last console redraws, kept for the rows that refuse an entry and for input-loss notices.
const PRESENTATION_REFUSAL_RESERVE: usize = 128;
const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;
// 512 MiB from 256 (17 Dec 2026): the debug test executable passed 256 MiB; it is hashed
// incrementally, so the bound limits only the read.
const MAX_EXECUTABLE_BYTES: usize = 512 * 1024 * 1024;
const MAX_FRAME_REPORT_BYTES: usize = 512 * 1024;
const MAX_PROCESSOR_REPORT_BYTES: usize = 1024 * 1024;
const NATIVE_IDLE_LIMIT_SECONDS: u64 = 300;
const DEFAULT_IDLE_LIMIT_SECONDS: u64 = 60;
const MAX_NATIVE_BUFFER_BYTES: usize = 64 * 1024 * 1024;
// Row w2-66: the session has no total of polls or seconds; the console runs until the technician
// quits or the idle limit ends it. What stays is a bound on the rate of charged polls, so a loop
// that stopped waiting is still caught. A charged pass waited at least `IDLE_PASS_WAIT_MS` (25 ms)
// in poll, so at most 40 are charged a second and 2,400 in a window; the limit leaves 25 % over
// that for the clock's rounding. A measured run on the console's hardware has not been made:
// the 40 a second is derived from the wait constant, not measured.
const NATIVE_POLL_WINDOW_MS: u64 = 60_000;
const MAX_NATIVE_POLLS_PER_WINDOW: u32 = 3_000;

/// A7.2: cold shell action parsed before runtime construction.
// One console line makes one action: the control command's fixed arrays keep the action plain
// `Copy` data, and boxing them would not.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Next,
    Select(u32),
    Actor(u32),
    Intent(Intent),
    /// Show what an entry would do without sending it.
    Preview(Intent),
    /// Reverse the last accepted entry (LS-603).
    Undo,
    /// The second keystroke that confirms a pending take.
    Enter,
    /// A controller tool: range and bearing, halo, separation readout, trail length, quick look.
    Ctl(CtlCommand),
    /// Suppress conflict alert between the selected flight and this other one (one pair only).
    CaSuppress(u32),
    /// End the pair suppression with this id now.
    CaRestore(u32),
    /// A group suppression, an area or terrain inhibit, or the removal of one, by a named principal
    /// in a named role with a reason (OA-CA-060).
    CaControl(crate::ca_console::ControlEntry),
    /// A mark of an emergency, its end or one of its details (OA-CA-095).
    Emergency(crate::emergency_console::EmergencyEntry),
    /// A hold entry for the selected flight, or a list of the holds (OA-FLT-061).
    Hold(crate::hold_console::HoldAction),
    /// A sector list, plan, move or undo (OA-FLT-063).
    Sectors(crate::sector_console::SectorAction),
    /// A sign-in, sign-out or relief at a position (OA-FLT-066).
    SignIn(crate::signin::SignInAction),
    /// A range, centre or viewing profile change of the scope (OA-DSP-133).
    View(crate::liveview::ViewAction),
    /// A special use area set active or inactive (OA-DSP-136).
    Sua(crate::sua::SuaAction),
    /// A track entry, a departure release, or an auto-acquisition area on or off (OA-TRK-455).
    Track(crate::track_control::TrackAction),
    /// What the pilot of the selected training aircraft is told (OA-TRN-012). A training session
    /// takes it; a live session refuses it by name. It has no form as a display's request.
    /// A line that starts with a pilot's word and is not one (`HEADING 0`) keeps the word, so
    /// that it is taken or refused as a pilot's word is.
    Pilot(crate::training::PilotWord),
    Quit,
}

/// A7.2: cold source row with its original ordinal and sequence retained for audit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordedEvent {
    pub event: NormalizedEvent,
    pub original_sequence: u64,
    pub ordinal: u64,
}

/// A7.2: one immutable admitted receipt group and its original row evidence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedBatch {
    pub receipt_ns: i64,
    pub source_clock_regressions: u64,
    pub events: Vec<RecordedEvent>,
    /// The route texts of `events`, which they refer to by reference.
    pub route_text: crate::input::RouteTexts,
}

/// A7.2: one explicitly selected full identity captured from the current runner view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectedTarget {
    pub view: TargetView,
    pub identity: FlightIdentity,
    pub view_sequence: u32,
}

/// A7.2: pending local action whose generation/identity were captured at selection time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingCommand {
    pub request: OperatorCommand,
    pub identity: FlightIdentity,
    pub centre: [u8; 4],
    pub gufi: u128,
    pub ordinal: u64,
}

/// A7.2: session input mode; native paths are explicit and never opened in script mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsoleMode {
    Script(PathBuf),
    /// Rebuild the session from an input log alone; with a path, compare with the live
    /// run's evidence file.
    Replay {
        log: PathBuf,
        check: Option<PathBuf>,
    },
    Device {
        drm: String,
        tty: String,
        connector: u32,
        input_device: String,
        idle_limit_seconds: u64,
    },
}

/// A7.2: bounded command-line configuration.
pub struct ConsoleOptions {
    pub input: PathBuf,
    pub output: PathBuf,
    pub model: crate::cli::ModelSource,
    pub mode: ConsoleMode,
    /// Write every input to this new hash-chained log, and the evidence beside it.
    pub input_log: Option<PathBuf>,
    /// The caller's hold limits; both or neither, so no hold command is taken without them.
    pub holds: Option<oa_hold::Config>,
    /// The caller's sector config file (OA-FLT-063); without it every sector command is refused.
    pub sector_config: Option<PathBuf>,
    /// The facility's beacon code bank file (OA-FLT-065); without it no flight is given a code.
    pub code_bank: Option<PathBuf>,
    /// The special use area file (OA-DSP-136); without it no area is drawn and `SUA` is refused.
    pub sua_file: Option<PathBuf>,
    /// The watched directory of weather files and the layer's settings (`--weather DIR`,
    /// `--weather-mode`, OA-WX-021); none draws no weather.
    pub weather: Option<(PathBuf, crate::weather::WeatherSetup)>,
    /// The auto-acquisition area file (OA-TRK-459); without it every report that begins a track is
    /// taken and `ACQ` is refused.
    pub acquisition_file: Option<PathBuf>,
    /// The adapted terrain volume file (OA-CA-062); without it every `TERRAIN_INHIBIT` is refused.
    pub terrain_volumes: Option<PathBuf>,
    /// The controller registry file (OA-FLT-066); without it there is no sign-in.
    pub controllers: Option<PathBuf>,
    /// The file the controllers' scope preferences are kept in; needs the registry.
    pub preferences: Option<PathBuf>,
    /// `--power-status DIR`: the directory the host's power is read from, in the layout of
    /// `/sys/class/power_supply` (OA-REG-121); a device session without it reads that one.
    pub power_status: Option<PathBuf>,
    /// The scope's size in pixels (`--scope-size WxH`), 1200x604 to the display's own; none is the
    /// display's own size on a device and 1200x604 elsewhere (OA-REG-089).
    pub scope: Option<(u32, u32)>,
    /// `--training FILE`: the session is a training session on the scenario in `FILE`, with
    /// simulated traffic and no `--input` (OA-TRN-001, OA-REG-125).
    pub training: Option<PathBuf>,
    /// `--scalar-sha256`: hash the frames on the portable rounds, not the SHA extensions, for a run
    /// compared against one on them (OA-SHA-005). It covers the frame digests only: every other
    /// hash is on the portable rounds already.
    pub scalar_sha256: bool,
}

/// The optional files a console run is given, by path (A7.2: cold shell configuration).
#[derive(Clone, Copy, Debug, Default)]
pub struct ConsoleFiles<'a> {
    pub sector_config: Option<&'a Path>,
    pub code_bank: Option<&'a Path>,
    pub sua_file: Option<&'a Path>,
    /// The watched directory of weather files and the layer's settings (OA-WX-021). A replay
    /// takes both from the log.
    pub weather: Option<(&'a Path, crate::weather::WeatherSetup)>,
    pub acquisition_file: Option<&'a Path>,
    pub terrain_volumes: Option<&'a Path>,
    pub controllers: Option<&'a Path>,
    pub preferences: Option<&'a Path>,
    /// Where the host's power is read from; a script session reads none without it and a device
    /// session reads `/sys/class/power_supply` (OA-REG-121).
    pub power_status: Option<&'a Path>,
    /// The scope's size, as [`ConsoleOptions::scope`]. A replay takes the size its run had.
    pub scope: Option<(u32, u32)>,
    /// The scenario of a training session, as [`ConsoleOptions::training`]; the run's `input` is
    /// then not read.
    pub training: Option<&'a Path>,
}

/// A7.2: cold explicit device configuration, checked before device access.
pub struct NativeConsoleConfig<'a> {
    pub drm: &'a str,
    pub tty: &'a str,
    pub connector: u32,
    pub input_device: &'a str,
    pub idle_limit_seconds: u64,
}

const MISSING_OPTION: &str = "missing option; give the option a value and start again";
const ARGUMENT_OVERFLOW: &str = "argument index overflow; REPORT TO TECHNICIAN";

/// How the weather directory is named when training refuses it, with why.
pub(crate) const TRAINING_WEATHER: &str =
    "--weather (REAL WEATHER ON SIMULATED TRAFFIC READS AS REAL)";

/// A training session takes simulated input only and writes nothing a live session reads: any
/// `--input` is a live source, so is `--weather`, whose files are real weather that would make the
/// simulated traffic under it read as real, and `--preferences` is a file the live sessions share,
/// each refused by the link check with a reason and counted (OA-TRN-005, OA-TRN-006).
fn admit_training_start(
    input: Option<&Path>,
    weather: bool,
    preferences: Option<&Path>,
) -> Result<(), String> {
    let preferences_name = preferences.map(|p| format!("--preferences {}", p.display()));
    let input_name = input.map(|p| format!("--input {}", p.display()));
    let mut links = vec![crate::training::Link::Input {
        source: crate::training::InputSource::Simulated,
        name: "--training",
    }];
    if let Some(name) = &input_name {
        links.push(crate::training::Link::Input {
            source: crate::training::InputSource::Live,
            name,
        });
    }
    if weather {
        links.push(crate::training::Link::Input {
            source: crate::training::InputSource::Live,
            name: TRAINING_WEATHER,
        });
    }
    if let Some(name) = &preferences_name {
        links.push(crate::training::Link::Output {
            to: crate::training::OutputTo::Live,
            name,
        });
    }
    crate::training::LinkGuard::new(crate::training::SessionMode::Training)
        .admit_all(&links)
        .map_err(|refused| crate::training::refusals_text(&refused))
}

/// Parse the minimal explicit console CLI. Exactly one model and one operating mode are required.
pub fn parse_args(args: &[String]) -> Result<ConsoleOptions, String> {
    let (mut input, mut output) = (None, None);
    let mut model: Option<crate::cli::ModelSource> = None;
    let mut issued_package = None;
    let mut issued_manifest_pin = None;
    let mut processor_id = None;
    let mut script = None;
    let mut input_log = None;
    let (mut replay_log, mut check_evidence) = (None, None);
    let (mut drm, mut tty, mut connector, mut input_device) = (None, None, None, None);
    let mut idle = DEFAULT_IDLE_LIMIT_SECONDS;
    let (mut hold_warn_ns, mut hold_ahead_ns, mut sector_config) = (None, None, None);
    let (mut code_bank, mut sua_file, mut terrain_volumes) = (None, None, None);
    let (mut weather_dir, mut weather_mode) = (None, None);
    let mut acquisition_file = None;
    let (mut controllers, mut preferences) = (None, None);
    let mut power_status = None;
    let mut scope = None;
    let mut training = None;
    let mut scalar_sha256 = false;
    let mut index = 0usize;
    while index < args.len() {
        let key = args.get(index).ok_or(MISSING_OPTION)?.as_str();
        let value = |i: &mut usize| -> Result<&str, String> {
            *i = i.checked_add(1).ok_or(ARGUMENT_OVERFLOW)?;
            args.get(*i)
                .map(String::as_str)
                .ok_or_else(|| format!("{key} requires a value"))
        };
        let path = |i: &mut usize| value(i).map(PathBuf::from);
        match key {
            "--input" if input.is_none() => input = Some(PathBuf::from(value(&mut index)?)),
            "--out" if output.is_none() => output = Some(PathBuf::from(value(&mut index)?)),
            "--synthetic-model" if model.is_none() => {
                model = Some(crate::cli::ModelSource::Synthetic)
            }
            "--snapshot" if model.is_none() => {
                model = Some(crate::cli::ModelSource::Snapshot(PathBuf::from(value(
                    &mut index,
                )?)))
            }
            "--issued-package" if issued_package.is_none() => {
                issued_package = Some(PathBuf::from(value(&mut index)?))
            }
            "--issued-manifest-sha256" if issued_manifest_pin.is_none() => {
                issued_manifest_pin = Some(value(&mut index)?.to_owned())
            }
            "--processor-id" if processor_id.is_none() => {
                processor_id = Some(
                    value(&mut index)?
                        .parse::<u32>()
                        .map_err(|_| "processor ID must be a positive integer")?,
                )
            }
            "--script" if script.is_none() => script = Some(PathBuf::from(value(&mut index)?)),
            "--input-log" if input_log.is_none() => input_log = Some(path(&mut index)?),
            "--replay-log" if replay_log.is_none() => replay_log = Some(path(&mut index)?),
            "--check-evidence" if check_evidence.is_none() => check_evidence = Some(path(&mut index)?),
            "--drm" if drm.is_none() => drm = Some(value(&mut index)?.to_owned()),
            "--tty" if tty.is_none() => tty = Some(value(&mut index)?.to_owned()),
            "--connector" if connector.is_none() => {
                connector = Some(parse_connector(value(&mut index)?)?);
            }
            "--input-device" if input_device.is_none() => {
                input_device = Some(value(&mut index)?.to_owned())
            }
            "--hold-efc-warn-s" if hold_warn_ns.is_none() => {
                hold_warn_ns = Some(hold_seconds_ns(key, value(&mut index)?)?);
            }
            "--hold-max-efc-ahead-s" if hold_ahead_ns.is_none() => {
                hold_ahead_ns = Some(hold_seconds_ns(key, value(&mut index)?)?);
            }
            "--sector-config" if sector_config.is_none() => sector_config = Some(path(&mut index)?),
            "--code-bank" if code_bank.is_none() => code_bank = Some(path(&mut index)?),
            "--sua-file" if sua_file.is_none() => sua_file = Some(path(&mut index)?),
            "--weather" if weather_dir.is_none() => weather_dir = Some(path(&mut index)?),
            "--weather-mode" if weather_mode.is_none() => {
                weather_mode = Some(weather_word(value(&mut index)?)?)
            }
            "--acquisition-file" if acquisition_file.is_none() => {
                acquisition_file = Some(path(&mut index)?)
            }
            "--terrain-volumes" if terrain_volumes.is_none() => {
                terrain_volumes = Some(path(&mut index)?)
            }
            "--controllers" if controllers.is_none() => controllers = Some(path(&mut index)?),
            "--preferences" if preferences.is_none() => preferences = Some(path(&mut index)?),
            "--power-status" if power_status.is_none() => power_status = Some(path(&mut index)?),
            "--scalar-sha256" if !scalar_sha256 => scalar_sha256 = true,
            "--training" if training.is_none() => training = Some(path(&mut index)?),
            "--scope-size" if scope.is_none() => {
                scope = Some(parse_scope_size(value(&mut index)?)?)
            }
            "--idle" => idle = parse_idle(value(&mut index)?)?,
            _ => return Err(format!("unknown, duplicated or misplaced option: {key}; correct the option and start again")),
        }
        index += 1;
    }
    let holds = hold_limits(hold_warn_ns, hold_ahead_ns)?;
    let replaying = replay_log.is_some();
    if replaying
        && (input.is_some()
            || output.is_some()
            || script.is_some()
            || input_log.is_some()
            || drm.is_some()
            || tty.is_some()
            || connector.is_some()
            || input_device.is_some()
            || training.is_some())
    {
        return Err("--replay-log takes only a model source and --check-evidence".into());
    }
    let (input, output) = session_paths(
        (input, output),
        (weather_dir.is_some(), preferences.as_deref()),
        training.is_some(),
        replaying,
        check_evidence.is_some(),
    )?;
    let model = resolve_model(model, issued_package, issued_manifest_pin, processor_id)?;
    let mode = console_mode(
        (replay_log, check_evidence, script),
        (drm, tty, connector, input_device),
        idle,
    )?;
    if preferences.is_some() && controllers.is_none() {
        return Err("--preferences needs --controllers".into());
    }
    Ok(ConsoleOptions {
        input,
        output,
        model,
        mode,
        input_log,
        holds,
        sector_config,
        code_bank,
        sua_file,
        weather: crate::weather::chosen(weather_dir, weather_mode)?,
        acquisition_file,
        terrain_volumes,
        controllers,
        preferences,
        power_status,
        scope,
        training,
        scalar_sha256,
    })
}

/// The `--weather-mode` word of the console.
fn weather_word(word: &str) -> Result<oa_wx::Mode, String> {
    let mode = crate::weather::parse_mode(word).ok_or("--weather-mode is en-route or terminal")?;
    Ok(mode)
}

/// The recording and the output directory the options name. A replay has neither; a training
/// session has no recording, and is first checked against everything it must not be given.
fn session_paths(
    (input, output): (Option<PathBuf>, Option<PathBuf>),
    (weather, preferences): (bool, Option<&Path>),
    training: bool,
    replaying: bool,
    check_evidence: bool,
) -> Result<(PathBuf, PathBuf), String> {
    if training {
        admit_training_start(input.as_deref(), weather, preferences)?;
    }
    if check_evidence && !replaying {
        return Err("--check-evidence needs --replay-log".into());
    }
    Ok(if replaying {
        (PathBuf::new(), PathBuf::new())
    } else if training {
        (PathBuf::new(), output.ok_or("--out is required")?)
    } else {
        (
            input.ok_or("--input is required")?,
            output.ok_or("--out is required")?,
        )
    })
}

/// The mode the options name: a replay, a script, or the device.
fn console_mode(
    (replay_log, check, script): (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>),
    (drm, tty, connector, input_device): (
        Option<String>,
        Option<String>,
        Option<u32>,
        Option<String>,
    ),
    idle_limit_seconds: u64,
) -> Result<ConsoleMode, String> {
    Ok(if let Some(log) = replay_log {
        ConsoleMode::Replay { log, check }
    } else if let Some(script) = script {
        if drm.is_some() || tty.is_some() || connector.is_some() || input_device.is_some() {
            return Err("--script cannot be combined with device options".into());
        }
        ConsoleMode::Script(script)
    } else {
        ConsoleMode::Device {
            drm: drm.ok_or("device mode requires --drm")?,
            tty: tty.ok_or("device mode requires --tty")?,
            connector: connector.ok_or("device mode requires --connector")?,
            input_device: input_device.ok_or("device mode requires --input-device")?,
            idle_limit_seconds,
        }
    })
}

/// A KMS connector id, decimal or `0x` hexadecimal, positive.
fn parse_connector(text: &str) -> Result<u32, String> {
    let parsed = text
        .strip_prefix("0x")
        .map_or_else(|| text.parse::<u32>(), |hex| u32::from_str_radix(hex, 16))
        .map_err(|_| "invalid connector id")?;
    if parsed == 0 {
        return Err("connector id must be positive".into());
    }
    Ok(parsed)
}

/// The smallest scope the console draws: the regional view's own size.
pub const MIN_SCOPE_SIZE: (u32, u32) = (FRAME_WIDTH, FRAME_HEIGHT);
/// The most pixels a scope has on a side.
pub const MAX_SCOPE_SIDE: u32 = 8192;

/// `WxH` as the scope size, 1200x604 at least and 8192 a side at most.
fn parse_scope_size(text: &str) -> Result<(u32, u32), String> {
    let size = text
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)));
    match size {
        Some((w, h))
            if (MIN_SCOPE_SIZE.0..=MAX_SCOPE_SIDE).contains(&w)
                && (MIN_SCOPE_SIZE.1..=MAX_SCOPE_SIDE).contains(&h) =>
        {
            Ok((w, h))
        }
        _ => Err(format!(
            "--scope-size is WxH pixels, {}x{} to {MAX_SCOPE_SIDE} a side",
            MIN_SCOPE_SIZE.0, MIN_SCOPE_SIZE.1
        )),
    }
}

/// The size the console draws its scope at on a display of `native` pixels: the display's own,
/// at most [`MAX_SCOPE_SIDE`] a side, or the `requested` one when it is given and fits. Refused
/// when the display is smaller than the 1200x604 minimum or the request is.
pub fn console_scope_size(
    requested: Option<(u32, u32)>,
    native: (u32, u32),
) -> Result<(u32, u32), String> {
    if native.0 < MIN_SCOPE_SIZE.0 || native.1 < MIN_SCOPE_SIZE.1 {
        return Err("selected KMS mode is smaller than the 1200x604 minimum scope; choose a larger display mode".into());
    }
    let own = (native.0.min(MAX_SCOPE_SIDE), native.1.min(MAX_SCOPE_SIDE));
    let Some(want) = requested else {
        return Ok(own);
    };
    if want.0 < MIN_SCOPE_SIZE.0 || want.1 < MIN_SCOPE_SIZE.1 {
        return Err(
            "requested scope size is smaller than the 1200x604 minimum; give 1200x604 or larger"
                .into(),
        );
    }
    if want.0 > own.0 || want.1 > own.1 {
        return Err(
            "requested scope size is larger than the display; give a smaller --scope-size".into(),
        );
    }
    Ok(want)
}

/// The native idle limit in seconds, 1 to 300.
fn parse_idle(text: &str) -> Result<u64, String> {
    let idle = text
        .parse::<u64>()
        .map_err(|_| "idle limit must be seconds")?;
    if idle == 0 || idle > NATIVE_IDLE_LIMIT_SECONDS {
        return Err("idle limit must be 1..=300 seconds".into());
    }
    Ok(idle)
}

/// The hold limits, both or neither, checked by the library's own rules.
fn hold_limits(
    warn_ns: Option<i64>,
    ahead_ns: Option<i64>,
) -> Result<Option<oa_hold::Config>, String> {
    match (warn_ns, ahead_ns) {
        (None, None) => Ok(None),
        (Some(efc_warn_ns), Some(max_efc_ahead_ns)) => {
            let config = oa_hold::Config {
                efc_warn_ns,
                max_efc_ahead_ns,
            };
            oa_hold::HoldTable::new(config)
                .map_err(|error| crate::holds::config_error_text(error).to_owned())?;
            Ok(Some(config))
        }
        _ => Err(
            "--hold-efc-warn-s and --hold-max-efc-ahead-s are given together or not at all".into(),
        ),
    }
}

/// Whole seconds of a hold limit, as nanoseconds. The library checks the range.
fn hold_seconds_ns(key: &str, text: &str) -> Result<i64, String> {
    text.parse::<i64>()
        .ok()
        .and_then(|seconds| seconds.checked_mul(1_000_000_000))
        .ok_or_else(|| format!("{key} requires a whole number of seconds"))
}

/// The model source the options name: the explicit one, or the issued package with its
/// independent pin and processor ID.
fn resolve_model(
    model: Option<crate::cli::ModelSource>,
    issued_package: Option<PathBuf>,
    issued_manifest_pin: Option<String>,
    processor_id: Option<u32>,
) -> Result<crate::cli::ModelSource, String> {
    let issued_fields_present =
        issued_package.is_some() || issued_manifest_pin.is_some() || processor_id.is_some();
    if model.is_some() && issued_fields_present {
        return Err("choose one model source only".into());
    }
    if issued_fields_present {
        let root = issued_package.ok_or("--issued-package is required")?;
        let pin = issued_manifest_pin.ok_or("--issued-manifest-sha256 is required")?;
        let expected_manifest_sha256 = oa_adapt::manifest::parse_pin(&pin)
            .map_err(|_| "invalid issued manifest SHA-256 pin")?;
        let processor_id = processor_id.ok_or("--processor-id is required")?;
        if processor_id == 0 {
            return Err("processor ID must be positive".into());
        }
        return Ok(crate::cli::ModelSource::IssuedPackage {
            root,
            expected_manifest_sha256,
            processor_id,
        });
    }
    model.ok_or_else(|| {
        "choose --synthetic-model, --snapshot FILE, or --issued-package with an independent pin"
            .into()
    })
}

/// The most bytes a line may hold: [`MAX_CONTROL_ACTION_BYTES`] when it starts with a control verb
/// (`CA_GROUP`, `CA_INHIBIT`, `CA_REMOVE`), else [`MAX_ACTION_BYTES`].
pub fn action_limit(line: &str) -> usize {
    let verb = line.split_ascii_whitespace().next().unwrap_or("");
    if ["CA_GROUP", "CA_INHIBIT", "CA_REMOVE"].contains(&verb) {
        MAX_CONTROL_ACTION_BYTES
    } else {
        MAX_ACTION_BYTES
    }
}

/// Whether the typed line can take one more byte: it is under its [`action_limit`].
pub fn line_has_room(line: &str) -> bool {
    line.len() < action_limit(line)
}

/// Parse the ASCII command grammar. Empty lines are ignored; every nonempty row is one action.
pub fn parse_action(line: &str) -> Result<Action, String> {
    let limit = action_limit(line);
    if line.len() > limit
        || !line.is_ascii()
        || line.bytes().any(|b| b.is_ascii_control() && b != b'\t')
    {
        return Err(format!(
            "action must be at most {limit} printable ASCII bytes"
        ));
    }
    let fields: Vec<_> = line.split_ascii_whitespace().collect();
    if let Some(parsed) = crate::ca_console::parse_control(&fields) {
        return parsed.map(Action::CaControl);
    }
    if let Some(parsed) = crate::emergency_console::parse_emergency(&fields) {
        return parsed.map(Action::Emergency);
    }
    if let Some(parsed) = crate::hold_console::parse_hold(&fields) {
        return parsed.map(Action::Hold);
    }
    if let Some(parsed) = crate::sector_console::parse_sectors(&fields) {
        return parsed.map(Action::Sectors);
    }
    if let Some(parsed) = crate::signin::parse_signin(&fields) {
        return parsed.map(Action::SignIn);
    }
    if let Some(parsed) = crate::liveview::parse_view(&fields) {
        return parsed.map(Action::View);
    }
    if let Some(parsed) = crate::sua::parse_sua(&fields) {
        return parsed.map(Action::Sua);
    }
    if let Some(parsed) = crate::track_control::parse_track(&fields) {
        return parsed.map(Action::Track);
    }
    if let Some(word) = crate::training::read_pilot(&fields) {
        return Ok(Action::Pilot(word));
    }
    if let ["PREVIEW", entry @ ..] = fields.as_slice() {
        return match parse_action(&entry.join(" "))? {
            Action::Intent(intent) => Ok(Action::Preview(intent)),
            _ => Err("PREVIEW requires an entry to preview".into()),
        };
    }
    // The words that need no console state are read by the display core, which the browser demo
    // shares (OA-DEMO-007).
    Ok(match oa_display::console::parse_console(&fields)? {
        ConsoleAction::Next => Action::Next,
        ConsoleAction::Select(address) => Action::Select(address),
        ConsoleAction::Actor(unit) => Action::Actor(unit),
        ConsoleAction::Intent(intent) => Action::Intent(intent),
        ConsoleAction::Undo => Action::Undo,
        ConsoleAction::Enter => Action::Enter,
        ConsoleAction::Ctl(command) => Action::Ctl(command),
        ConsoleAction::CaSuppress(address) => Action::CaSuppress(address),
        ConsoleAction::CaRestore(id) => Action::CaRestore(id),
        ConsoleAction::Quit => Action::Quit,
    })
}

pub(crate) use oa_display::console::{parse_address, parse_degrees_e7};

const TRACK_NO_ACTOR: &str = "TRACK requires an ACTOR; enter ACTOR 1 or ACTOR 2";
const TRACK_NO_FRAME: &str = "TRACK requires a completed current frame; enter NEXT";
const TRACK_NO_SELECTION: &str = "TRACK requires a selected flight; SELECT one";
const TRACK_SELECTION_STALE: &str = "TRACK selection is not current";
const TRACK_SELECTION_MOVED: &str =
    "TRACK selection is not the flight now at that address; SELECT the flight again";

/// The console row's name of a hold entry.
fn hold_label(request: &crate::holds::HoldRequest) -> String {
    use crate::holds::HoldRequest;
    match request {
        HoldRequest::Enter { fields, .. } => {
            format!("HOLD {}", crate::holds::fix_text(&fields.fix))
        }
        HoldRequest::Amend { fields, .. } => {
            format!("HOLD AMEND {}", crate::holds::fix_text(&fields.fix))
        }
        HoldRequest::ReviseEfc { .. } => "HOLD EFC".into(),
        HoldRequest::WithdrawEfc { .. } => "HOLD NOEFC".into(),
        HoldRequest::Cancel { .. } => "HOLD CANCEL".into(),
    }
}

/// The console row for an accepted tool entry.
pub(crate) fn ctl_label(command: CtlCommand) -> String {
    match command {
        CtlCommand::Line(..) => "RBL SET".to_owned(),
        CtlCommand::Halo(address, tenths) => {
            format!("HALO {address:X} {}.{} NM", tenths / 10, tenths % 10)
        }
        CtlCommand::Sep(..) => "SEP SET".to_owned(),
        CtlCommand::Trail(n) => format!("TRAIL {n} FROM NEXT FRAME"),
        CtlCommand::Look(name) => format!(
            "LOOK {} FROM NEXT FRAME",
            String::from_utf8_lossy(name.split(|&b| b == 0).next().unwrap_or(&[]))
        ),
        CtlCommand::Clear(_) => "CLEARED".to_owned(),
    }
}

/// The console row of an accepted tool entry. A line, ring or readout whose target is not on the
/// scope is kept and drawn when the target returns, and the row says nothing is drawn now.
pub(crate) fn ctl_row_text(command: CtlCommand, off_scope: bool) -> String {
    let label = ctl_label(command);
    if off_scope {
        format!("{label}, TARGET NOT ON SCOPE")
    } else {
        label
    }
}

/// Parse and cap a script before opening any device or output path.
pub fn parse_actions(bytes: &[u8]) -> Result<Vec<Action>, String> {
    if bytes.len() > MAX_SCRIPT_BYTES {
        return Err("script exceeds 64 KiB; shorten the script".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|e| {
        format!(
            "script line {} is not UTF-8; correct the script and start again",
            crate::input::utf8_error_line(bytes, &e)
        )
    })?;
    let mut actions = Vec::with_capacity(MAX_SCRIPT_ACTIONS);
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        if actions.len() >= MAX_SCRIPT_ACTIONS {
            return Err("script exceeds 4096 actions; shorten the script".into());
        }
        actions.push(parse_action(line)?);
    }
    if actions.is_empty() {
        return Err("script contains no actions; put at least one action in it".into());
    }
    if actions
        .iter()
        .enumerate()
        .any(|(ix, action)| matches!(action, Action::Quit) && ix + 1 != actions.len())
    {
        return Err("QUIT must be the final script action".into());
    }
    Ok(actions)
}

/// Parse recorded input and preserve original row order/sequence evidence before any device access.
pub fn parse_recording(bytes: &[u8]) -> Result<Vec<RecordedBatch>, String> {
    parse_recording_with(bytes, None)
}

/// Rows of a recording that did not parse, set aside by line (with the count of receipt groups
/// closed before each) instead of stopping the run.
#[derive(Debug, Default)]
pub struct SetAsideRows {
    pub rows: Vec<(crate::runtime::RejectedRow, usize)>,
    pub unlisted: u64,
    /// Events each source lost to its share of the session total, by source (OA-TRK-451), for the
    /// input paths that report them by source.
    pub share_refused: [u64; 5],
}

/// As [`parse_recording`], but a row whose content does not parse is set aside in `aside`. The
/// header, encoding, size and the order of the rows that do parse still stop the run.
pub fn parse_recording_set_aside(
    bytes: &[u8],
    aside: &mut SetAsideRows,
) -> Result<Vec<RecordedBatch>, String> {
    parse_recording_with(bytes, Some(aside))
}

fn parse_recording_with(
    bytes: &[u8],
    mut aside: Option<&mut SetAsideRows>,
) -> Result<Vec<RecordedBatch>, String> {
    if bytes.len() > MAX_RECORDING_BYTES {
        return Err("recording exceeds 16 MiB; use a shorter recording".into());
    }
    let bytes = crate::training::live_recording_bytes(bytes, "--input")?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "recording is not UTF-8")?;
    if text.lines().next() != Some("OA-RS\t1") {
        return Err("expected OA-RS header; check that the file is a recording".into());
    }
    let mut cursor = session_cursor_new();
    let mut pending: Vec<RecordedEvent> = Vec::with_capacity(crate::MAX_EVENTS_PER_RECEIPT);
    // The texts of the open group, and the one row's text before its group is known.
    let mut group_texts = crate::input::RouteTexts::new();
    let mut row_text = crate::input::RouteTexts::new();
    let mut batches = Vec::with_capacity(MAX_FRAMES);
    let mut ordinal = 0u64;
    for (index, line) in text.lines().enumerate().skip(1) {
        if line.is_empty() {
            continue;
        }
        if line.len() > MAX_EVENT_LINE_BYTES && aside.is_none() {
            return Err(
                "recording event row exceeds input line limit; REPORT TO TECHNICIAN".into(),
            );
        }
        ordinal = ordinal
            .checked_add(1)
            .ok_or("recording ordinal overflow; REPORT TO TECHNICIAN")?;
        if ordinal > crate::MAX_SESSION_EVENTS as u64 {
            return Err(
                "recording exceeds 100,000 normalized events; use a shorter recording".into(),
            );
        }
        row_text.clear();
        let event = match crate::input::parse_event_line_into(line, &mut row_text) {
            Ok(event) => event,
            Err(
                kind @ (crate::input::InputError::SealedTimestamp
                | crate::input::InputError::SourceAfterReceipt),
            ) => return Err(format!("input: {kind:?}; REPORT TO TECHNICIAN")),
            Err(kind) => match aside.as_deref_mut() {
                Some(aside) => {
                    if aside.rows.len() < crate::runtime::MAX_REJECTED_ROWS {
                        let line = u64::try_from(index + 1).unwrap_or(u64::MAX);
                        aside
                            .rows
                            .push((crate::runtime::RejectedRow { line, kind }, batches.len()));
                    } else {
                        aside.unlisted += 1;
                    }
                    ordinal -= 1;
                    continue;
                }
                None => return Err(format!("input: {kind:?}; REPORT TO TECHNICIAN")),
            },
        };
        let mut recorded = RecordedEvent {
            original_sequence: event.sequence,
            event,
            ordinal,
        };
        let complete = match crate::session::push_event_with_text(&mut cursor, event, &row_text) {
            // Over its source's share of the total: with a set-aside the event is dropped and
            // counted with the rows refused but not listed (OA-TRK-451); without one, as before.
            Err(crate::session::SessionError::SourceShareFull) if aside.is_some() => {
                if let Some(aside) = aside.as_deref_mut() {
                    aside.unlisted += 1;
                }
                ordinal -= 1;
                continue;
            }
            other => other.map_err(|e| format!("input order: {e:?}"))?,
        };
        if let Some(batch) = complete {
            batches.push(RecordedBatch {
                receipt_ns: batch.receipt_ns,
                source_clock_regressions: batch.source_clock_regressions,
                events: core::mem::take(&mut pending),
                route_text: core::mem::take(&mut group_texts),
            });
        }
        // The row's text moves into the open group's store, and its reference with it.
        match &mut recorded.event.kind {
            crate::input::EventKind::FiledRoute { text: place, .. }
            | crate::input::EventKind::ActiveCursor { fix: place, .. } => {
                let bytes = row_text.get(*place).ok_or_else(|| {
                    let kind = crate::session::SessionError::RouteTextMissing;
                    format!("input: {kind:?}; REPORT TO TECHNICIAN")
                })?;
                *place = group_texts
                    .push(bytes)
                    .map_err(|e| format!("input: {e:?}; REPORT TO TECHNICIAN"))?;
            }
            _ => {}
        }
        pending.push(recorded);
    }
    if let Some(batch) =
        flush_receipt_group(&mut cursor).map_err(|e| format!("input order: {e:?}"))?
    {
        batches.push(RecordedBatch {
            receipt_ns: batch.receipt_ns,
            source_clock_regressions: batch.source_clock_regressions,
            events: pending,
            route_text: group_texts,
        });
    }
    if batches.is_empty() {
        return Err(
            "recording contains no receipt groups; use a recording that holds receipts".into(),
        );
    }
    Ok(batches)
}

fn source_ix(source: SourceKind) -> usize {
    match source {
        SourceKind::Surveillance => 0,
        SourceKind::Flight => 1,
        SourceKind::Route => 2,
        SourceKind::Weather => 3,
        SourceKind::Adaptation => 4,
    }
}

fn source_text(source: SourceKind) -> &'static str {
    crate::input::source_name(source)
}

/// Rebuild one batch with local commands between existing Flight and Route rows. All source
/// sequences are assigned monotonically per category; every changed original value is journaled.
pub fn prepare_batch(
    recorded: &RecordedBatch,
    commands: &[PendingCommand],
    next_sequence: &mut [u64; 5],
    journal: &mut OperatorJournal,
) -> Result<ReceiptBatch, String> {
    if recorded.events.len().saturating_add(commands.len()) > crate::MAX_EVENTS_PER_RECEIPT {
        return Err(
            "receipt batch plus queued local commands exceeds 256 events; REPORT TO TECHNICIAN"
                .into(),
        );
    }
    if commands.len() > MAX_OPERATOR_QUEUE {
        return Err("local command queue exceeds eight; REPORT TO TECHNICIAN".into());
    }
    let mut staged: Vec<(Option<RecordedEvent>, Option<PendingCommand>)> =
        Vec::with_capacity(recorded.events.len() + commands.len());
    let mut inserted = false;
    for &source in &recorded.events {
        if !inserted && source.event.source > SourceKind::Flight {
            staged.extend(
                commands
                    .iter()
                    .copied()
                    .map(|command| (None, Some(command))),
            );
            inserted = true;
        }
        staged.push((Some(source), None));
    }
    if !inserted {
        staged.extend(
            commands
                .iter()
                .copied()
                .map(|command| (None, Some(command))),
        );
    }
    let mut events = Vec::with_capacity(staged.len());
    for (original, command) in staged {
        let (mut event, original_sequence, ordinal) = if let Some(row) = original {
            (row.event, row.original_sequence, row.ordinal)
        } else if let Some(command) = command {
            (
                NormalizedEvent {
                    receipt_ns: recorded.receipt_ns,
                    input_receipt_ns: recorded.receipt_ns,
                    source_ns: recorded.receipt_ns,
                    sequence: 0,
                    source_message_id: None,
                    source: SourceKind::Flight,
                    identity: Identity {
                        flight_gufi: command.gufi,
                        aircraft_address: command.identity.aircraft_address,
                    },
                    centre: command.centre,
                    kind: EventKind::Operator(command.request),
                },
                0,
                command.ordinal,
            )
        } else {
            return Err("empty staged event; REPORT TO TECHNICIAN".into());
        };
        let ix = source_ix(event.source);
        let slot = next_sequence
            .get_mut(ix)
            .ok_or("source category index; REPORT TO TECHNICIAN")?;
        *slot = slot
            .checked_add(1)
            .ok_or("source sequence overflow; REPORT TO TECHNICIAN")?;
        let assigned = *slot;
        if original.is_some() {
            if assigned != original_sequence {
                operator_journal_push(
                    journal,
                    format!(
                        "RESEQUENCE\t{ordinal}\t{}\t{}\t{assigned}\t{}\n",
                        source_text(event.source),
                        original_sequence,
                        event.receipt_ns
                    ),
                )?;
            }
        } else {
            operator_journal_push(
                journal,
                format!(
                    "LOCAL\t{ordinal}\tFLIGHT\t0\t{assigned}\t{}\n",
                    event.receipt_ns
                ),
            )?;
        }
        event.sequence = assigned;
        events.push(event);
    }
    Ok(ReceiptBatch {
        receipt_ns: recorded.receipt_ns,
        source_clock_regressions: recorded.source_clock_regressions,
        events,
        route_text: recorded.route_text.clone(),
    })
}

pub use crate::operator_journal::{
    operator_journal_bytes, operator_journal_fill, operator_journal_new, operator_journal_push,
    OperatorJournal, MAX_OPERATOR_JOURNAL_BYTES,
};

/// Whether the flight of either address is held by the position `unit` (1 or 2) in the frame's
/// flight data: its owner is stated, not in doubt, and is that position's, and exactly one flight
/// claims the address. JO 7110.65BB 5-14-6c.4 and 5-13-1c.3: the suppress function is not applied
/// for another position without coordination.
pub(crate) fn position_holds_a_flight(
    frame: &RegionalFrame,
    unit: u32,
    addresses: [u32; 2],
) -> bool {
    let Some(owner) = crate::commands::UNITS
        .get(usize::try_from(unit.wrapping_sub(1)).unwrap_or(usize::MAX))
        .copied()
    else {
        return false;
    };
    addresses.iter().any(|address| {
        let mut claims = frame
            .flight_data
            .iter()
            .filter(|view| view.address == *address);
        matches!(
            (claims.next(), claims.next()),
            (Some(view), None)
                if view.owner_unit == owner && !view.in_doubt(oa_flight::DOUBT_OWNER)
        )
    })
}

/// Checks address uniqueness and captures the exact positive flight identity at the current view.
pub fn selected_target(
    views: &[TargetView],
    address: u32,
    view_sequence: u32,
) -> Result<SelectedTarget, String> {
    if views.len() > crate::flight::MAX_DRIVER_FLIGHTS {
        return Err(
            "selection view exceeds the 32-flight work budget; REPORT TO TECHNICIAN".into(),
        );
    }
    let mut matching = views.iter().filter(|view| view.address == address);
    let view = *matching
        .next()
        .ok_or("selection address is not in the current controller view; check the id")?;
    if matching.next().is_some() {
        return Err(
            "selection address is duplicated in the current view; REPORT TO TECHNICIAN".into(),
        );
    }
    if view.address == 0
        || view.identity_claims != 1
        || view.identity_present != 1
        || view.generation == 0
    {
        return Err(
            "selection requires one positively bound full identity and current generation; SELECT a bound flight".into(),
        );
    }
    Ok(SelectedTarget {
        view,
        identity: view.identity,
        view_sequence,
    })
}

/// The first word of an end's reason as the name of an aircraft; a longer word names none.
fn first_name(reason: &str) -> [u8; 8] {
    let word = reason.split_ascii_whitespace().next().unwrap_or("");
    let mut name = [0; 8];
    match name.get_mut(..word.len()) {
        Some(to) => to.copy_from_slice(word.as_bytes()),
        None => name = *b"?\0\0\0\0\0\0\0",
    }
    name
}

/// Build an explicit local command from the selected full identity and actor.
pub fn make_command(
    selected: SelectedTarget,
    actor_unit: u32,
    intent: Intent,
    ordinal: u64,
) -> Result<PendingCommand, String> {
    if !(1..=2).contains(&actor_unit) {
        return Err("actor must be local development unit 1 or 2".into());
    }
    let request = OperatorCommand {
        plan_id: selected.identity.plan_id,
        target_generation: selected.view.generation,
        view_sequence: selected.view_sequence,
        actor_unit,
        intent,
    };
    Ok(PendingCommand {
        request,
        identity: selected.identity,
        centre: selected.identity.centre,
        gufi: u128::from_be_bytes(selected.identity.gufi),
        ordinal,
    })
}

#[derive(Clone, Copy)]
struct ClockStamp {
    wall_ms: i64,
    monotonic_ns: u64,
}

fn micros(stamp: ClockStamp) -> u64 {
    stamp.monotonic_ns / 1000
}

fn clock_stamp(start: Instant) -> Result<ClockStamp, String> {
    let wall_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("wall clock before Unix epoch: {e}"))?
        .as_millis()
        .try_into()
        .map_err(|_| "wall clock millisecond overflow")?;
    let monotonic_ns = start
        .elapsed()
        .as_nanos()
        .try_into()
        .map_err(|_| "monotonic clock nanosecond overflow")?;
    Ok(ClockStamp {
        wall_ms,
        monotonic_ns,
    })
}

fn input_snapshot_key_sha256(snapshot: &oa_display_present::InputSnapshot) -> [u8; 32] {
    oa_sha256::sha256(&snapshot.key_bits)
}

fn device_actions_enabled(lifecycle: oa_display_present::KmsLifecycle) -> bool {
    lifecycle == oa_display_present::KmsLifecycle::Active
}

/// Milliseconds the first VT service of a console pass may wait. Only an active display with no
/// page flip pending waits nothing, because the evdev read that follows paces the pass and the
/// service call after it still sees a VT signal before any key is dispatched. Every other
/// lifecycle keeps the 25 ms wait: an inactive console must not spin, and a zero wait with a flip
/// pending would end the session on a flip that has not completed yet.
const IDLE_PASS_WAIT_MS: u32 = 25;

fn first_vt_wait_ms(lifecycle: oa_display_present::KmsLifecycle) -> u32 {
    if lifecycle == oa_display_present::KmsLifecycle::Active {
        0
    } else {
        IDLE_PASS_WAIT_MS
    }
}

/// Records the active loop may handle before it presents, so a key's MSC, KEY and SYN records
/// share one present and a steady stream still shows the picture at least this often.
const MAX_RECORDS_PER_PRESENT: u32 = 8;

/// How long the key read waits. With records handled since the last present the picture is
/// stale, so the read only looks at what is already queued and a timeout then presents at once.
fn key_read_wait_ms(records_since_present: u32) -> u32 {
    if records_since_present == 0 {
        IDLE_PASS_WAIT_MS
    } else {
        0
    }
}

/// Present when nothing more is queued (the read timed out) or when this many records have been
/// handled since the last present. A VT release is still seen before every record is dispatched.
fn present_now(read_timed_out: bool, records_since_present: u32) -> bool {
    read_timed_out || records_since_present >= MAX_RECORDS_PER_PRESENT
}

/// The polls charged to a native session in the current window, against
/// [`MAX_NATIVE_POLLS_PER_WINDOW`]. A new window opens when the old one has run its length; the
/// session's length is not limited.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NativePolls {
    window_start_ms: u64,
    charged: u32,
}

impl NativePolls {
    /// Charges one poll at `now_ms` (milliseconds since the session began).
    fn charge(&mut self, now_ms: u64) {
        if now_ms.saturating_sub(self.window_start_ms) >= NATIVE_POLL_WINDOW_MS {
            self.window_start_ms = now_ms;
            self.charged = 0;
        }
        self.charged = self.charged.saturating_add(1);
    }

    fn exhausted(&self) -> bool {
        self.charged > MAX_NATIVE_POLLS_PER_WINDOW
    }
}

/// Only an active pass whose read timed out after the full wait is charged. Such a pass spent at
/// least `IDLE_PASS_WAIT_MS` in poll, so the window's limit cannot be reached while the waits are
/// kept. Record passes are not charged.
fn poll_is_charged(read_timed_out: bool, waited_ms: u32) -> bool {
    read_timed_out && waited_ms >= IDLE_PASS_WAIT_MS
}

fn is_idle_input_timeout(error: &oa_display_present::InputDeviceError) -> bool {
    *error == oa_display_present::InputDeviceError::Timeout
}

/// The limit an entry ran into. The entry is refused; the session goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Limit {
    Presentation,
    Journal,
}

impl Limit {
    /// The console row text: what was refused and what the technician does next.
    fn row(self, refused: u64) -> String {
        match self {
            Self::Presentation => {
                format!("PRESENTATION WINDOW FULL; {refused} REFUSED; TRY AGAIN SHORTLY")
            }
            Self::Journal => {
                format!("JOURNAL FULL; {refused} REFUSED, NOT LOGGED; ROTATE THE JOURNAL")
            }
        }
    }
}

/// Entries refused at each limit, and journal rows dropped because the journal had no room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LimitCounts {
    presentation: u64,
    journal: u64,
    rows_dropped: u64,
}

impl LimitCounts {
    fn slot(&mut self, limit: Limit) -> &mut u64 {
        match limit {
            Limit::Presentation => &mut self.presentation,
            Limit::Journal => &mut self.journal,
        }
    }

    fn refused(&self) -> [u64; 2] {
        [self.presentation, self.journal]
    }
}

/// The longest notice a row may end with (`NO CODE n FLIGHTS`, n up to 8 digits) and its separator.
/// The pages are cut to leave this room whatever the notice is when they are read, so a page never
/// moves; a longer notice would cut the page's end as it cuts any row's.
const RELIEF_NOTICE_ROOM: usize = " | NO CODE 99999999 FLIGHTS".len();

/// The pages the briefing is read in: each line cut to what a console row holds after the longest
/// notice.
fn relief_pages(lines: &[String]) -> Vec<String> {
    crate::relief_brief::pages(lines, MAX_ACTION_BYTES.saturating_sub(RELIEF_NOTICE_ROOM))
}

struct SessionRunner {
    runtime: RegionalRuntime,
    local_activation: Option<oa_adapt::local_inventory::LocalActivation>,
    processor_report: String,
    batches: Vec<RecordedBatch>,
    next_batch: usize,
    /// Rows of the recording that did not parse, fed to the session as their frames come up.
    set_aside: SetAsideRows,
    next_sequence: [u64; 5],
    next_action: u64,
    selected: Option<SelectedTarget>,
    /// The aircraft of the last SELECT that has no bound flight: what an emergency entry acts on.
    pointed: Option<u32>,
    /// The position the last SELECT was made by.
    selected_by: Option<u32>,
    actor: Option<u32>,
    /// The controller registry and the preferences file; none when the run gave no registry.
    signin: Option<SignInConsole>,
    /// The pages of the briefing of the relief offered at each unit, cut once at the offer.
    relief_pages: [Vec<String>; 2],
    queue: Vec<PendingCommand>,
    /// The flight of the last accepted entry, so `UNDO` can name it without a new selection.
    last_entry: Option<PendingCommand>,
    /// The action numbers under which the simulated neighbour's acceptances were queued, each the
    /// `NEXT` that made them, which no entry of the controller has: they are not the
    /// controller's last entry (OA-TRN-014).
    neighbour_ordinals: Vec<u64>,
    /// Results of recent entries with the recorded time they were shown at; shown for 5 s.
    recent_results: Vec<(i64, String)>,
    current_frame: Option<RegionalFrame>,
    journal: OperatorJournal,
    /// The newest frames kept as files and manifest rows; older ones are in `frames.log`.
    frames: crate::operator_frames::FrameRing,
    output: PathBuf,
    settings_sha256: [u8; 32],
    /// Console redraws in the last frames (OA-REG-082); the limits are on this window, never on the
    /// session.
    console_redraws: crate::redraw_window::RedrawWindow,
    /// Entries refused at a limit, by kind, and the rows dropped from a full journal.
    limits: LimitCounts,
    /// The most journal bytes and console redraws one entry has used so far. The gate leaves at
    /// least this much room, so an entry that outgrows the assumed bounds widens it for the next.
    entry_peak: (usize, usize),
    /// The bytes of the report the display made of the last frame, kept to write it to the log.
    report_buf: Vec<u8>,
    wall_start: Instant,
    /// The watch on the host's clocks and on how late each frame is (OA-REG-110, OA-REG-111): the
    /// facts it finds are written to the input log before the cutoff whose frame shows them.
    host: crate::host_faults::HostWatch,
    /// The watch on the host's power, when the session reads it (OA-REG-121): a change is written
    /// to the input log before the cutoff whose frame shows it.
    power: Option<crate::power_status::PowerWatch>,
    /// The watched directory of weather files (OA-WX-021).
    weather: Option<crate::weather::WeatherWatch>,
    input_loss_unresolved: bool,
    /// The refusal record, started at the first limit refusal made with a position set.
    refusal_writer: Option<crate::refusal_writer::RefusalWriter>,
    /// The count of refusal records the disk refused at which the technician is next told: at the
    /// first, then at each doubling, so the lines are bounded by the count's width.
    refusal_next_told: u64,
    /// Every state-changing call goes through here: to the input log first, when there is one.
    log: Option<FileLog>,
    side: InputSide,
    fill: crate::fill_monitor::FillMonitor,
    /// Terrain alert markers left out of the scope, summed over the frames so far.
    markers_omitted: u64,
    /// The journal digests that wait for the frame to be shown, oldest first, as the byte offset
    /// of each in the journal (`None` where its row was not kept).
    later: Vec<Option<usize>>,
    /// The audit sync the last input left to the writer, taken by the console row that shows the
    /// command (see [`Self::update_overlay`]).
    row_ticket: Option<u64>,
    /// The commands shown as recording, oldest first: each is shown as accepted (or refused) when
    /// its audit record is on disk.
    recording: Vec<Recording>,
    /// Set while a recording is being shown, so showing it does not poll again.
    polling: bool,
    /// The entries admitted and waiting for their records, by their ticket, for the row each is
    /// shown as when it is applied or refused (see [`SessionRunner::show_resolved`]). At most
    /// [`crate::entry_pending::MAX_PENDING_ENTRIES`], the most that can wait.
    waiting_entries: Vec<WaitingEntry>,
    /// Conflict-alert controls shown as recording, until their records are on the chain and they
    /// take effect or are refused. At most [`crate::entry_pending::MAX_PENDING_ENTRIES`].
    waiting_controls: Vec<WaitingControl>,
    /// The writer of the console's files on the disk: the frames, `frames.log`, the journal's
    /// log and the preferences (see [`crate::archive_writer`]).
    archive: crate::archive_writer::Archive,
    /// The count at which the loop next tells the technician of each thing the archive writer
    /// could not do: frames, rows of `frames.log`, the journal's log, preferences. The first, and
    /// each doubling.
    archive_told: [u64; 4],
    /// The simulator of a training session; none in a live one (OA-TRN-002).
    trainer: Option<crate::training::Trainer>,
    /// The check that keeps training and live traffic apart, and its refusals so far
    /// (OA-TRN-005, OA-REG-127).
    links: crate::training::LinkGuard,
    /// Where the input log is, when the session has one: the manifest names it and its hash.
    log_path: Option<PathBuf>,
    /// The time the display's report is given as having taken, in place of the clock's: `None`
    /// except in a test, so that two runs of the same actions make the same frames on a machine
    /// that is not quiet.
    report_latency_ns: Option<i64>,
    /// The files whose call at the close did not return (see [`FileLog::finish_within`]).
    close_unanswered: Vec<&'static str>,
    /// The limit of the whole close; [`CLOSE_LIMIT`] unless a test sets a shorter one.
    close_limit: std::time::Duration,
    /// What the journal has said of a log that stopped (see [`SessionRunner::tell_log_stop`]).
    stop_told: StopTold,
    /// The stop of the log as its close left it, and why its stop file is not there, if it is not.
    log_stopped: Option<(crate::log_stop::StopNote, Option<String>)>,
}

/// How far the journal has got with a log that stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopTold {
    /// Nothing is said: the log has not stopped.
    Nothing,
    /// The stop has its row, which ends at this position of the journal.
    Row(usize),
    /// The stop file is not there, so the journal is to be on the disk up to this position.
    NoFile(usize),
    /// The journal was handed to its log up to the stop's row.
    HandedOver,
}

/// A command of a family that waits for its record, shown as recording until it is applied or
/// refused.
struct WaitingControl {
    ticket: u64,
    ordinal: u64,
    /// The journal's tag for the row.
    tag: &'static str,
    /// The command's label, which its row begins with.
    label: String,
    /// The marked emergency an entry names and its aircraft, for the row of a refusal.
    names: Option<String>,
    /// What the console does with a sign-in's result once it is known (see
    /// [`SessionRunner::finish_signin`]).
    signin: Option<Box<SigninContext>>,
}

/// The words of a row that name the audit number, said as what they are when the command took
/// effect at once and its record is not on the chain: still being recorded, or lost.
fn sequence_words(line: String, sequence: u64) -> String {
    let word = format!("AUDIT {sequence}");
    match sequence {
        crate::alert_control::AUDIT_QUEUED => line.replace(&word, "RECORDING"),
        crate::alert_control::AUDIT_NOT_RECORDED => {
            line.replace(&word, "NOT RECORDED; REPORT TO TECHNICIAN")
        }
        _ => line,
    }
}

/// What the console needs of a sign-in command to show its result as the command taken at its step
/// is shown, kept while the command waits for its record.
struct SigninContext {
    kind: &'static str,
    unit: u32,
    /// The briefing of a relief offer the console built, shown with the offer.
    offered: Option<crate::relief_brief::ReliefBrief>,
    /// Why the preference file could not be read, if it could not.
    unreadable: Option<String>,
    /// Why no briefing was built for an offer, if it was not.
    not_built: Option<String>,
}

/// An entry shown as recording until its own record is on the chain and it is applied or refused.
struct WaitingEntry {
    ticket: u64,
    command: PendingCommand,
    /// What the engine said of the entry before its result.
    preview: String,
}

/// An audited command shown as recording until its audit record is durable (OA-REG-098).
struct Recording {
    ticket: u64,
    since: Instant,
    ordinal: u64,
    stamp: ClockStamp,
    /// The row to show once the record is on disk.
    final_text: String,
    late: bool,
}

/// The digest of a control redraw: taken, or left until the frame is shown.
#[derive(Clone, Copy)]
enum Digest {
    Now([u8; 32]),
    Later,
}

/// The 64 bytes a digest that is still to come holds in a journal row, and what they become if
/// the digest cannot be taken.
const LATER_FILL: u8 = b'g';
const FAILED_FILL: u8 = b'-';

impl SessionRunner {
    /// Reads every monitored table once and prints each change of fill state to stderr, the
    /// technician's status output (OA-REG-083). Constant work; nothing is allocated unless a
    /// state changes.
    fn watch_fill(&mut self, markers: Option<oa_display::core::alert_markers::MarkerStats>) {
        use crate::fill_monitor::Table;
        let mut samples = crate::runtime::regional_fill(&self.runtime);
        if let Some(slot) = samples.get_mut(Table::ConsoleJournal as usize) {
            *slot = operator_journal_fill(&self.journal);
        }
        if let Some(stats) = markers {
            self.markers_omitted = self.markers_omitted.saturating_add(stats.omitted);
            if let Some(slot) = samples.get_mut(Table::AlertMarkers as usize) {
                *slot = crate::fill_monitor::FillSample {
                    used: stats.examined,
                    capacity: oa_display::core::alert_markers::MAX_ALERT_MARKERS as u64,
                    refused: self.markers_omitted,
                };
            }
        }
        if let Some(log) = self.log.as_ref() {
            let [records, bytes] = log.fill();
            if let Some(slot) = samples.get_mut(Table::InputLogRecords as usize) {
                *slot = records;
            }
            if let Some(slot) = samples.get_mut(Table::InputLogBytes as usize) {
                *slot = bytes;
            }
        }
        self.fill
            .observe_all(&samples, &mut |change| eprintln!("{}", change.line()));
    }

    /// Logs `input` when there is a log, then applies it; the replay applies the same record
    /// with the same function, so the two cannot differ. A failing log never stops the session.
    fn input(&mut self, input: &LogInput) -> Result<Applied, String> {
        self.poll_recordings()?;
        self.show_resolved()?;
        let applied = match self.log.as_mut() {
            Some(log) => log.apply_at_once(&mut self.runtime, input),
            None => apply_with(&mut self.runtime, &mut self.side, input),
        };
        self.row_ticket = self.log.as_mut().and_then(FileLog::take_audit_ticket);
        self.patch_settled()?;
        self.tell_log_stop()?;
        Ok(applied)
    }

    /// Puts the stop of the input log in the journal when it is first seen. The journal is on the
    /// disk at the close, or when its window is full; when the stop file beside the log could not be
    /// written the journal is handed to its log now, by the archive writer, so that a crash leaves
    /// the stop on the disk all the same.
    fn tell_log_stop(&mut self) -> Result<(), String> {
        use crate::log_stop::Progress;
        let Some(log) = self.log.as_ref() else {
            return Ok(());
        };
        match self.stop_told {
            StopTold::HandedOver => {}
            StopTold::Nothing => {
                if let Some(note) = log.stop_note().cloned() {
                    self.journal_stop(&note)?;
                }
            }
            StopTold::Row(at) => {
                let why = match log.stop_file() {
                    Progress::Failed(_, reason) => reason,
                    Progress::Writing(since) if since.elapsed() >= crate::log_stop::WRITE_LATE => {
                        "the disk did not answer".to_owned()
                    }
                    _ => return Ok(()),
                };
                eprintln!("THE FILE THAT STATES THE LOG'S STOP WAS NOT WRITTEN ({why}); THE OPERATOR JOURNAL STATES IT; REPORT TO TECHNICIAN");
                self.stop_told = StopTold::NoFile(at);
            }
            StopTold::NoFile(at) => {
                // Rows from a digest still to come on stay in the window, so this may take a few
                // inputs.
                self.journal.hand_over_rows();
                if self.journal.handed_to() >= at {
                    self.stop_told = StopTold::HandedOver;
                }
            }
        }
        Ok(())
    }

    /// The journal's row of the stop `note`.
    fn journal_stop(&mut self, note: &crate::log_stop::StopNote) -> Result<(), String> {
        let name = self
            .log_path
            .as_deref()
            .map_or_else(String::new, log_file_name);
        self.journal_event(crate::log_stop::journal_row(&name, note))?;
        self.stop_told = StopTold::Row(self.journal.end());
        Ok(())
    }

    /// Shows each recording whose audit record is now on disk as the row it was waiting to be, and
    /// a recording over [`RECORDING_LATE_AFTER`] old as late, once. A record whose sync failed is
    /// shown as not recorded: nothing reads as accepted before its record is on disk.
    fn poll_recordings(&mut self) -> Result<(), String> {
        if self.recording.is_empty() || self.polling {
            return Ok(());
        }
        self.polling = true;
        let result = self.poll_recordings_inner();
        self.polling = false;
        result
    }

    fn poll_recordings_inner(&mut self) -> Result<(), String> {
        let mut at = 0;
        while at < self.recording.len() {
            let Some(ticket) = self.recording.get(at).map(|r| r.ticket) else {
                break;
            };
            let state = match self.log.as_mut() {
                Some(log) => log.audit_ticket_state(ticket),
                None => Some(Ok(())),
            };
            let (age, late) = match self.recording.get(at) {
                Some(r) => (r.since.elapsed(), r.late),
                None => break,
            };
            match crate::input_log_file::recording_step(state.as_ref(), age, late) {
                crate::input_log_file::RecordingStep::Accepted => {
                    let done = self.recording.remove(at);
                    self.runtime.note_console_entry(
                        done.ordinal,
                        oa_display_interface::ENTRY_ACCEPTED,
                        &done.final_text,
                    );
                    self.show_overlay(&done.final_text, done.ordinal, done.stamp)?;
                }
                crate::input_log_file::RecordingStep::Failed => {
                    let done = self.recording.remove(at);
                    let text = crate::input_log_file::recording_failed_text(done.ordinal);
                    self.runtime.note_console_entry(
                        done.ordinal,
                        oa_display_interface::ENTRY_NOT_RECORDED,
                        &text,
                    );
                    self.show_overlay(&text, done.ordinal, done.stamp)?;
                }
                crate::input_log_file::RecordingStep::Late => {
                    if let Some(r) = self.recording.get_mut(at) {
                        r.late = true;
                        let (ordinal, stamp) = (r.ordinal, r.stamp);
                        let text = crate::input_log_file::recording_late_text(ordinal);
                        self.runtime.note_console_entry(
                            ordinal,
                            oa_display_interface::ENTRY_RECORDING_LATE,
                            &text,
                        );
                        self.show_overlay(&text, ordinal, stamp)?;
                    }
                    at += 1;
                }
                crate::input_log_file::RecordingStep::Wait => at += 1,
            }
        }
        Ok(())
    }

    /// From now on the digest of a control redraw that the console can leave (see
    /// [`Self::control_later`]) is taken by [`Self::settle_digests`], after the frame is shown.
    /// Without an input log there is no evidence line to wait, and nothing is left.
    fn defer_digests(&mut self) -> Result<(), String> {
        if let Some(log) = self.log.as_mut() {
            log.keep_settled();
            log.defer_digests(&mut self.runtime, true)?;
        }
        Ok(())
    }

    /// Takes the digests that wait, writes their evidence lines, and puts them in the journal rows
    /// that held their place.
    fn settle_digests(&mut self) -> Result<(), String> {
        if let Some(log) = self.log.as_mut() {
            log.settle(&mut self.runtime);
        }
        self.patch_settled()
    }

    /// Puts each digest the log settled into the journal row that held its place. A digest that
    /// failed leaves dashes there; the evidence line says why. Every digest is put where it can be,
    /// whatever one before it did; the first that has no place is the error.
    fn patch_settled(&mut self) -> Result<(), String> {
        let Some(log) = self.log.as_mut() else {
            return Ok(());
        };
        let mut first_error = None;
        for digest in log.take_settled() {
            if self.later.is_empty() {
                first_error.get_or_insert("a digest settled that no journal row waited for");
                continue;
            }
            let at = self.later.remove(0);
            let Some(at) = at else { continue };
            let text = match digest {
                Some(digest) => oa_sha256::to_hex(&digest),
                None => String::from_utf8_lossy(&[FAILED_FILL; 64]).into_owned(),
            };
            if let Err(error) = self.journal.patch(at, text.as_bytes()) {
                first_error.get_or_insert(error);
            }
        }
        self.sync_pin();
        first_error.map_or(Ok(()), |error| Err(error.into()))
    }

    /// As [`Self::control`], and the digest may be left: then it is [`Digest::Later`], and the row
    /// that holds it is made with [`Self::journal_row_with`], once.
    fn control_later(&mut self, input: &LogInput) -> Result<Result<Digest, String>, String> {
        let applied = match self.log.as_mut() {
            Some(log) => log.apply(&mut self.runtime, input),
            None => apply_with(&mut self.runtime, &mut self.side, input),
        };
        let deferred = self.log.as_ref().is_some_and(FileLog::last_deferred);
        self.patch_settled()?;
        Ok(match applied.evidence {
            Evidence::Control(_) if deferred => {
                self.later.push(None);
                Ok(Digest::Later)
            }
            Evidence::Control(digest) => Ok(Digest::Now(digest)),
            Evidence::Refused(reason) => Err(reason),
            other => Err(format!(
                "unexpected evidence {}; REPORT TO TECHNICIAN",
                other.line()
            )),
        })
    }

    /// The journal row `row` makes from the digest's text, kept with `keep`. A digest left for
    /// later holds its place, and the offset of the place is remembered to put the digest there.
    fn journal_row_with(
        &mut self,
        digest: Digest,
        row: impl Fn(&str) -> String,
        keep: fn(&mut Self, String) -> Result<(), String>,
    ) -> Result<(), String> {
        match digest {
            Digest::Now(digest) => keep(self, row(&oa_sha256::to_hex(&digest))),
            Digest::Later => {
                let held = row(&String::from_utf8_lossy(&[LATER_FILL; 64]));
                let other = row(&String::from_utf8_lossy(&[b'h'; 64]));
                let at = held
                    .bytes()
                    .zip(other.bytes())
                    .position(|(a, b)| a != b)
                    .ok_or("a journal row has no place for its digest; REPORT TO TECHNICIAN")?;
                // A stream position: it stays right when older rows move to the log.
                let before = self.journal.end();
                keep(self, held)?;
                if self.journal.end() > before {
                    if let Some(slot) = self.later.last_mut() {
                        *slot = Some(before + at);
                    }
                }
                self.sync_pin();
                Ok(())
            }
        }
    }

    /// As [`Self::input`]; an input the runtime refused is an error.
    fn strict(&mut self, input: &LogInput) -> Result<Applied, String> {
        let applied = self.input(input)?;
        match applied.evidence {
            Evidence::Refused(reason) => Err(reason),
            _ => Ok(applied),
        }
    }

    /// A control-layer input: the digest of the redrawn layer, or the refusal text.
    fn control(&mut self, input: &LogInput) -> Result<Result<[u8; 32], String>, String> {
        Ok(match self.input(input)?.evidence {
            Evidence::Control(digest) => Ok(digest),
            Evidence::Refused(reason) => Err(reason),
            other => Err(format!(
                "unexpected evidence {}; REPORT TO TECHNICIAN",
                other.line()
            )),
        })
    }

    /// What the loop does on each pass for commands whose records are on their way: shows the
    /// recordings whose records have landed, and applies what the entries wait for when an input
    /// is due for them (their records taken onto the chain, each entry applied or refused). With
    /// no entry waiting, which is every session that does not defer entries, this is the first.
    fn service(&mut self) -> Result<(), String> {
        self.poll_recordings()?;
        if let Some(log) = self.log.as_mut() {
            if log.entries_waiting(&self.runtime) && log.entries_due(&mut self.runtime) {
                log.settle_due(&mut self.runtime);
            }
        }
        self.tell_refusal_failures()?;
        self.journal.reap();
        self.tell_archive()?;
        self.show_resolved()
    }

    /// Draws one console line for each thing the archive writer could not do: at the first, and
    /// each time the count doubles, not at every one. The writer counts them on its thread.
    fn tell_archive(&mut self) -> Result<(), String> {
        let archive = self.archive.clone();
        let (prefs, reason) = archive.prefs_failed();
        let counts = [
            archive.frames_failed(),
            archive.rows_lost(),
            archive.spill_failures(),
            prefs,
        ];
        for (at, count) in counts.into_iter().enumerate() {
            let Some(next) = self.archive_told.get_mut(at) else {
                continue;
            };
            if count < *next {
                continue;
            }
            *next = count.saturating_mul(2);
            let row = match at {
                0 => format!("FRAME FILES NOT WRITTEN; REPORT TO TECHNICIAN ({count} SO FAR)"),
                1 => format!("FRAMES LOG ROWS LOST; REPORT TO TECHNICIAN ({count} SO FAR)"),
                2 => "OPERATOR JOURNAL LOG NOT WRITTEN; ITS WINDOW HOLDS THE ROWS UNTIL IT IS FULL; REPORT TO TECHNICIAN".to_owned(),
                _ => format!("PREFERENCES NOT SAVED: {reason}"),
            };
            self.journal_event(format!("ARCHIVE\t{}\t{row}\n", self.next_action))?;
            self.refusal_row_noted(&row, self.next_action)?;
        }
        Ok(())
    }

    /// Draws one console line when the disk has refused the refusal record's writes: at the first,
    /// and each time the count doubles, not at every record. The writer counts them on its thread.
    fn tell_refusal_failures(&mut self) -> Result<(), String> {
        let Some(failed) = self
            .refusal_writer
            .as_ref()
            .map(crate::refusal_writer::RefusalWriter::failed)
        else {
            return Ok(());
        };
        if failed < self.refusal_next_told {
            return Ok(());
        }
        self.refusal_next_told = failed.saturating_mul(2);
        let row = format!("REFUSAL NOT RECORDED; REPORT TO TECHNICIAN ({failed} SO FAR)");
        self.journal_event(format!("REFUSAL\t{}\t{row}\n", self.next_action))?;
        self.refusal_row_noted(&row, self.next_action)
    }

    /// Shows each entry that was applied or refused since the last call as the row it came to, in
    /// place of "recording", as a command whose record landed is. The row is a console redraw of
    /// the present state: no frame is stepped and no cutoff is added. An accepted entry is the
    /// one `UNDO` reverses, as an entry accepted at its step is.
    fn show_resolved(&mut self) -> Result<(), String> {
        let (resolved, mut done) = match self.log.as_mut() {
            Some(log) => (log.take_resolutions(), log.take_done()),
            None => return Ok(()),
        };
        for (ticket, result) in resolved {
            let Some(at) = self.waiting_entries.iter().position(|w| w.ticket == ticket) else {
                let receipt = done
                    .iter()
                    .position(|(t, _)| *t == ticket)
                    .map(|at| done.remove(at).1);
                self.show_resolved_control(ticket, &result, receipt)?;
                continue;
            };
            let waiting = self.waiting_entries.remove(at);
            let text = if waiting.preview.is_empty() {
                result.clone()
            } else {
                format!("{} {result}", waiting.preview)
            };
            let state = if result == ENTRY_MESSAGES.accepted || result == ENTRY_MESSAGES.undone {
                oa_display_interface::ENTRY_ACCEPTED
            } else {
                oa_display_interface::ENTRY_REFUSED
            };
            if result == ENTRY_MESSAGES.undone {
                self.last_entry = None;
            } else if result == ENTRY_MESSAGES.accepted {
                self.note_last_entry(waiting.command);
                self.train_note(&waiting.command);
            }
            let ordinal = waiting.command.ordinal;
            self.runtime.note_console_entry(ordinal, state, &text);
            let stamp = clock_stamp(self.wall_start)?;
            self.show_overlay(&text, ordinal, stamp)?;
        }
        Ok(())
    }

    /// Shows a command that waits for its record, under `ticket`, as recording until the loop
    /// settles it, and gives the row.
    fn waiting_row(&mut self, ticket: u64, ordinal: u64, tag: &'static str, text: &str) -> String {
        if self.waiting_controls.len() < crate::entry_pending::MAX_PENDING_ENTRIES {
            self.waiting_controls.push(WaitingControl {
                ticket,
                ordinal,
                tag,
                label: text.to_owned(),
                names: None,
                signin: None,
            });
        }
        format!("{text} {}", crate::commands::RECORDING_RESULT)
    }

    /// What a command of a family that waits for its record came to, or the notice that a
    /// command that took effect at once was not recorded: the row is shown in place of
    /// "recording" and journalled as the control's own result is.
    fn show_resolved_control(
        &mut self,
        ticket: u64,
        result: &str,
        receipt: Option<Box<crate::signin::SignInReceipt>>,
    ) -> Result<(), String> {
        let (tag, ordinal, line) = match self
            .waiting_controls
            .iter()
            .position(|w| w.ticket == ticket)
        {
            Some(at) => {
                let waiting = self.waiting_controls.remove(at);
                // A sign-in is shown as the same command taken at its step is, with the
                // receipt, so what it does beside the row (saving the outgoing controller's
                // preferences) is done now.
                if let Some(context) = waiting.signin {
                    let outcome = match receipt {
                        Some(receipt) => Ok(*receipt),
                        None => Err(crate::signin::SignInRefusal {
                            reason: result
                                .strip_prefix("REFUSED: ")
                                .unwrap_or(result)
                                .to_owned(),
                            audited: true,
                        }),
                    };
                    let stamp = clock_stamp(self.wall_start)?;
                    return self.finish_signin(*context, outcome, waiting.ordinal, stamp);
                }
                (
                    waiting.tag,
                    waiting.ordinal,
                    match (waiting.names, result.strip_prefix("REFUSED: ")) {
                        (Some(names), Some(why)) => {
                            format!("{} REFUSED {names}: {why}", waiting.label)
                        }
                        _ => format!("{} {result}", waiting.label),
                    },
                )
            }
            None => ("CA_CONTROL", self.next_action, result.to_owned()),
        };
        let stamp = clock_stamp(self.wall_start)?;
        operator_journal_push(
            &mut self.journal,
            format!(
                "{tag}\t{ordinal}\t{}\t{}\t{line}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.update_overlay(&line, ordinal, stamp)
    }

    /// The wake the writers ring, when the session has a log.
    fn wake(&self) -> Option<Arc<crate::loop_wake::LoopWake>> {
        self.log.as_ref().map(FileLog::wake)
    }

    /// How long the loop's next poll may wait: `base_ms`, or less when an entry's deadline comes
    /// first. A writer's ring ends the wait earlier still; this is the bound when none comes.
    fn wait_ms(&self, base_ms: u32) -> u32 {
        let Some(at) = self
            .log
            .as_ref()
            .and_then(|log| log.entry_deadline(&self.runtime))
        else {
            return base_ms;
        };
        let left = at.saturating_duration_since(Instant::now());
        // Rounded up, so the poll does not return just before the deadline.
        let ms = u32::try_from(left.as_millis().saturating_add(1)).unwrap_or(u32::MAX);
        base_ms.min(ms)
    }

    /// Waits for every command still shown as recording to be on disk and shows its result, so
    /// the session does not end with a row that reads as not accepted for a record that is. The
    /// wait is on the writers' ring, with the idle pass as its bound, and ends at `until` at the
    /// latest.
    fn drain_recordings(&mut self, until: Instant) {
        let until = until.min(Instant::now() + std::time::Duration::from_secs(30));
        let wake = self.wake();
        while !self.recording.is_empty() && Instant::now() < until {
            // What was rung is taken before the state is read, so a ring after it is kept.
            if let Some(wake) = wake.as_ref() {
                wake.take();
            }
            if self.poll_recordings().is_err() || self.recording.is_empty() {
                break;
            }
            match wake.as_ref() {
                Some(wake) => {
                    wake.wait(std::time::Duration::from_millis(u64::from(
                        IDLE_PASS_WAIT_MS,
                    )));
                }
                None => break,
            }
        }
    }

    /// Waits for the refusal record's writer, for at most the entry chain's drain limit and not
    /// past `until`, and says on the terminal how many refusals are not on the record.
    fn drain_refusals(&mut self, until: Instant) {
        let Some(writer) = self.refusal_writer.as_mut() else {
            return;
        };
        let limit = crate::refusal_writer::REFUSAL_DRAIN_LIMIT
            .min(until.saturating_duration_since(Instant::now()));
        let drained = writer.drain(limit);
        let lost = writer.lost();
        if lost > 0 {
            eprintln!(
                "{} refusal record(s) were not written; REPORT TO TECHNICIAN",
                lost
            );
        }
        if !drained {
            self.close_unanswered.push(REFUSAL_RECORD_FILE);
        }
    }

    /// The close of the log within `gate`: each wait ends at its own limit or at the gate's
    /// deadline, whichever is sooner, and each file call the close makes is named to the gate
    /// first.
    fn finish_log_gated(&mut self, gate: &CloseGate) -> Result<(), String> {
        gate.step("entries")?;
        if let Some(log) = self.log.as_mut() {
            log.note_close();
            if !log.drain_entries_until(&mut self.runtime, gate.until) {
                self.close_unanswered.push(ENTRY_CHAIN_FILE);
            }
        }
        // A row that fails to show here (the presentation window is full at the close) is not an
        // error of the close: the entry is on the log and the chain either way.
        let _ = self.show_resolved();
        gate.step("recordings")?;
        self.drain_recordings(gate.until);
        gate.step("refusal record")?;
        self.drain_refusals(gate.until);
        if let Some(line) = self.fill.closing_line() {
            eprintln!("{line}");
        }
        // The log is closed whether or not the digests could be settled.
        gate.step("digests")?;
        let settled = self.settle_digests();
        if settled.is_err() {
            self.dash_waiting();
        }
        gate.step("input log")?;
        if let Some(log) = self.log.take() {
            let left = gate.until.saturating_duration_since(Instant::now());
            let summary = log.finish_within(left.min(crate::input_log_file::FINISH_LIMIT));
            self.close_unanswered
                .extend(summary.unanswered.iter().copied());
            eprintln!("{}", summary.line());
            if let Some(note) = summary.note {
                if self.stop_told == StopTold::Nothing {
                    self.journal_stop(&note)?;
                }
                self.log_stopped = Some((note, summary.stop_file_missing));
            }
        }
        settled
    }

    /// Dashes in every journal place still waiting for a digest.
    fn dash_waiting(&mut self) {
        for at in self.later.drain(..).flatten() {
            self.journal.fill(at, 64, FAILED_FILL);
        }
        self.sync_pin();
    }

    /// The limit that stops an entry starting now, if any. A QUIT is never held by a limit.
    fn entry_limit(&self, quit: bool) -> Option<Limit> {
        if quit {
            return None;
        }
        if self.console_redraws.used() + self.entry_peak.1.max(PRESENTATION_ENTRY_UPDATES)
            > crate::surveillance::MAX_PRESENTATION_UPDATES - PRESENTATION_REFUSAL_RESERVE
        {
            return Some(Limit::Presentation);
        }
        if self.journal_closing() {
            return Some(Limit::Journal);
        }
        None
    }

    fn journal_closing(&self) -> bool {
        !self
            .journal
            .can_hold(self.entry_peak.0.max(JOURNAL_ENTRY_ROOM) + JOURNAL_CLOSE_ROOM)
    }

    /// The journal keeps in memory every row from the earliest digest still to be filled in.
    fn sync_pin(&mut self) {
        let pin = self.later.iter().flatten().next().copied();
        self.journal.set_pin(pin);
    }

    /// Why a QUIT typed now cannot end the session, if it cannot.
    fn quit_blocker(&self) -> Option<&'static str> {
        if !self.queue.is_empty() {
            Some("QUIT with queued local commands is unresolved; enter NEXT first")
        } else if self.input_loss_unresolved {
            Some("QUIT before evdev resynchronization is incomplete; REPORT TO TECHNICIAN")
        } else {
            None
        }
    }

    /// Refuses the one entry that ran into `limit`: counted, journaled while the journal has room,
    /// and drawn on the console row at the first refusal and at each doubling of the count (the
    /// redraws are bounded by the reserve, not by how often the entry is tried). Nothing about
    /// the entry is applied and no input is logged for it.
    fn refuse_at_limit(&mut self, limit: Limit) -> Result<(), String> {
        let count = self.limits.slot(limit);
        *count = count.saturating_add(1);
        let refused = *count;
        let ordinal = self.next_action;
        let row = limit.row(refused);
        self.journal_event(format!("REFUSAL\t{ordinal}\t{row}\n"))?;
        // The record goes to the disk on a thread of its own, so the row is drawn at once. A record
        // the queue cannot take is lost: the row says so, whether or not it is one of the rows the
        // count of refusals draws.
        let queued = self.record_limit_refusal(&row)?;
        if refused.is_power_of_two() || !queued {
            let row = if queued {
                row
            } else {
                format!("{row}; REFUSAL NOT RECORDED; REPORT TO TECHNICIAN")
            };
            self.refusal_row_noted(&row, ordinal)?;
        }
        Ok(())
    }

    /// Puts a limit-refused entry on the refusal record: the position the console is set to and
    /// the controller signed on at it, `none` when nobody is. With no position set there is no
    /// unit that made the entry, and the record does not attribute it to one: nothing is recorded,
    /// and the refusal is left to the console row's count. The record is a hash chain of its own
    /// (same principals, same text rules as the entry chain) and not the entry chain: a refusal is
    /// not an input, so it is not in the input log, and a replay carries neither it nor a chain
    /// position it would have moved (OA-REG-082).
    fn record_limit_refusal(&mut self, row: &str) -> Result<bool, String> {
        let Some(unit) = self.actor else {
            return Ok(true);
        };
        let controller = crate::runtime::regional_signin_holder(&self.runtime, unit);
        let clocks = clock_stamp(self.wall_start)?;
        let record = crate::entry_audit::EntryRecord {
            actor_unit: unit,
            identity: FlightIdentity {
                gufi: [0; 16],
                aircraft_address: 0,
                centre: [0; 4],
                plan_id: [0; 12],
            },
            intent: Intent::UndoLast,
            prior: None,
            new_value: None,
            result: crate::entry_audit::EntryResult::LimitRefused {
                unit,
                controller,
                row,
            },
            time_ns: self.current_frame.as_ref().map_or(0, |frame| {
                u64::try_from(frame.surveillance.time_ns).unwrap_or(0)
            }),
            wall_ms: clocks.wall_ms,
            monotonic_ns: clocks.monotonic_ns,
        };
        if self.refusal_writer.is_none() {
            let path = std::path::absolute(self.output.join(REFUSAL_AUDIT_FILE))
                .map_err(|e| format!("refusal record path: {e}"))?;
            self.refusal_writer = Some(crate::refusal_writer::RefusalWriter::new(
                path,
                crate::entry_audit::local_unit_registry()?,
            ));
        }
        match self.refusal_writer.as_mut() {
            Some(writer) => {
                let event = crate::entry_audit::event_of(writer.registry(), &record)?;
                Ok(writer.submit(event))
            }
            None => Ok(true),
        }
    }

    /// A journal row that is not an entry's own: dropped, and counted, when the journal has no
    /// room left before the QUIT's. Never an error.
    fn journal_push(&mut self, row: String) -> Result<(), String> {
        operator_journal_push(&mut self.journal, row)
    }

    fn journal_event(&mut self, row: String) -> Result<(), String> {
        if !self.journal.can_hold(row.len() + JOURNAL_CLOSE_ROOM) {
            self.limits.rows_dropped = self.limits.rows_dropped.saturating_add(1);
            return Ok(());
        }
        operator_journal_push(&mut self.journal, row)
    }

    /// Draws `text` on the console row from the redraws kept in reserve. When none is left, or
    /// the scope has no frame yet, the text goes to the terminal and the row keeps its last text.
    fn refusal_row_noted(&mut self, text: &str, ordinal: u64) -> Result<(), String> {
        self.runtime
            .note_console_entry(ordinal, oa_display_interface::ENTRY_REFUSED, text);
        self.refusal_row(text, ordinal)
    }

    fn refusal_row(&mut self, text: &str, ordinal: u64) -> Result<(), String> {
        let spent = self.console_redraws.used() >= crate::surveillance::MAX_PRESENTATION_UPDATES;
        if self.current_frame.is_some() && !spent {
            let stamp = clock_stamp(self.wall_start)?;
            let safe = crate::code_bank_session::with_notice(
                &text.replace(|c: char| !(c.is_ascii_graphic() || c == ' '), "?"),
                crate::runtime::regional_no_code_notice(&self.runtime).as_deref(),
                128,
            );
            if !self.console_redraws.add() {
                return Err("console redraw counter overflow; REPORT TO TECHNICIAN".into());
            }
            if let Ok(digest) = self.control_later(&LogInput::Console(safe.clone()))? {
                self.journal_row_with(
                    digest,
                    |hex| {
                        format!(
                            "CONSOLE\t{ordinal}\t{}\t{}\t{}\t{hex}\n",
                            stamp.wall_ms, stamp.monotonic_ns, safe
                        )
                    },
                    Self::journal_event,
                )?;
                return Ok(());
            }
        }
        writeln!(std::io::stdout(), "REFUSED: {text}").map_err(|e| e.to_string())
    }

    /// The claim a console entry makes: the unit it acts for and the controller signed in there.
    fn console_claim(&self) -> (u32, [u8; 8]) {
        let position = self.actor.unwrap_or(0);
        let holder = self
            .signin
            .as_ref()
            .and_then(|_| crate::runtime::regional_signin_holder(&self.runtime, position))
            .unwrap_or([0; 8]);
        (position, holder)
    }

    /// One entry the grammar has read, made as the request it is: the console's own claim and the
    /// next number as its display sequence.
    fn action(&mut self, action: Action, stamp: ClockStamp) -> Result<bool, String> {
        // A word of the pilot is not an entry of the controller's chain: it is made to the
        // simulated pilot of a training session, and a live session refuses it.
        if let Action::Pilot(entry) = action {
            return self.pilot_entry(entry, stamp);
        }
        let (position, principal) = self.console_claim();
        let request = crate::entry_request::request_for(
            &action,
            self.next_action.saturating_add(1),
            position,
            principal,
        );
        self.request(&request, stamp)
    }

    /// The one entry point of the engine: one request from a display, typed text or any other. What
    /// it writes to the journal and how many redraws it makes are measured, so the room the gate
    /// leaves is never less than the largest entry seen.
    fn request(&mut self, request: &EntryRequest, stamp: ClockStamp) -> Result<bool, String> {
        self.measured(|runner| runner.entry(request, stamp))
    }

    /// Makes an entry and keeps the most journal bytes and redraws one has used.
    fn measured(
        &mut self,
        entry: impl FnOnce(&mut Self) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let before = (self.journal.end(), self.console_redraws.used());
        let quit = entry(self)?;
        let used = (
            self.journal.end().saturating_sub(before.0),
            self.console_redraws.used().saturating_sub(before.1),
        );
        self.entry_peak = (self.entry_peak.0.max(used.0), self.entry_peak.1.max(used.1));
        Ok(quit)
    }

    /// The claim and values of `request` checked, as the session's action or the reason it is
    /// refused.
    fn validate(&self, request: &EntryRequest) -> Result<Action, String> {
        crate::entry_request::check_claim(request, self.actor, self.signin.is_some(), |unit| {
            crate::runtime::regional_signin_holder(&self.runtime, unit)
        })?;
        crate::entry_request::action_for(request)
    }

    fn entry(&mut self, request: &EntryRequest, stamp: ClockStamp) -> Result<bool, String> {
        let validated = self.validate(request);
        let quit = matches!(validated, Ok(Action::Quit));
        if let Some(limit) = self.entry_limit(quit) {
            // The refusal is shown under the number the display gave this request.
            self.runtime
                .bind_display_seq(self.next_action, request.display_seq);
            self.refuse_at_limit(limit)?;
            return Ok(false);
        }
        // With the journal at its close room a QUIT that cannot end the session is refused
        // without a row of its own, so repeated tries cannot use up the room the real QUIT needs.
        if quit && self.journal_closing() {
            if let Some(reason) = self.quit_blocker() {
                self.runtime
                    .bind_display_seq(self.next_action, request.display_seq);
                self.journal_event(format!("REFUSAL\t{}\t{reason}\n", self.next_action))?;
                self.refusal_row_noted(reason, self.next_action)?;
                return Ok(false);
            }
        }
        self.next_action = self
            .next_action
            .checked_add(1)
            .ok_or("operator action ordinal overflow; REPORT TO TECHNICIAN")?;
        let ordinal = self.next_action;
        self.runtime.bind_display_seq(ordinal, request.display_seq);
        let cutoff = self
            .current_frame
            .as_ref()
            .map_or(0, |frame| frame.surveillance.time_ns);
        // The request goes on the input log as the entry that was made, before anything it does.
        let mut bytes = Vec::new();
        oa_display_interface::encode_request(request, &mut bytes)
            .map_err(|e| format!("entry request not encodable: {}", e.reason()))?;
        self.input(&LogInput::EntryRequest(bytes))?;
        let action = match validated {
            Ok(action) => action,
            Err(reason) => {
                operator_journal_push(
                    &mut self.journal,
                    format!(
                        "ACTION\t{ordinal}\t{}\t{}\t{cutoff}\t{request:?}\n",
                        stamp.wall_ms, stamp.monotonic_ns
                    ),
                )?;
                self.refusal(ordinal, &reason)?;
                return Ok(false);
            }
        };
        operator_journal_push(
            &mut self.journal,
            format!(
                "ACTION\t{ordinal}\t{}\t{}\t{cutoff}\t{action:?}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        if self.current_frame.is_none() && !matches!(action, Action::Next | Action::Quit) {
            self.refusal(
                ordinal,
                "advance one recorded receipt before selecting or issuing actions",
            )?;
            return Ok(false);
        }
        if action != Action::Enter {
            let expire = LogInput::TakeExpire {
                now_micros: micros(stamp),
            };
            if let Outcome::Expired(Some(take)) = self.input(&expire)?.outcome {
                self.take_expired(take, ordinal, stamp)?;
            }
        }
        match action {
            Action::Next => self.advance(ordinal)?,
            Action::Select(address) => self.select(address, ordinal)?,
            Action::Actor(unit) if self.signin_blocks_actor(unit) => {
                let reason = format!("ACTOR {unit}: no controller is signed in at unit {unit}");
                self.refusal(ordinal, &reason)?;
            }
            Action::Actor(unit) => {
                self.actor = Some(unit);
                let note = self.sector_scope(unit);
                operator_journal_push(
                    &mut self.journal,
                    format!(
                        "ACTOR\t{ordinal}\t{unit}\t{}\t{}\n",
                        stamp.wall_ms, stamp.monotonic_ns
                    ),
                )?;
                self.update_overlay(&format!("ACTOR {unit}{note}"), ordinal, stamp)?;
            }
            Action::Intent(intent) => self.queue_intent(intent, ordinal, stamp)?,
            Action::Preview(intent) => self.preview_entry(intent, ordinal, stamp)?,
            Action::Undo => self.undo(ordinal, stamp)?,
            Action::Enter => self.enter(ordinal, stamp)?,
            Action::Ctl(command) => self.ctl(command, ordinal, stamp)?,
            Action::CaSuppress(other) => self.ca_control(Some(other), 0, ordinal, stamp)?,
            Action::CaRestore(id) => self.ca_control(None, id, ordinal, stamp)?,
            Action::CaControl(entry) => self.ca_control_entry(&entry, ordinal, stamp)?,
            Action::Emergency(entry) => self.emergency_entry(entry, ordinal, stamp)?,
            Action::Hold(hold) => self.hold(hold, ordinal, stamp)?,
            Action::Sectors(action) => self.sectors(action, ordinal, stamp)?,
            Action::SignIn(action) => self.signin_action(action, ordinal, stamp)?,
            Action::View(action) => self.view_action(action, ordinal, stamp)?,
            Action::Sua(action) => self.sua_action(action, ordinal, stamp)?,
            Action::Track(action) => self.track_action(action, ordinal, stamp)?,
            // Never made from a request: a pilot word is taken before the request is made.
            Action::Pilot(_) => self.refusal(ordinal, oa_display::console::UNKNOWN_ENTRY)?,
            Action::Quit => {
                // Typed at the console, a QUIT that cannot end the session is refused on the
                // console row and the session goes on; the end-of-session checks stay fatal.
                if let Some(reason) = self.quit_blocker() {
                    self.refusal(ordinal, reason)?;
                    return Ok(false);
                }
                let counts = self.limits;
                if counts != LimitCounts::default() {
                    let [presentation, journal] = counts.refused();
                    operator_journal_push(
                        &mut self.journal,
                        format!(
                            "LIMIT_REFUSALS\t{presentation}\t{journal}\t{}\n",
                            counts.rows_dropped
                        ),
                    )?;
                }
                if self.links.total() > 0 {
                    let [input, output, node, simulated, entry] = self.links.counts();
                    operator_journal_push(
                        &mut self.journal,
                        format!(
                            "TRAINING_REFUSALS\t{input}\t{output}\t{node}\t{simulated}\t{entry}\n"
                        ),
                    )?;
                }
                operator_journal_push(
                    &mut self.journal,
                    format!(
                        "QUIT\t{ordinal}\t{}\t{}\n",
                        stamp.wall_ms, stamp.monotonic_ns
                    ),
                )?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Builds the next cutoff of a training session's traffic when the console reaches it, and
    /// queues the acceptances that the neighbouring positions are due to make by it (OA-TRN-003,
    /// OA-TRN-014). A live session has no trainer and nothing changes.
    fn supply_training(&mut self) -> Result<(), String> {
        let Some(trainer) = self.trainer.as_mut() else {
            return Ok(());
        };
        if self.next_batch < self.batches.len() || self.next_batch >= MAX_FRAMES {
            return Ok(());
        }
        if let Some(frame) = self.current_frame.as_ref() {
            let room = MAX_OPERATOR_QUEUE.saturating_sub(self.queue.len());
            let view_sequence = u32::try_from(frame.sequence).unwrap_or(u32::MAX);
            let due = trainer.due_acceptances(
                &frame.controller_views,
                view_sequence,
                self.next_action,
                room,
            );
            if !due.is_empty() {
                self.neighbour_ordinals.push(self.next_action);
            }
            self.queue.extend(due);
        }
        self.batches.push(trainer.next_batch()?);
        Ok(())
    }

    /// The simulated pilots and neighbouring positions answer the entries the frame accepted, and
    /// what the pilots said is shown on the console row with the entries' own results.
    fn train_responds(
        &mut self,
        queued: &[PendingCommand],
        dispatches: &[crate::commands::Dispatch],
        frame_ns: i64,
    ) {
        let Some(trainer) = self.trainer.as_mut() else {
            return;
        };
        for command in crate::training::accepted_entries(queued, dispatches) {
            trainer.note_entry(command.identity.aircraft_address, command.request.intent);
        }
        for line in trainer.take_said() {
            self.recent_results.push((frame_ns, line));
        }
    }

    /// An entry accepted after its record was on disk is answered as one accepted in its frame.
    fn train_note(&mut self, command: &PendingCommand) {
        if let Some(trainer) = self.trainer.as_mut() {
            trainer.note_entry(command.identity.aircraft_address, command.request.intent);
        }
    }

    /// A word of the pilot for the selected flight (OA-TRN-012, OA-REG-128): the pilot of a
    /// training session is told it and answers after its delay; a live session refuses it by name
    /// and counts the refusal. It passes the limits every entry passes (OA-REG-082).
    fn pilot_entry(
        &mut self,
        word: crate::training::PilotWord,
        stamp: ClockStamp,
    ) -> Result<bool, String> {
        if let Some(limit) = self.entry_limit(false) {
            self.runtime
                .bind_display_seq(self.next_action, self.next_action.saturating_add(1));
            self.refuse_at_limit(limit)?;
            return Ok(false);
        }
        self.measured(|runner| runner.pilot_told(word, stamp))
    }

    fn pilot_told(
        &mut self,
        word: crate::training::PilotWord,
        stamp: ClockStamp,
    ) -> Result<bool, String> {
        let ordinal = self
            .next_action
            .checked_add(1)
            .ok_or("operator action ordinal overflow; REPORT TO TECHNICIAN")?;
        self.next_action = ordinal;
        self.runtime.bind_display_seq(ordinal, ordinal);
        let cutoff = self
            .current_frame
            .as_ref()
            .map_or(0, |frame| frame.surveillance.time_ns);
        operator_journal_push(
            &mut self.journal,
            format!(
                "ACTION\t{ordinal}\t{}\t{}\t{cutoff}\t{word:?}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        if let Err(refused) = self.links.admit_entry(crate::training::pilot_word(word)) {
            self.refusal(ordinal, &refused.text)?;
            return Ok(false);
        }
        let entry = match word {
            Ok(entry) => entry,
            Err(word) => {
                self.refusal(ordinal, &crate::training::pilot_reason(word))?;
                return Ok(false);
            }
        };
        let Some(selected) = self.selected else {
            self.refusal(
                ordinal,
                "NOT SENDABLE: SELECT one bound current flight before commanding",
            )?;
            return Ok(false);
        };
        // A session that admitted the entry is in training, and a training session has its
        // trainer: with none there is nothing to tell the word to.
        let Some(trainer) = self.trainer.as_mut() else {
            return Ok(false);
        };
        match trainer.pilot_entry(selected.view.address, entry) {
            Ok(text) => self.update_overlay(&text, ordinal, stamp)?,
            Err(reason) => self.refusal(ordinal, &reason)?,
        }
        Ok(false)
    }

    fn advance(&mut self, ordinal: u64) -> Result<(), String> {
        self.supply_training()?;
        let Some(recorded) = self.batches.get(self.next_batch).cloned() else {
            self.refusal(ordinal, "no recorded receipt group remains; enter QUIT")?;
            return Ok(());
        };
        if matches!(
            self.input(&LogInput::TakeCancel)?.outcome,
            Outcome::Cancel(true)
        ) {
            operator_journal_push(
                &mut self.journal,
                format!("TAKE_CANCEL\t{ordinal}\tnext frame\n"),
            )?;
        }
        let mut batch_full_refused = 0usize;
        let queued = if recorded.events.len().saturating_add(self.queue.len())
            > crate::MAX_EVENTS_PER_RECEIPT
        {
            let refused_commands = core::mem::take(&mut self.queue);
            batch_full_refused = refused_commands.len();
            for command in &refused_commands {
                self.refusal(
                    command.ordinal,
                    "queued command refused: receipt batch full; enter the command again",
                )?;
            }
            Vec::new()
        } else {
            core::mem::take(&mut self.queue)
        };
        let batch = prepare_batch(
            &recorded,
            &queued,
            &mut self.next_sequence,
            &mut self.journal,
        )?;
        let rows = core::mem::take(&mut self.set_aside.unlisted);
        self.strict(&LogInput::RefuseUnlisted { rows })?;
        while self
            .set_aside
            .rows
            .first()
            .is_some_and(|(_, before)| *before <= self.next_batch)
        {
            let (row, _) = self.set_aside.rows.remove(0);
            let refuse = LogInput::RefuseRow {
                line: row.line,
                kind: row.kind,
            };
            self.strict(&refuse)?;
        }
        let clocks = clock_stamp(self.wall_start)?;
        let stamp = crate::entry_audit::Stamp {
            wall_ms: clocks.wall_ms,
            monotonic_ns: clocks.monotonic_ns,
        };
        if let Some(power) = self.power.as_mut().and_then(|watch| watch.before_cutoff()) {
            self.strict(&LogInput::Power {
                on_mains: power.on_mains,
                runtime_left_s: power.runtime_left_s,
            })?;
        }
        self.feed_weather(batch.receipt_ns)?;
        for notice in self.host.before_cutoff(stamp).into_iter().flatten() {
            self.strict(&LogInput::HostNotice {
                class: notice.class,
                value: notice.value,
            })?;
        }
        let began = Instant::now();
        let stepped = self.strict(&LogInput::Step { batch, stamp })?;
        self.host.after_frame(
            stamp.monotonic_ns,
            clock_stamp(self.wall_start)?.monotonic_ns,
        );
        let Some(mut frame) = stepped.frame.map(|frame| *frame) else {
            self.next_batch += 1;
            self.selected = None;
            self.pointed = None;
            return Ok(());
        };
        self.next_batch += 1;
        self.watch_fill(frame.surveillance.msaw_markers);
        self.selected = None; // Every command requires selection against the newest view sequence.
        self.pointed = None;
        if frame.controller_dispatches.len() > crate::MAX_EVENTS_PER_RECEIPT {
            return Err(
                "command outcome presentation exceeds receipt work budget; REPORT TO TECHNICIAN"
                    .into(),
            );
        }
        self.note_results(
            &queued,
            &frame.controller_dispatches,
            frame.surveillance.time_ns,
        )?;
        self.train_responds(
            &queued,
            &frame.controller_dispatches,
            frame.surveillance.time_ns,
        );
        // An INACTIVE that expired asks the controller to enter the area again: each says so on the
        // console row, from the redraws kept for refusals.
        for line in &frame.sua_expired {
            self.refusal_row_noted(line, self.next_action)?;
        }
        let selection_note = if frame.controller_dispatches.is_empty() && batch_full_refused == 0 {
            "SELECT then issue command".to_owned()
        } else {
            let accepted = frame
                .controller_dispatches
                .iter()
                .filter(|dispatch| {
                    dispatch.refusal.is_empty()
                        && dispatch.outcome.as_ref().is_some_and(|outcome| {
                            outcome.adapter_refusal.is_none()
                                && matches!(
                                    outcome.operation,
                                    Some(
                                        oa_flight::Outcome::Applied | oa_flight::Outcome::Unchanged
                                    )
                                )
                        })
                })
                .count();
            let refused = (frame.controller_dispatches.len() - accepted)
                .checked_add(batch_full_refused)
                .ok_or("command refusal count overflow; REPORT TO TECHNICIAN")?;
            format!("COMMANDS ACCEPTED {accepted} REFUSED {refused}; SELECT AGAIN")
        };
        let selection_note = self.with_results(selection_note);
        self.clear_runtime_selection(&format!("FRAME:{}", frame.sequence))?;
        self.reserve_presentation_update()?;
        let digest = self.control(&LogInput::Console(selection_note.clone()))??;
        // The frame is on the screen: the display reports it (OA-DIF-015, OA-DIF-016).
        self.report_display(began)?;
        frame.controller_selection_kind = oa_display::interaction::SelectionKind::None;
        frame.controller_selected_address = None;
        frame.controller_selection = None;
        frame.console_text = selection_note;
        frame.surveillance.frame_sha256 = digest;
        operator_journal_push(
            &mut self.journal,
            format!(
                "OVERLAY\tFRAME\t{}\t{}\n",
                frame.sequence,
                oa_sha256::to_hex(&digest)
            ),
        )?;
        self.file_frame(&frame)?;
        self.console_redraws.advance_to(frame.sequence);
        self.current_frame = Some(frame);
        Ok(())
    }

    /// Gives the engine what the weather directory has at `receipt_ns`, through the log
    /// (OA-WX-021).
    fn feed_weather(&mut self, receipt_ns: i64) -> Result<(), String> {
        let weather = self.weather.as_mut();
        let found = weather.map(|watch| watch.before_cutoff(receipt_ns));
        for event in found.into_iter().flatten() {
            let input = crate::weather::take(&mut self.runtime, event);
            self.strict(&input)?;
        }
        Ok(())
    }

    /// Draws the frame's report and picture and hands their files to the archive writer, with its
    /// row for the ring.
    fn file_frame(&mut self, frame: &RegionalFrame) -> Result<(), String> {
        let rendered = render_frame(frame, &self.runtime)?;
        let (report_hash, ppm_hash) = (rendered.report_hash, rendered.ppm_hash);
        // The files are written by the archive writer, behind this loop; a frame it cannot take is
        // not written, and its row says so (it never costs the live picture).
        let written =
            self.archive
                .submit_frame(frame.sequence, rendered.report.into_bytes(), rendered.ppm);
        let mut row = format!(
            "frame\t{}\t{}\tframe-{:04}.txt\t{}\tframe-{:04}.ppm\t{}",
            frame.sequence,
            frame.surveillance.time_ns,
            frame.sequence,
            oa_sha256::to_hex(&report_hash),
            frame.sequence,
            oa_sha256::to_hex(&ppm_hash)
        );
        if !written {
            row.push_str("\tfile_not_written");
        }
        row.push('\n');
        self.frames.push(frame.sequence, row)?;
        self.tell_archive()?;
        Ok(())
    }

    /// The reference display's report of the frame just drawn, taken through the one entry point
    /// and written to the input log first. `began` is when the step was taken: what the display took
    /// to put the frame on the screen is the time since. A report the engine refuses is counted
    /// there and is not an error of the session.
    fn report_display(&mut self, began: Instant) -> Result<(), String> {
        let latency = i64::try_from(began.elapsed().as_nanos()).unwrap_or(i64::MAX);
        let latency = self.report_latency_ns.unwrap_or(latency);
        let position = self.actor.unwrap_or(0);
        let mut bytes = std::mem::take(&mut self.report_buf);
        bytes.clear();
        let answers =
            match crate::runtime::regional_display_report(&mut self.runtime, position, latency) {
                Ok((made, answers)) => {
                    bytes.extend_from_slice(made);
                    answers
                }
                Err(reason) => {
                    self.report_buf = bytes;
                    return Err(reason);
                }
            };
        let input = LogInput::DisplayReport { answers, bytes };
        let sent = self.input(&input);
        if let LogInput::DisplayReport { bytes, .. } = input {
            self.report_buf = bytes;
        }
        sent.map(|_| ())
    }

    /// A controller tool entry. Tools are aids: no flight, alert or queue is touched, and a refusal
    /// is journaled and shown with its reason.
    fn ctl(&mut self, command: CtlCommand, ordinal: u64, stamp: ClockStamp) -> Result<(), String> {
        self.reserve_presentation_update()?;
        match self.control_later(&LogInput::CtlApply(command))? {
            Ok(digest) => {
                self.journal_row_with(
                    digest,
                    |hex| format!("CTL\t{ordinal}\t{command:?}\t{hex}\n"),
                    Self::journal_push,
                )?;
                let off_scope = crate::runtime::regional_ctl_off_scope(&self.runtime, command);
                self.update_overlay(&ctl_row_text(command, off_scope), ordinal, stamp)
            }
            Err(reason) => self.refusal(ordinal, &reason),
        }
    }

    /// A conflict-alert suppression (`other` is the second flight) or its removal (`id`) for the
    /// selected flight's pair, taken as the actor unit. The reason is audited with the command; a
    /// refusal says why on the console row.
    fn ca_control(
        &mut self,
        other: Option<u32>,
        id: u32,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        use crate::alert_control::{
            AlertControlCommand, AlertControlKind, AlertControlRequest, CA_SUPPRESS_NS,
        };
        let Some(frame) = &self.current_frame else {
            return self.refusal(
                ordinal,
                "CA control requires a completed current frame; enter NEXT",
            );
        };
        let Some(unit) = self.actor else {
            return self.refusal(
                ordinal,
                "CA control requires an ACTOR; enter ACTOR 1 or ACTOR 2",
            );
        };
        let time_ns =
            u64::try_from(frame.surveillance.time_ns).map_err(|_| "negative frame time")?;
        let view_sequence = u32::try_from(frame.sequence).map_err(|_| "view sequence overflow")?;
        let (request, text) = if let Some(other) = other {
            let Some(selected) = self.selected else {
                return self.refusal(
                    ordinal,
                    "CA_SUPPRESS requires a selected flight; SELECT one",
                );
            };
            let first = selected.identity.aircraft_address;
            // A mode C intruder alert names an aircraft with no flight, so the second address is
            // not one of the bound flights; the pair is then held to the ownership rule below.
            if crate::runtime::regional_pair_is_mci(&self.runtime, first, other) {
                if !position_holds_a_flight(frame, unit, [first, other]) {
                    return self.refusal(
                        ordinal,
                        "CA_SUPPRESS: neither aircraft of the intruder alert is a flight this position owns; coordinate with its owner",
                    );
                }
            } else if selected_target(&frame.controller_views, other, view_sequence).is_err() {
                return self.refusal(ordinal, "CA_SUPPRESS: unknown flight; check the id");
            }
            (
                AlertControlRequest::PairSuppress {
                    addr_a: first,
                    addr_b: other,
                    duration_ns: CA_SUPPRESS_NS,
                },
                format!("CA_SUPPRESS {first:08X} {other:08X}"),
            )
        } else {
            (
                AlertControlRequest::Remove {
                    kind: AlertControlKind::Pair,
                    id,
                },
                format!("CA_RESTORE {id}"),
            )
        };
        let command = AlertControlCommand {
            principal: u64::from(unit),
            time_ns,
            reason: "CONTROLLER ENTRY".into(),
            role: None,
            request,
        };
        self.run_ca_command(command, &text, ordinal, stamp)
    }

    /// A group suppression, an area or terrain inhibit, or the removal of a control, by the
    /// principal and role the command names. A refusal changes nothing and says why on the row.
    fn ca_control_entry(
        &mut self,
        entry: &crate::ca_console::ControlEntry,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let Some(frame) = &self.current_frame else {
            return self.refusal(
                ordinal,
                "CA control requires a completed current frame; enter NEXT",
            );
        };
        let time_ns =
            u64::try_from(frame.surveillance.time_ns).map_err(|_| "negative frame time")?;
        let command = crate::alert_control::AlertControlCommand {
            principal: entry.principal,
            time_ns,
            reason: entry.reason_text(),
            role: Some(entry.role),
            request: entry.request(),
        };
        self.run_ca_command(command, &entry.label(), ordinal, stamp)
    }

    /// The selected aircraft, as the position `unit` selected it: `None` with no selection, and
    /// an error for a selection another position made.
    fn emergency_selection(&self, unit: u32) -> Result<Option<u32>, &'static str> {
        let Some(address) = self.selected.map(|s| s.view.address).or(self.pointed) else {
            return Ok(None);
        };
        if self.selected_by.is_some_and(|by| by != unit) {
            return Err(
                "EMERGENCY refused: the selection was made by another position; SELECT the aircraft again",
            );
        }
        Ok(Some(address))
    }

    /// A page of every emergency held, on the console row.
    fn emergency_list(&mut self, page: u32, ordinal: u64, stamp: ClockStamp) -> Result<(), String> {
        let line = crate::runtime::regional_emergency_page(&self.runtime, page);
        operator_journal_push(
            &mut self.journal,
            format!(
                "EMERGENCY_LIST\t{ordinal}\t{}\t{}\t{line}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.update_overlay(&line, ordinal, stamp)
    }

    /// An entry on the marked emergencies, by the actor's position (OA-CA-095). The mark is one
    /// entry: the selected aircraft, or the key of a track.
    fn emergency_entry(
        &mut self,
        entry: crate::emergency_console::EmergencyEntry,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        use crate::alert_control::{AlertControlCommand, AlertControlRequest};
        use crate::emergency_console::EmergencyEntry;
        let Some(frame) = &self.current_frame else {
            return self.refusal(
                ordinal,
                "an emergency entry requires a completed current frame; enter NEXT",
            );
        };
        let time_ns =
            u64::try_from(frame.surveillance.time_ns).map_err(|_| "negative frame time")?;
        if let EmergencyEntry::List { page } = entry {
            return self.emergency_list(page, ordinal, stamp);
        }
        let Some(unit) = self.actor else {
            return self.refusal(
                ordinal,
                "an emergency entry requires an ACTOR; enter ACTOR 1 or ACTOR 2",
            );
        };
        let selection = self.emergency_selection(unit);
        let mut reason = "CONTROLLER ENTRY".to_owned();
        let mut text = entry.verb().to_owned();
        let needs_selection = |selection: Result<Option<u32>, &'static str>| {
            selection.and_then(|address| {
                address.ok_or(
                    "EMERGENCY requires a selected aircraft or the key of a track; SELECT one",
                )
            })
        };
        let request = match entry {
            EmergencyEntry::Flight { callsign, plan } => {
                let name = crate::emergency_marks::name_text;
                text = format!("{text} {}", name(&callsign));
                if !name(&plan).is_empty() {
                    text = format!("{text} {}", name(&plan));
                }
                AlertControlRequest::EmergencyFlight { callsign, plan }
            }
            EmergencyEntry::Mark { key } => {
                // A word that is a key and also a live callsign says neither.
                if let Some(word) = key
                    .and_then(|k| crate::runtime::regional_callsign_of_key_word(&self.runtime, k))
                {
                    let refused = format!(
                        "EMERGENCY refused: {word} is also a callsign; SELECT the aircraft, or EMERGENCY_FLIGHT {word}"
                    );
                    return self.refusal(ordinal, &refused);
                }
                let key = match key.map_or_else(|| needs_selection(selection), Ok) {
                    Ok(key) => key,
                    Err(refused) => return self.refusal(ordinal, refused),
                };
                AlertControlRequest::EmergencyMark { key }
            }
            EmergencyEntry::Move { id } => {
                text = format!("{text} {id}");
                let key = match needs_selection(selection) {
                    Ok(key) => key,
                    Err(refused) => return self.refusal(ordinal, refused),
                };
                AlertControlRequest::EmergencyMove { id, key }
            }
            EmergencyEntry::End {
                id,
                reason: words,
                reason_len,
            } => {
                text = format!("{text} {id}");
                let used = words.get(..usize::from(reason_len)).unwrap_or(&[]);
                reason = String::from_utf8_lossy(used).into_owned();
                // A selection another position made is not this one's.
                let selected = selection.ok().flatten();
                let on_selected = selected.is_some()
                    && crate::runtime::regional_emergency_on(&self.runtime, id) == selected;
                let named = (!on_selected).then(|| first_name(&reason));
                AlertControlRequest::EmergencyEnd {
                    id,
                    selected,
                    named,
                }
            }
            EmergencyEntry::State { id, detail } => {
                text = format!("{text} {id}");
                AlertControlRequest::EmergencyDetail { id, detail }
            }
            EmergencyEntry::Clear { id, field } => {
                text = format!("{text} {id}");
                AlertControlRequest::EmergencyClear { id, field }
            }
            EmergencyEntry::Checked { ids } => {
                let ids: Vec<u32> = ids.iter().copied().take_while(|id| *id != 0).collect();
                for id in &ids {
                    text = format!("{text} {id}");
                }
                AlertControlRequest::EmergencyChecked { ids }
            }
            EmergencyEntry::Passed { id, callsign } => {
                text = format!("{text} {id}");
                let named = crate::emergency_marks::name_text(&callsign);
                if !named.is_empty() {
                    text = format!("{text} {named}");
                }
                AlertControlRequest::EmergencyPassed { id, callsign }
            }
            EmergencyEntry::List { .. } => return Ok(()),
        };
        let command = AlertControlCommand {
            principal: u64::from(unit),
            time_ns,
            reason,
            role: None,
            request,
        };
        self.run_ca_command(command, &text, ordinal, stamp)
    }

    /// Takes `command` on the session's chain, journals the outcome and shows it on the row.
    fn run_ca_command(
        &mut self,
        command: crate::alert_control::AlertControlCommand,
        text: &str,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let emergency = command.request.of_emergency_mark();
        // An ended emergency is gone after its command: its aircraft is named before it.
        let named = command.request.emergency_id();
        let before =
            named.and_then(|id| crate::runtime::regional_emergency_name(&self.runtime, id));
        let names = named.zip(before.as_deref()).map(|(id, name)| {
            crate::runtime::regional_emergency_words(&self.runtime, id, Some(name))
        });
        let by_name = matches!(
            command.request,
            crate::alert_control::AlertControlRequest::EmergencyFlight { .. }
        );
        let last = crate::runtime::regional_last_emergency(&self.runtime);
        let applied = self.input(&LogInput::AlertControl(command))?;
        let line = match applied.outcome {
            Outcome::AlertControl(outcome) => match *outcome {
                Ok(receipt) => {
                    // An accepted emergency entry names its aircraft.
                    let what = if emergency {
                        let words = crate::runtime::regional_emergency_words(
                            &self.runtime,
                            receipt.id,
                            before.as_deref(),
                        );
                        // A plan added to a mark already held is no mark of another pilot.
                        if by_name && receipt.id <= last {
                            format!("{words} {}", "PLAN ADDED, NO NEW MARK")
                        } else {
                            words
                        }
                    } else {
                        receipt.id.to_string()
                    };
                    match receipt.audit_sequence {
                        crate::alert_control::AUDIT_QUEUED => {
                            format!("{text} ACCEPTED {what} RECORDING")
                        }
                        crate::alert_control::AUDIT_NOT_RECORDED => {
                            format!("{text} ACCEPTED {what} NOT RECORDED; REPORT TO TECHNICIAN")
                        }
                        sequence => format!("{text} ACCEPTED {what} AUDIT {sequence}"),
                    }
                }
                Err(refusal) => match names {
                    Some(names) => format!("{text} REFUSED {names}: {}", refusal.reason),
                    None => format!("{text} REFUSED: {}", refusal.reason),
                },
            },
            // The command waits for its record: the row says so until the loop settles it.
            Outcome::EntryWaiting(ticket) => {
                let line = self.waiting_row(ticket, ordinal, "CA_CONTROL", text);
                if let Some(waiting) = self
                    .waiting_controls
                    .last_mut()
                    .filter(|waiting| waiting.ticket == ticket)
                {
                    waiting.names = names;
                }
                line
            }
            _ => {
                return Err(format!(
                    "unexpected evidence {}; REPORT TO TECHNICIAN",
                    applied.evidence.line()
                ));
            }
        };
        operator_journal_push(
            &mut self.journal,
            format!(
                "CA_CONTROL\t{ordinal}\t{}\t{}\t{line}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.update_overlay(&line, ordinal, stamp)
    }

    /// The full key of the selected flight, only while the selection is still the one bound
    /// identity at its address in the current view. Never guessed: no selection, a stale one and
    /// an ambiguous address each refuse with their reason.
    fn selected_flight_key(&self) -> Result<oa_flight::FlightKey, String> {
        let frame = self
            .current_frame
            .as_ref()
            .ok_or("HOLD requires a completed current frame; enter NEXT")?;
        let selected = self
            .selected
            .ok_or("HOLD requires a selected flight; SELECT one")?;
        let view_sequence = u32::try_from(frame.sequence).map_err(|_| "view sequence overflow")?;
        let current = selected_target(
            &frame.controller_views,
            selected.view.address,
            view_sequence,
        )
        .map_err(|reason| format!("HOLD selection is not current: {reason}"))?;
        if current.identity != selected.identity {
            return Err(
                "HOLD selection is not the flight now at that address; SELECT the flight again"
                    .into(),
            );
        }
        Ok(oa_flight::key_gufi(u128::from_be_bytes(
            current.identity.gufi,
        )))
    }

    /// A hold command. An entry or change acts on the selected flight as the actor unit, is dated
    /// by the session clock of the current frame, and is audited with the log's record of it; a
    /// refusal says why on the console row. A time of day is the next such time after that clock.
    fn hold(
        &mut self,
        action: crate::hold_console::HoldAction,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        use crate::hold_console::HoldAction;
        let Some(frame) = &self.current_frame else {
            return self.refusal(
                ordinal,
                "HOLD requires a completed current frame; enter NEXT",
            );
        };
        let now_ns = frame.surveillance.time_ns;
        match action {
            HoldAction::List => return self.hold_list(now_ns, ordinal, stamp),
            HoldAction::Stack(fix) => return self.hold_stack(&fix, ordinal, stamp),
            _ => {}
        }
        let Some(unit) = self.actor else {
            return self.refusal(ordinal, "HOLD requires an ACTOR; enter ACTOR 1 or ACTOR 2");
        };
        let key = match self.selected_flight_key() {
            Ok(key) => key,
            Err(reason) => return self.refusal(ordinal, &reason),
        };
        let command = match self.hold_command(action, key, u64::from(unit), now_ns) {
            Ok(command) => command,
            Err(reason) => return self.refusal(ordinal, &reason),
        };
        let text = hold_label(&command.request);
        let applied = self.input(&LogInput::Hold(command))?;
        let line = match applied.outcome {
            Outcome::Hold(outcome) => match *outcome {
                Ok(receipt) => format!(
                    "{text} ACCEPTED V{} AUDIT {}",
                    receipt.version, receipt.audit_sequence
                ),
                Err(refusal) => format!("{text} REFUSED: {}", refusal.reason),
            },
            Outcome::EntryWaiting(ticket) => self.waiting_row(ticket, ordinal, "HOLD", &text),
            _ => {
                return Err(format!(
                    "unexpected evidence {}; REPORT TO TECHNICIAN",
                    applied.evidence.line()
                ));
            }
        };
        operator_journal_push(
            &mut self.journal,
            format!(
                "HOLD\t{ordinal}\t{}\t{}\t{line}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.update_overlay(&line, ordinal, stamp)
    }

    /// The command for `action`: the version named is the one the table has now, and a time of
    /// day is resolved against the session clock `now_ns`.
    fn hold_command(
        &self,
        action: crate::hold_console::HoldAction,
        flight: oa_flight::FlightKey,
        principal: u64,
        now_ns: i64,
    ) -> Result<crate::holds::HoldCommand, String> {
        use crate::hold_console::{ConsoleFields, HhMm, HoldAction};
        use crate::holds::{next_time_of_day, HoldCommand, HoldFields, HoldRequest};
        let at = |time: HhMm| {
            next_time_of_day(now_ns, time.hour, time.minute)
                .ok_or_else(|| "the time of day does not exist".to_owned())
        };
        let fields = |f: ConsoleFields| -> Result<HoldFields, String> {
            Ok(HoldFields {
                fix: f.fix,
                course_deg: f.course_deg,
                turn: f.turn,
                leg: f.leg,
                altitude_ft: f.altitude_ft,
                efc: match f.efc {
                    Some(time) => oa_hold::Efc::At(at(time)?),
                    None => oa_hold::Efc::NotStated,
                },
            })
        };
        let version = crate::runtime::regional_hold_version(&self.runtime, &flight);
        let request = match action {
            HoldAction::Enter(f) => HoldRequest::Enter {
                flight,
                fields: fields(f)?,
            },
            HoldAction::Amend(f) => HoldRequest::Amend {
                flight,
                version,
                fields: fields(f)?,
            },
            HoldAction::Efc(time) => HoldRequest::ReviseEfc {
                flight,
                version,
                efc_ns: at(time)?,
            },
            HoldAction::NoEfc => HoldRequest::WithdrawEfc { flight, version },
            HoldAction::Cancel => HoldRequest::Cancel { flight, version },
            HoldAction::List | HoldAction::Stack(_) => {
                return Err("a list is not an entry; REPORT TO TECHNICIAN".into());
            }
        };
        Ok(HoldCommand {
            principal,
            time_ns: now_ns,
            request,
        })
    }

    /// `HOLDS`: the due list, evaluated once at the session clock. A refusal from the library is
    /// shown as `HOLD LIST NOT SHOWN` with its reason, and the session goes on.
    fn hold_list(&mut self, now_ns: i64, ordinal: u64, stamp: ClockStamp) -> Result<(), String> {
        match crate::runtime::regional_hold_list(&self.runtime, now_ns) {
            Ok(None) => self.refusal(ordinal, crate::holds::NOT_CONFIGURED),
            Ok(Some(list)) => {
                let head = list.row().unwrap_or_else(|| "HOLDS 0".to_owned());
                self.show_hold_lines(&head, &list.lines, "HOLDLIST", ordinal, stamp)
            }
            Err(reason) => self.refusal(
                ordinal,
                &format!("HOLD LIST NOT SHOWN: {}", with_next_action(&reason)),
            ),
        }
    }

    /// `HOLDS FIX=name`: the stack at one fix.
    fn hold_stack(
        &mut self,
        fix: &oa_hold::FixId,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        match crate::runtime::regional_hold_stack(&self.runtime, fix) {
            Ok(lines) => {
                let head = format!("HOLDS {} {}", crate::holds::fix_text(fix), lines.len());
                self.show_hold_lines(&head, &lines, "HOLDSTACK", ordinal, stamp)
            }
            Err(reason) => self.refusal(
                ordinal,
                &format!("HOLD LIST NOT SHOWN: {}", with_next_action(&reason)),
            ),
        }
    }

    /// Journals every line in full and shows the head and as many lines as the console row holds;
    /// the rest are counted on the row.
    fn show_hold_lines(
        &mut self,
        head: &str,
        lines: &[String],
        tag: &str,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        for line in lines {
            operator_journal_push(&mut self.journal, format!("{tag}\t{ordinal}\t{line}\n"))?;
        }
        let mut shown = head.to_owned();
        let mut hidden = 0usize;
        for line in lines {
            // Leave room for the count of the lines left out.
            if hidden == 0 && shown.len() + 3 + line.len() + 10 <= MAX_ACTION_BYTES {
                shown.push_str(" | ");
                shown.push_str(line);
            } else {
                hidden += 1;
            }
        }
        if hidden > 0 {
            shown.push_str(&format!(" | +{hidden} MORE"));
        }
        self.update_overlay(&shown, ordinal, stamp)
    }

    /// Whether `ACTOR unit` is refused: the run has controllers and none is signed in there.
    fn signin_blocks_actor(&self, unit: u32) -> bool {
        self.signin.is_some()
            && crate::runtime::regional_signin_holder(&self.runtime, unit).is_none()
    }

    /// Logs the digest of the controller registry once at the start, so a replay given another
    /// file is refused by name at the first record. Nothing without a registry: no byte is logged.
    fn log_signin_config(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_signin_config_sha256(&self.runtime) else {
            return Ok(());
        };
        let command = crate::signin::SignInCommand {
            principal: 0,
            time_ns: 0,
            request: crate::signin::SignInRequest::Config { sha256 },
        };
        match self.input(&LogInput::SignIn(command))?.outcome {
            Outcome::SignIn(outcome) => outcome.map(|_| ()).map_err(|refusal| refusal.reason),
            _ => {
                Err("unexpected evidence for the controller registry; REPORT TO TECHNICIAN".into())
            }
        }
    }

    /// A sign-in, sign-out or relief. It is dated by the session clock of the current frame and
    /// audited with the log's record of it. A controller's saved preferences go in with the
    /// command, so the log carries what the scope was given; the outgoing controller's are
    /// written to the file once the record is taken, and never over a file that could not be read.
    fn signin_action(
        &mut self,
        action: crate::signin::SignInAction,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        use crate::signin::{SignInAction, SignInCommand, SignInRequest};
        if let SignInAction::ReliefBrief { unit, page } = action {
            if self.signin.is_none() {
                return self.refusal(ordinal, crate::signin::NOT_CONFIGURED);
            }
            return self.relief_page(unit, page, ordinal, stamp);
        }
        let Some(frame) = &self.current_frame else {
            return self.refusal(
                ordinal,
                "SIGNIN requires a completed current frame; enter NEXT",
            );
        };
        let now_ns = frame.surveillance.time_ns;
        let Some(console) = self.signin.as_ref() else {
            return self.refusal(ordinal, crate::signin::NOT_CONFIGURED);
        };
        let saved_of = |name: &crate::signin::ControllerName| {
            console.file.as_ref().ok().and_then(|file| file.get(name))
        };
        let mut offered: Option<crate::relief_brief::ReliefBrief> = None;
        let mut not_built: Option<String> = None;
        let (kind, unit, request) = match action {
            SignInAction::SignIn { unit, controller } => (
                "SIGNIN",
                unit,
                SignInRequest::SignIn {
                    controller,
                    restore: saved_of(&controller),
                },
            ),
            SignInAction::SignOut { unit } => ("SIGNOUT", unit, SignInRequest::SignOut),
            SignInAction::Relief { unit, controller } => {
                let (request, brief, why) =
                    self.relief_offer(unit, controller, &frame.surveillance);
                (offered, not_built) = (brief, why);
                ("RELIEF", unit, request)
            }
            SignInAction::ReliefAccept { unit, controller } => (
                "ACCEPT RELIEF",
                unit,
                SignInRequest::ReliefAccept {
                    incoming: controller,
                    restore: saved_of(&controller),
                },
            ),
            SignInAction::ReliefCancel { unit } => {
                ("CANCEL RELIEF", unit, SignInRequest::ReliefCancel)
            }
            // Read above, before the console and the frame are borrowed.
            SignInAction::ReliefBrief { .. } => return Ok(()),
        };
        let unreadable = console.file.as_ref().err().cloned();
        let command = SignInCommand {
            principal: u64::from(unit),
            time_ns: now_ns,
            request,
        };
        let applied = self.input(&LogInput::SignIn(command))?;
        let context = SigninContext {
            kind,
            unit,
            offered,
            unreadable,
            not_built,
        };
        let outcome = match applied.outcome {
            Outcome::SignIn(outcome) => *outcome,
            // The command waits for its record: the row says so until the loop settles it, and
            // the console does the rest when the result is known.
            Outcome::EntryWaiting(ticket) => {
                let label = format!("{kind} UNIT {unit}");
                let line = self.waiting_row(ticket, ordinal, "SIGNIN", &label);
                if let Some(waiting) = self.waiting_controls.last_mut() {
                    if waiting.ticket == ticket {
                        waiting.signin = Some(Box::new(context));
                    }
                }
                return self.update_overlay(&line, ordinal, stamp);
            }
            _ => {
                let line = format!("{kind} REFUSED: unexpected evidence");
                return self.update_overlay(&line, ordinal, stamp);
            }
        };
        self.finish_signin(context, outcome, ordinal, stamp)
    }

    /// Shows what a sign-in, sign-out or relief came to and does what the console does beside the
    /// row: clears the actor of a sign-out, saves the outgoing controller's preferences, says when
    /// the incoming controller's could not be restored, and keeps the briefing of an offer.
    fn finish_signin(
        &mut self,
        context: SigninContext,
        outcome: Result<crate::signin::SignInReceipt, crate::signin::SignInRefusal>,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let SigninContext {
            kind,
            unit,
            offered,
            unreadable,
            not_built,
        } = context;
        if let (Ok(receipt), Some(brief)) = (&outcome, offered) {
            return self.show_relief_offer(unit, receipt, brief, ordinal, stamp);
        }
        let line = match outcome {
            Ok(receipt) => {
                let mut line = if kind == "CANCEL RELIEF" {
                    crate::signin::cancel_row(unit, &receipt, crate::signin::AUDIT_WORD)
                } else {
                    crate::signin::receipt_line(unit, kind, &receipt)
                };
                // A sign-out takes effect at once and its record may not be on the chain yet.
                line = sequence_words(line, receipt.audit_sequence);
                if kind == "SIGNOUT" && self.actor == Some(unit) {
                    self.actor = None;
                }
                if let (Some(outgoing), Some(saved)) = (receipt.outgoing, receipt.saved) {
                    if let Some(note) = self.save_preferences(outgoing, saved) {
                        line.push_str(" | ");
                        line.push_str(&note);
                    }
                }
                if let (Some(reason), true) = (unreadable, receipt.incoming.is_some()) {
                    line.push_str(" | PREFERENCES NOT RESTORED: ");
                    line.push_str(&reason);
                }
                line
            }
            Err(refusal) => match not_built {
                Some(why) if refusal.reason == crate::signin::BRIEF_NOT_BUILT => {
                    format!("{kind} REFUSED: {why}")
                }
                _ => format!("{kind} REFUSED: {}", refusal.reason),
            },
        };
        operator_journal_push(
            &mut self.journal,
            format!(
                "SIGNIN\t{ordinal}\t{}\t{}\t{line}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.update_overlay(&line, ordinal, stamp)
    }

    /// The offer request for a relief, with the briefing built from the session and the frame it
    /// is as of (its digest goes in the record). One that cannot be built is still offered, without
    /// a briefing, so the refusal is a controller-entry record and an input record like every other
    /// (the position may be empty, or the frame behind the session); the reason is returned.
    fn relief_offer(
        &self,
        unit: u32,
        incoming: crate::signin::ControllerName,
        frame: &crate::surveillance::SurveillanceFrame,
    ) -> (
        crate::signin::SignInRequest,
        Option<crate::relief_brief::ReliefBrief>,
        Option<String>,
    ) {
        let facts = crate::runtime::regional_relief_facts(&self.runtime, unit, incoming, frame);
        let (brief_sha256, brief, why) = match facts {
            Ok(facts) => {
                let brief = crate::relief_brief::build(&facts);
                (brief.sha256, Some(brief), None)
            }
            Err(reason) => (crate::signin::NO_BRIEFING, None, Some(reason)),
        };
        let request = crate::signin::SignInRequest::ReliefOffer {
            incoming,
            brief_sha256,
        };
        (request, brief, why)
    }

    /// The row of a taken offer. The console row is one row: it names the offer and says how to read
    /// the briefing, a page at a time (`BRIEF`). Every line is journaled in full, and the pages are
    /// kept, cut once here, so they do not move while the offer is read.
    fn show_relief_offer(
        &mut self,
        unit: u32,
        receipt: &crate::signin::SignInReceipt,
        brief: crate::relief_brief::ReliefBrief,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let pages = relief_pages(&brief.lines);
        let head =
            crate::signin::relief_offer_row(unit, receipt, pages.len(), crate::signin::AUDIT_WORD);
        operator_journal_push(
            &mut self.journal,
            format!(
                "SIGNIN\t{ordinal}\t{}\t{}\t{head}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        for line in &brief.lines {
            operator_journal_push(
                &mut self.journal,
                format!("RELIEFBRIEF\t{ordinal}\t{line}\n"),
            )?;
        }
        if let Some(held) = unit
            .checked_sub(1)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| self.relief_pages.get_mut(at))
        {
            *held = pages;
        }
        self.update_overlay(&head, ordinal, stamp)
    }

    /// `BRIEF unit page`: one page of the briefing of the offer open at the position, at the
    /// session clock of the current frame. A read; nothing is logged beyond the console row.
    fn relief_page(
        &mut self,
        unit: u32,
        page: usize,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let Some(frame) = &self.current_frame else {
            return self.refusal(
                ordinal,
                "BRIEF requires a completed current frame; enter NEXT",
            );
        };
        let now_ns = frame.surveillance.time_ns;
        if crate::runtime::regional_relief_open(&self.runtime, unit, now_ns).is_none() {
            return self.refusal(ordinal, &crate::signin::brief_none_offered(unit));
        }
        let pages = unit
            .checked_sub(1)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| self.relief_pages.get(at))
            .cloned()
            .unwrap_or_default();
        match page.checked_sub(1).and_then(|at| pages.get(at)) {
            Some(text) => self.update_overlay(text, ordinal, stamp),
            None => self.refusal(
                ordinal,
                &crate::signin::brief_page_missing(unit, pages.len()),
            ),
        }
    }

    /// A range, centre or viewing profile change, taken by the position the console acts for and
    /// dated by the session clock of the current frame. It takes effect at the next cutoff.
    fn view_action(
        &mut self,
        action: crate::liveview::ViewAction,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        use crate::liveview::ViewCommand;
        let kind = action.kind;
        let Some(unit) = self.actor else {
            return self.refusal(
                ordinal,
                &format!("{kind} requires an ACTOR; enter ACTOR 1 or ACTOR 2"),
            );
        };
        let Some(frame) = &self.current_frame else {
            return self.refusal(
                ordinal,
                &format!("{kind} requires a completed current frame; enter NEXT"),
            );
        };
        let command = ViewCommand {
            principal: u64::from(unit),
            time_ns: frame.surveillance.time_ns,
            request: action.request,
        };
        let applied = self.input(&LogInput::View(command))?;
        let line = match applied.outcome {
            Outcome::View(outcome) => match *outcome {
                Ok(receipt) => crate::liveview::receipt_line(unit, kind, &receipt),
                Err(refusal) => format!("{kind} REFUSED: {}", refusal.reason),
            },
            // The command waits for its record: the row says so until the loop settles it.
            Outcome::EntryWaiting(ticket) => {
                let label = format!("{kind} UNIT {unit}");
                self.waiting_row(ticket, ordinal, "VIEW", &label)
            }
            _ => {
                let line = format!("{kind} REFUSED: unexpected evidence");
                return self.update_overlay(&line, ordinal, stamp);
            }
        };
        operator_journal_push(
            &mut self.journal,
            format!(
                "VIEW\t{ordinal}\t{}\t{}\t{line}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.update_overlay(&line, ordinal, stamp)
    }

    /// A special use area set active or inactive, taken by the position the console acts for and
    /// dated by the session clock of the current frame. It shows from the next frame.
    fn sua_action(
        &mut self,
        action: crate::sua::SuaAction,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let Some(unit) = self.actor else {
            return self.refusal(ordinal, "SUA requires an ACTOR; enter ACTOR 1 or ACTOR 2");
        };
        let Some(frame) = &self.current_frame else {
            return self.refusal(
                ordinal,
                "SUA requires a completed current frame; enter NEXT",
            );
        };
        let command = crate::sua::SuaCommand {
            principal: u64::from(unit),
            time_ns: frame.surveillance.time_ns,
            request: action.request,
        };
        let applied = self.input(&LogInput::Sua(command))?;
        let line = match applied.outcome {
            Outcome::Sua(outcome) => match *outcome {
                Ok(receipt) => crate::sua::receipt_line(unit, &receipt),
                Err(refusal) => format!("SUA REFUSED: {}", refusal.reason),
            },
            // The command waits for its record: the row says so until the loop settles it.
            Outcome::EntryWaiting(ticket) => {
                let label = format!(
                    "SUA UNIT {unit} {} {}",
                    crate::sua::id_text(&command.request.id),
                    command.request.status.word()
                );
                self.waiting_row(ticket, ordinal, "SUA", &label)
            }
            _ => {
                let line = "SUA REFUSED: unexpected evidence".to_owned();
                return self.update_overlay(&line, ordinal, stamp);
            }
        };
        operator_journal_push(
            &mut self.journal,
            format!(
                "SUA\t{ordinal}\t{}\t{}\t{line}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.update_overlay(&line, ordinal, stamp)
    }

    /// The aircraft and flight a track entry acts on: the selection, which must still be the flight
    /// now at that address on the current frame. The refusal says what to enter.
    fn selected_aircraft(&self) -> Result<(u32, u128), String> {
        let frame = self.current_frame.as_ref().ok_or(TRACK_NO_FRAME)?;
        let selected = self.selected.ok_or(TRACK_NO_SELECTION)?;
        let view_sequence = u32::try_from(frame.sequence).map_err(|_| "view sequence overflow")?;
        let current = selected_target(
            &frame.controller_views,
            selected.view.address,
            view_sequence,
        )
        .map_err(|reason| format!("{TRACK_SELECTION_STALE}: {reason}"))?;
        if current.identity != selected.identity {
            return Err(TRACK_SELECTION_MOVED.into());
        }
        Ok((
            selected.view.address,
            u128::from_be_bytes(current.identity.gufi),
        ))
    }

    /// A track entry, a departure release or an auto-acquisition area entry. It acts on the
    /// selected flight's aircraft as the actor unit, is dated by the session clock of the current
    /// frame and is audited before it takes effect; a refusal says why on the console row.
    fn track_action(
        &mut self,
        action: crate::track_control::TrackAction,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let Some(unit) = self.actor else {
            return self.refusal(ordinal, TRACK_NO_ACTOR);
        };
        let Some(time_ns) = self
            .current_frame
            .as_ref()
            .map(|frame| frame.surveillance.time_ns)
        else {
            return self.refusal(ordinal, TRACK_NO_FRAME);
        };
        let (address, gufi) = if action.op.names_aircraft() {
            match self.selected_aircraft() {
                Ok(found) => found,
                Err(reason) => return self.refusal(ordinal, &reason),
            }
        } else {
            (0, 0)
        };
        let command = crate::track_control::TrackCommand {
            principal: u64::from(unit),
            time_ns,
            op: action.op,
            address,
            gufi,
        };
        let applied = self.input(&LogInput::Track(command))?;
        let outcome = match applied.outcome {
            Outcome::Track(outcome) => outcome,
            // The command waits for its record: the row says so until the loop settles it.
            Outcome::EntryWaiting(ticket) => {
                let label = crate::track_control::row_label(unit, &command);
                let line = self.waiting_row(ticket, ordinal, "TRACK", &label);
                return self.update_overlay(&line, ordinal, stamp);
            }
            _ => return self.refusal(ordinal, "TRACK REFUSED: unexpected evidence"),
        };
        let line = match *outcome {
            Ok(receipt) => {
                let line = crate::track_control::receipt_line(unit, &receipt);
                sequence_words(line, receipt.audit_sequence)
            }
            Err(refusal) => return self.refusal(ordinal, &refusal.reason),
        };
        operator_journal_push(
            &mut self.journal,
            format!(
                "TRACK\t{ordinal}\t{}\t{}\t{line}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.update_overlay(&line, ordinal, stamp)
    }

    /// Keeps `saved` as `name`'s preferences, in the file when the run has one. The reason it
    /// could not, when it could not; a file that was unreadable at the start is never rewritten.
    fn save_preferences(
        &mut self,
        name: crate::signin::ControllerName,
        saved: crate::signin::Preferences,
    ) -> Option<String> {
        let console = self.signin.as_mut()?;
        let file = match console.file.as_mut() {
            Ok(file) => file,
            Err(reason) => {
                return Some(format!("PREFERENCES NOT SAVED: file unreadable: {reason}"))
            }
        };
        file.set(name, saved);
        let path = console.path.clone()?;
        let text = file.to_text();
        // Handed to the archive writer after the sign-out took effect; a write it cannot finish
        // is told when it fails (see [`Self::tell_archive`]) and at the close.
        (!self.archive.submit_preferences(path, text)).then(|| {
            "PREFERENCES NOT SAVED: the archive writer could not take the write".to_owned()
        })
    }

    /// Tells a session that has sectors which position this console is: the position named as the
    /// actor unit. A unit that is no position in the config, or no local unit, clears the scope
    /// (a scope of none is what is logged, so a replay does the same), the picture goes back to
    /// its unchanged marks, and the console row says why. With no sectors nothing is logged and
    /// nothing changes. Never an error: a failure of the input is a note on the row.
    fn sector_scope(&mut self, unit: u32) -> String {
        let local = usize::try_from(unit)
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|at| crate::commands::UNITS.get(at))
            .copied();
        let position = match (
            local,
            local.and_then(|p| crate::runtime::regional_sector_position_known(&self.runtime, &p)),
        ) {
            (_, None) => return String::new(),
            (Some(position), Some(true)) => Some(position),
            (None, Some(_)) => {
                self.log_scope(unit, None);
                return " | NOT A SECTOR POSITION: the ACTOR is not a local unit".into();
            }
            (Some(position), Some(false)) => {
                self.log_scope(unit, None);
                return format!(
                    " | NOT A SECTOR POSITION: {} is not a position in the sector config; use a position the config names",
                    crate::sectors::name_text(&position)
                );
            }
        };
        self.log_scope(unit, position)
            .map_or_else(String::new, |reason| format!(" | SCOPE REFUSED: {reason}"))
    }

    /// Logs the digest of the sector config once at the start, so a replay given another file is
    /// refused by name at the first record. Nothing without sectors: no byte is logged.
    fn log_sector_config(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_sector_config_sha256(&self.runtime) else {
            return Ok(());
        };
        let command = crate::sectors::SectorCommand {
            principal: 0,
            time_ns: 0,
            request: crate::sectors::SectorRequest::Config { sha256 },
        };
        match self.input(&LogInput::Sector(command))?.outcome {
            Outcome::Sector(outcome) => outcome.map(|_| ()).map_err(|refusal| refusal.reason),
            _ => Err("unexpected evidence for the sector config; REPORT TO TECHNICIAN".into()),
        }
    }

    /// Logs the digest of the code bank file once at the start, before any flight is seen, so a
    /// replay given another file or none is refused by name. Nothing without a bank: no byte.
    fn log_code_bank(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_code_bank_sha256(&self.runtime) else {
            return Ok(());
        };
        self.strict(&LogInput::CodeBank { sha256 }).map(|_| ())
    }

    /// Logs the digest of the adapted terrain volume file once at the start, so a replay given
    /// other volumes, or none, is refused by name. Nothing without a file: no byte.
    fn log_terrain_volumes(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_terrain_volumes_sha256(&self.runtime) else {
            return Ok(());
        };
        self.strict(&LogInput::TerrainVolumes { sha256 })
            .map(|_| ())
    }

    /// Logs the digest of the special use area file once at the start, so a replay given another
    /// file or none is refused by name. Nothing without a file: no byte.
    fn log_sua_file(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_sua_sha256(&self.runtime) else {
            return Ok(());
        };
        self.strict(&LogInput::SuaFile { sha256 }).map(|_| ())
    }

    /// Turns weather on before the first cutoff and watches its directory (OA-WX-021). Nothing
    /// without the option: no byte.
    fn start_weather(
        &mut self,
        weather: Option<(&Path, crate::weather::WeatherSetup)>,
        wait: bool,
    ) -> Result<(), String> {
        let Some((dir, setup)) = weather else {
            return Ok(());
        };
        self.strict(&LogInput::WeatherSetup(setup))?;
        let store = self.log_path.as_deref().map(crate::weather::store_of);
        self.weather = Some(crate::weather::WeatherWatch::new(
            dir.to_path_buf(),
            store,
            wait,
        ));
        Ok(())
    }

    /// Logs the digest of the auto-acquisition area file once at the start, so a replay given
    /// another file or none is refused by name. Nothing without a file: no byte.
    fn log_acquisition_file(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_acquisition_sha256(&self.runtime) else {
            return Ok(());
        };
        self.strict(&LogInput::AcquisitionFile { sha256 })
            .map(|_| ())
    }

    /// Logs and applies one scope setting; the reason when the session refused it.
    fn log_scope(&mut self, unit: u32, position: Option<[u8; 8]>) -> Option<String> {
        let command = crate::sectors::SectorCommand {
            principal: u64::from(unit),
            time_ns: self
                .current_frame
                .as_ref()
                .map_or(0, |frame| frame.surveillance.time_ns),
            request: crate::sectors::SectorRequest::Scope { position },
        };
        let applied = self.input(&LogInput::Sector(command)).ok()?;
        match applied.outcome {
            Outcome::Sector(outcome) => outcome.err().map(|refusal| refusal.reason),
            _ => Some("unexpected evidence".into()),
        }
    }

    /// A sector command. A move or undo acts as the actor unit, is dated by the session clock of
    /// the current frame and is audited with the log's record of it; a refusal says why on the
    /// console row. The version named is the one the console sees now.
    fn sectors(
        &mut self,
        action: crate::sector_console::SectorAction,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        use crate::sector_console::SectorAction;
        use crate::sectors::{SectorCommand, SectorRequest};
        let Some(frame) = &self.current_frame else {
            return self.refusal(
                ordinal,
                "SECTORS requires a completed current frame; enter NEXT",
            );
        };
        let now_ns = frame.surveillance.time_ns;
        let version = crate::runtime::regional_sector_version(&self.runtime);
        let (text, request) = match action {
            SectorAction::List => return self.sector_list(ordinal, stamp),
            SectorAction::Plan { sectors, to } => {
                let request = SectorRequest::Move {
                    sectors: sectors.as_slice().to_vec(),
                    to,
                    version,
                };
                return self.sector_plan(&request, ordinal, stamp);
            }
            SectorAction::Move { sectors, to } => (
                "SECTORS MOVE",
                SectorRequest::Move {
                    sectors: sectors.as_slice().to_vec(),
                    to,
                    version,
                },
            ),
            SectorAction::Undo => ("SECTORS UNDO", SectorRequest::Undo { version }),
        };
        let Some(unit) = self.actor else {
            return self.refusal(
                ordinal,
                "SECTORS requires an ACTOR; enter ACTOR 1 or ACTOR 2",
            );
        };
        let command = SectorCommand {
            principal: u64::from(unit),
            time_ns: now_ns,
            request,
        };
        let applied = self.input(&LogInput::Sector(command))?;
        let outcome = match applied.outcome {
            Outcome::Sector(outcome) => outcome,
            // The move waits for its record: the row says so until the loop settles it.
            Outcome::EntryWaiting(ticket) => {
                let line = self.waiting_row(ticket, ordinal, "SECTORS", text);
                return self.update_overlay(&line, ordinal, stamp);
            }
            _ => {
                let line = format!("{text} REFUSED: unexpected evidence");
                return self.update_overlay(&line, ordinal, stamp);
            }
        };
        match *outcome {
            Ok(receipt) => {
                let line = format!(
                    "{text} ACCEPTED V{} AUDIT {}",
                    receipt.version, receipt.audit_sequence
                );
                operator_journal_push(
                    &mut self.journal,
                    format!(
                        "SECTORS\t{ordinal}\t{}\t{}\t{line}\n",
                        stamp.wall_ms, stamp.monotonic_ns
                    ),
                )?;
                let lines = receipt.summary.lines();
                self.show_hold_lines(&line, &lines, "SECTORCHANGE", ordinal, stamp)
            }
            Err(refusal) => {
                let line = format!("{text} REFUSED: {}", refusal.reason);
                operator_journal_push(
                    &mut self.journal,
                    format!(
                        "SECTORS\t{ordinal}\t{}\t{}\t{line}\n",
                        stamp.wall_ms, stamp.monotonic_ns
                    ),
                )?;
                self.update_overlay(&line, ordinal, stamp)
            }
        }
    }

    /// `SECTORS`: each sector with its position, and the handoffs needing action.
    fn sector_list(&mut self, ordinal: u64, stamp: ClockStamp) -> Result<(), String> {
        match crate::runtime::regional_sector_list(&self.runtime) {
            Ok((head, lines)) => self.show_hold_lines(&head, &lines, "SECTORLIST", ordinal, stamp),
            Err(reason) => self.refusal(ordinal, &reason),
        }
    }

    /// `SECTORS PLAN MOVE ...`: what the move would do, changing nothing.
    fn sector_plan(
        &mut self,
        request: &crate::sectors::SectorRequest,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        match crate::runtime::regional_sector_plan(&self.runtime, request) {
            Ok(summary) => {
                let lines = summary.lines();
                self.show_hold_lines("SECTORS PLAN", &lines, "SECTORPLAN", ordinal, stamp)
            }
            Err(reason) => self.refusal(ordinal, &format!("SECTORS PLAN REFUSED: {reason}")),
        }
    }

    fn select(&mut self, address: u32, ordinal: u64) -> Result<(), String> {
        let Some(frame) = &self.current_frame else {
            return self.refusal(
                ordinal,
                "SELECT requires a completed current frame; enter NEXT",
            );
        };
        let view_sequence = u32::try_from(frame.sequence).map_err(|_| "view sequence overflow")?;
        let selected = match selected_target(&frame.controller_views, address, view_sequence) {
            Ok(selected) => selected,
            Err(reason) => {
                // An aircraft with no bound flight is selected all the same, for the entries that
                // need only the aircraft (OA-CA-095).
                let mut of_address = frame
                    .controller_views
                    .iter()
                    .filter(|v| v.address == address);
                if let (Some(view), None) = (of_address.next(), of_address.next()) {
                    let generation = view.generation;
                    return self.select_aircraft(address, generation, ordinal);
                }
                // With the picture withheld, a track the tracker holds is still pointed at, for
                // the emergency entries (OA-CA-095).
                if crate::runtime::regional_held_unshown(&self.runtime, address) {
                    return self.point_at_unshown(address, ordinal);
                }
                self.selected = None;
                self.pointed = None;
                self.deselect_runtime("SELECTION_REFUSAL")?;
                self.refusal(ordinal, &reason)?;
                return Ok(());
            }
        };
        self.reserve_presentation_update()?;
        let select = LogInput::Select {
            address,
            generation: selected.view.generation,
            identity: Some(selected.identity),
        };
        match self.control_later(&select)? {
            Ok(digest) => {
                self.selected = Some(selected);
                self.pointed = None;
                self.selected_by = self.actor;
                self.journal_row_with(
                    digest,
                    |hex| {
                        format!(
                            "SELECT\t{ordinal}\t{address:08x}\t{}\t{}\t{}\t{}\t{}\t{hex}\n",
                            selected.view.generation,
                            selected.view_sequence,
                            oa_sha256::to_hex(&selected.identity.gufi),
                            oa_sha256::to_hex(&selected.identity.centre),
                            oa_sha256::to_hex(&selected.identity.plan_id),
                        )
                    },
                    Self::journal_push,
                )?;
                self.update_overlay(
                    &self.select_readout(address),
                    ordinal,
                    clock_stamp(self.wall_start)?,
                )?;
            }
            Err(reason) => {
                self.selected = None;
                self.pointed = None;
                self.refusal(ordinal, &reason)?;
            }
        }
        Ok(())
    }

    /// Selects the aircraft at `address`, which has no bound flight: it is marked on the scope
    /// and no flight entry acts on it.
    fn select_aircraft(
        &mut self,
        address: u32,
        generation: u32,
        ordinal: u64,
    ) -> Result<(), String> {
        self.selected = None;
        self.pointed = None;
        self.reserve_presentation_update()?;
        let select = LogInput::Select {
            address,
            generation,
            identity: None,
        };
        match self.control_later(&select)? {
            Ok(digest) => {
                self.pointed = Some(address);
                self.selected_by = self.actor;
                self.journal_row_with(
                    digest,
                    |hex| format!("SELECT\t{ordinal}\t{address:08x}\t{generation}\t{hex}\n"),
                    Self::journal_push,
                )?;
                self.update_overlay(
                    &format!("SELECT {address:08X} NO FLIGHT"),
                    ordinal,
                    clock_stamp(self.wall_start)?,
                )
            }
            Err(reason) => self.refusal(ordinal, &reason),
        }
    }

    /// Points at the held track of `address` while no picture shows it: the emergency entries
    /// take it and no flight entry acts on it.
    fn point_at_unshown(&mut self, address: u32, ordinal: u64) -> Result<(), String> {
        self.selected = None;
        self.deselect_runtime("SELECTION_WITHHELD")?;
        self.pointed = Some(address);
        self.selected_by = self.actor;
        let stamp = clock_stamp(self.wall_start)?;
        operator_journal_push(
            &mut self.journal,
            format!("SELECT\t{ordinal}\t{address:08x}\tWITHHELD\n"),
        )?;
        self.update_overlay(&format!("SELECT {address:08X} NOT SHOWN"), ordinal, stamp)
    }

    /// The selection's row text: the address, then the flight's beacon code when a bank is loaded
    /// (`CODE nnnn`, or `NO CODE` and why). Without a bank the text is the address alone.
    fn select_readout(&self, address: u32) -> String {
        let text = format!("SELECT {address:08X}");
        let code = self
            .selected_flight_key()
            .ok()
            .and_then(|key| crate::runtime::regional_code_readout(&self.runtime, &key));
        match code {
            Some(code) => format!("{text} {code}"),
            None => text,
        }
    }

    fn queue_intent(
        &mut self,
        intent: Intent,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        // A take changes ownership without the owner's offer: it waits for a second entry.
        if let Intent::TakeHandoff(unit) = intent {
            return self.arm_take(unit, ordinal, stamp);
        }
        self.queue_checked(intent, ordinal, stamp)
    }

    /// The actor and selection an entry needs, or the reason it is not sendable (journaled and
    /// shown on the console row).
    fn sendable(&mut self, ordinal: u64) -> Result<Option<(u32, SelectedTarget)>, String> {
        let Some(actor) = self.actor else {
            self.refusal(ordinal, "NOT SENDABLE: set ACTOR 1 or ACTOR 2 first")?;
            return Ok(None);
        };
        let Some(selected) = self.selected else {
            self.refusal(
                ordinal,
                "NOT SENDABLE: SELECT one bound current flight before commanding",
            )?;
            return Ok(None);
        };
        if self.queue.len() >= MAX_OPERATOR_QUEUE {
            self.refusal(
                ordinal,
                "NOT SENDABLE: local command queue is full (8); enter NEXT to send them",
            )?;
            return Ok(None);
        }
        let current_matches = self.current_frame.as_ref().is_some_and(|frame| {
            frame.sequence == u64::from(selected.view_sequence)
                && frame
                    .controller_views
                    .iter()
                    .filter(|v| v.address == selected.view.address)
                    .count()
                    == 1
                && frame.controller_views.contains(&selected.view)
        });
        if !current_matches {
            self.selected = None;
            self.pointed = None;
            self.clear_runtime_selection("STALE_COMMAND_REFUSAL")?;
            self.refusal(
                ordinal,
                "NOT SENDABLE: selected view is stale; SELECT again",
            )?;
            return Ok(None);
        }
        Ok(Some((actor, selected)))
    }

    /// What the entry will do, from the current flight view; an entry whose preview cannot be
    /// built is refused as not sendable and the reason is shown.
    fn preview(
        &mut self,
        selected: SelectedTarget,
        intent: Intent,
        ordinal: u64,
    ) -> Result<Option<String>, String> {
        let cutoff_ms = self.current_frame.as_ref().map_or(0, |frame| {
            crate::commands::millis_of(frame.surveillance.time_ns)
        });
        match crate::runtime::regional_entry_preview(
            &mut self.runtime,
            selected.view.address,
            cutoff_ms,
            intent,
        ) {
            Ok(text) => Ok(Some(text)),
            Err(reason) => {
                self.refusal(
                    ordinal,
                    &format!("NOT SENDABLE: {}", with_next_action(&reason)),
                )?;
                Ok(None)
            }
        }
    }

    fn preview_entry(
        &mut self,
        intent: Intent,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let Some((_, selected)) = self.sendable(ordinal)? else {
            return Ok(());
        };
        let Some(text) = self.preview(selected, intent, ordinal)? else {
            return Ok(());
        };
        operator_journal_push(
            &mut self.journal,
            format!("PREVIEW\t{ordinal}\t{}\n", text.replace(['\t', '\n'], " ")),
        )?;
        self.update_overlay(&format!("PREVIEW {text}"), ordinal, stamp)
    }

    fn queue_checked(
        &mut self,
        intent: Intent,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let Some((actor, selected)) = self.sendable(ordinal)? else {
            return Ok(());
        };
        let Some(preview) = self.preview(selected, intent, ordinal)? else {
            return Ok(());
        };
        let command = make_command(selected, actor, intent, ordinal)?;
        operator_journal_push(
            &mut self.journal,
            format!(
                "QUEUE\t{ordinal}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{intent:?}\t{}\t{}\n",
                selected.view.address,
                selected.view.generation,
                selected.view_sequence,
                oa_sha256::to_hex(&selected.identity.gufi),
                oa_sha256::to_hex(&selected.identity.centre),
                oa_sha256::to_hex(&selected.identity.plan_id),
                actor,
                stamp.wall_ms,
                stamp.monotonic_ns
            ),
        )?;
        self.queue.push(command);
        self.update_overlay(
            &format!("QUEUED {}: {preview}", self.queue.len()),
            ordinal,
            stamp,
        )?;
        Ok(())
    }

    fn arm_take(&mut self, unit: u32, ordinal: u64, stamp: ClockStamp) -> Result<(), String> {
        let intent = Intent::TakeHandoff(unit);
        let Some((actor, selected)) = self.sendable(ordinal)? else {
            return Ok(());
        };
        let Some(preview) = self.preview(selected, intent, ordinal)? else {
            return Ok(());
        };
        self.input(&LogInput::TakeArm {
            identity: selected.identity,
            generation: selected.view.generation,
            unit,
            now_micros: micros(stamp),
        })?;
        operator_journal_push(
            &mut self.journal,
            format!(
                "TAKE_PENDING\t{ordinal}\t{}\t{unit}\t{actor}\t{}\t{}\n",
                selected.view.address, stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.update_overlay(
            &format!("{preview}; {}", ENTRY_MESSAGES.take_pending),
            ordinal,
            stamp,
        )
    }

    /// The second entry of a take: sends it when it comes within the window for the same flight.
    fn enter(&mut self, ordinal: u64, stamp: ClockStamp) -> Result<(), String> {
        let confirm = LogInput::TakeConfirm {
            now_micros: micros(stamp),
        };
        let Outcome::Confirm(confirmed) = self.input(&confirm)?.outcome else {
            return Err("take confirmation returned no result; REPORT TO TECHNICIAN".into());
        };
        match confirmed {
            TakeConfirm::NoPending => self.refusal(ordinal, "NO TAKE PENDING; enter HO_TAKE first"),
            TakeConfirm::Expired(take) => self.take_expired(take, ordinal, stamp),
            TakeConfirm::Confirmed(take) => {
                if !take_matches(self.selected, &take) {
                    return self.refusal(ordinal, "TAKE REFUSED: SELECTION CHANGED; SELECT the flight and enter the take again");
                }
                self.queue_checked(Intent::TakeHandoff(take.unit), ordinal, stamp)
            }
        }
    }

    /// A take that waited out its window: journaled, recorded on the entry chain and shown.
    fn take_expired(
        &mut self,
        take: PendingTake,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let time_ns = self.current_frame.as_ref().map_or(0, |frame| {
            u64::try_from(frame.surveillance.time_ns).unwrap_or(0)
        });
        let entry = EntryLog {
            actor_unit: take.unit,
            identity: take.identity,
            intent: Intent::TakeHandoff(take.unit),
            prior: None,
            new_value: None,
            result: EntryLogResult::Expired,
            time_ns,
            wall_ms: stamp.wall_ms,
            monotonic_ns: stamp.monotonic_ns,
        };
        let record = if crate::runtime::regional_pending_entries(&self.runtime).is_some() {
            LogInput::Audit(crate::input_log_audit::AuditInput::QueueEntry(entry))
        } else {
            LogInput::RecordEntry(entry)
        };
        let recorded = match self.input(&record)?.evidence {
            Evidence::Done(sequence) => sequence,
            Evidence::Refused(reason) => {
                format!("NOT RECORDED {}", reason.replace(['\t', '\n'], " "))
            }
            other => format!("NOT RECORDED {}", other.line()),
        };
        operator_journal_push(
            &mut self.journal,
            format!(
                "TAKE_EXPIRED\t{ordinal}\t{:08x}\t{}\t{recorded}\t{}\t{}\n",
                take.identity.aircraft_address, take.unit, stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.update_overlay(ENTRY_MESSAGES.take_expired, ordinal, stamp)
    }

    /// `UNDO`: select the flight of the last accepted entry and queue the reverse. The bridge
    /// decides it (actor, window, intervening change) against the live flight state.
    fn undo(&mut self, ordinal: u64, stamp: ClockStamp) -> Result<(), String> {
        operator_journal_push(
            &mut self.journal,
            format!(
                "UNDO\t{ordinal}\t{}\t{}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        let Some(last) = self.last_entry else {
            return self.refusal(ordinal, ENTRY_MESSAGES.undo_nothing);
        };
        // A training session's engine keeps no record of an acceptance (OA-TRN-014), so the one
        // the controller made is answered here as a live session's engine answers it.
        if self.trainer.is_some() && matches!(last.request.intent, Intent::AcceptHandoff(_)) {
            return self.refusal(ordinal, ENTRY_MESSAGES.undo_handoff_back);
        }
        self.select(last.identity.aircraft_address, ordinal)?;
        if self.selected.is_none_or(|s| s.identity != last.identity) {
            return self.refusal(ordinal, ENTRY_MESSAGES.undo_changed);
        }
        self.queue_checked(Intent::UndoLast, ordinal, stamp)
    }

    /// An accepted entry is the one `UNDO` reverses, unless the simulated neighbour made it.
    fn note_last_entry(&mut self, command: PendingCommand) {
        if !self.neighbour_ordinals.contains(&command.ordinal) {
            self.last_entry = Some(command);
        }
    }

    /// Keep each entry's result for 5 recorded seconds and remember the last accepted entry.
    fn note_results(
        &mut self,
        queued: &[PendingCommand],
        dispatches: &[crate::commands::Dispatch],
        frame_ns: i64,
    ) -> Result<(), String> {
        self.recent_results.retain(|(shown_ns, _)| {
            frame_ns
                .checked_sub(*shown_ns)
                .is_some_and(|age| (0..RESULT_SHOW_NS).contains(&age))
        });
        let mut waiting = queued.iter().peekable();
        for dispatch in dispatches {
            let Some(command) = waiting.next_if(|c| c.request == dispatch.request) else {
                continue;
            };
            let text = if dispatch.preview.is_empty() {
                dispatch.result.clone()
            } else {
                format!("{} {}", dispatch.preview, dispatch.result)
            };
            // An entry admitted to wait for its record is shown as recording; the row it comes to
            // is shown when it is applied or refused.
            if let Some(ticket) = dispatch.pending_ticket {
                if self.waiting_entries.len() < crate::entry_pending::MAX_PENDING_ENTRIES {
                    self.waiting_entries.push(WaitingEntry {
                        ticket,
                        command: *command,
                        preview: dispatch.preview.clone(),
                    });
                }
            }
            operator_journal_push(
                &mut self.journal,
                format!(
                    "RESULT\t{}\t{frame_ns}\t{}\t{}\n",
                    command.ordinal,
                    dispatch
                        .audit_sequence
                        .map_or_else(|| "-".to_owned(), |s| s.to_string()),
                    text.replace(['\t', '\n'], " ")
                ),
            )?;
            if dispatch.result == ENTRY_MESSAGES.undone {
                self.last_entry = None;
            } else if dispatch.result == ENTRY_MESSAGES.accepted {
                self.note_last_entry(*command);
            }
            self.recent_results.push((frame_ns, text));
        }
        Ok(())
    }

    /// The console row: the frame note, then the entries' own results still inside their 5 s.
    fn with_results(&self, note: String) -> String {
        let shown: Vec<&str> = self
            .recent_results
            .iter()
            .rev()
            .take(MAX_RESULTS_SHOWN)
            .map(|(_, text)| text.as_str())
            .collect();
        let line = if shown.is_empty() {
            note
        } else {
            format!("{note} | {}", shown.join(" | "))
        };
        let cut: String = line
            .chars()
            .take(MAX_ACTION_BYTES)
            .map(|c| {
                if c.is_ascii_graphic() || c == ' ' {
                    c
                } else {
                    '?'
                }
            })
            .collect();
        match crate::runtime::regional_no_code_notice(&self.runtime) {
            Some(notice) => {
                crate::code_bank_session::with_notice(&cut, Some(&notice), MAX_ACTION_BYTES)
            }
            None => cut,
        }
    }

    fn refusal(&mut self, ordinal: u64, reason: &str) -> Result<(), String> {
        self.runtime
            .note_console_entry(ordinal, oa_display_interface::ENTRY_REFUSED, reason);
        operator_journal_push(
            &mut self.journal,
            format!(
                "REFUSAL\t{ordinal}\t{}\n",
                reason.replace(['\t', '\n'], " ")
            ),
        )?;
        let ordinary_left = self.console_redraws.used()
            < crate::surveillance::MAX_PRESENTATION_UPDATES - PRESENTATION_REFUSAL_RESERVE;
        if self.current_frame.is_some() && ordinary_left {
            self.show_row(reason, ordinal, clock_stamp(self.wall_start)?, false)?;
            Ok(())
        } else {
            self.refusal_row(reason, ordinal)
        }
    }

    /// Shows `text` as the console row of command `ordinal`. A command whose audit record is not
    /// yet known to be on disk is shown as recording, and as `text` when it is (see
    /// [`Self::poll_recordings`]).
    fn update_overlay(
        &mut self,
        text: &str,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        self.show_row(text, ordinal, stamp, true)
    }

    /// [`Self::update_overlay`]; `entry` says whether the row is the result of an entry, which the
    /// presentation frame publishes as recording or accepted (a refusal publishes its own).
    fn show_row(
        &mut self,
        text: &str,
        ordinal: u64,
        stamp: ClockStamp,
        entry: bool,
    ) -> Result<(), String> {
        let Some(ticket) = self.row_ticket.take() else {
            if entry {
                self.runtime.note_console_entry(
                    ordinal,
                    oa_display_interface::ENTRY_ACCEPTED,
                    text,
                );
            }
            return self.show_overlay(text, ordinal, stamp);
        };
        if entry {
            self.runtime.note_console_entry(
                ordinal,
                oa_display_interface::ENTRY_RECORDING,
                &crate::input_log_file::recording_text(ordinal),
            );
        }
        self.recording.push(Recording {
            ticket,
            since: Instant::now(),
            ordinal,
            stamp,
            final_text: text.to_owned(),
            late: false,
        });
        let mark = crate::input_log_file::recording_text(ordinal);
        self.show_overlay(&mark, ordinal, stamp)
    }

    fn show_overlay(&mut self, text: &str, ordinal: u64, stamp: ClockStamp) -> Result<(), String> {
        self.reserve_presentation_update()?;
        // The notice of flights holding no code ends every row while there are any, shown once;
        // a long text is cut before it. Without a bank there is none.
        let notice = crate::runtime::regional_no_code_notice(&self.runtime);
        let sanitized = text
            .chars()
            .map(|c| {
                if c.is_ascii_graphic() || c == ' ' {
                    c
                } else {
                    '?'
                }
            })
            .collect::<String>();
        let safe = crate::code_bank_session::with_notice(&sanitized, notice.as_deref(), 128);
        let digest = self.control_later(&LogInput::Console(safe.clone()))??;
        // A typed line is echoed with the journal full too; the row is then dropped and counted.
        self.journal_row_with(
            digest,
            |hex| {
                format!(
                    "CONSOLE\t{ordinal}\t{}\t{}\t{}\t{hex}\n",
                    stamp.wall_ms, stamp.monotonic_ns, safe
                )
            },
            Self::journal_event,
        )?;
        Ok(())
    }

    /// A status line that is not an entry's result (VT and input-loss notices): dropped, and
    /// counted, when no ordinary redraw is left.
    fn notice_overlay(
        &mut self,
        text: &str,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        if self.console_redraws.used()
            >= crate::surveillance::MAX_PRESENTATION_UPDATES - PRESENTATION_REFUSAL_RESERVE
        {
            let count = self.limits.slot(Limit::Presentation);
            *count = count.saturating_add(1);
            return Ok(());
        }
        self.update_overlay(text, ordinal, stamp)
    }

    /// Shows the typed line. When the redraws an entry needs are not left, the key is refused
    /// (counted, row drawn at the first and each doubling) and `false` is returned.
    fn echo_line(&mut self, line: &str, stamp: ClockStamp) -> Result<bool, String> {
        if self.entry_limit(false) == Some(Limit::Presentation) {
            self.refuse_at_limit(Limit::Presentation)?;
            return Ok(false);
        }
        self.update_overlay(&format!(">{line}"), self.next_action, stamp)?;
        Ok(true)
    }

    fn reserve_presentation_update(&mut self) -> Result<(), String> {
        // The last redraws are kept for the rows that refuse an entry (see `refusal_row`).
        if self.console_redraws.used()
            >= crate::surveillance::MAX_PRESENTATION_UPDATES - PRESENTATION_REFUSAL_RESERVE
        {
            return Err(
                "console presentation update window full; try again after the next frames".into(),
            );
        }
        if !self.console_redraws.add() {
            return Err("console redraw counter overflow; REPORT TO TECHNICIAN".into());
        }
        Ok(())
    }

    fn clear_runtime_selection(&mut self, reason: &str) -> Result<[u8; 32], String> {
        self.clear_runtime(reason, false)
    }

    /// The operator's deselect: the scope's selection and its ownership line both go.
    fn deselect_runtime(&mut self, reason: &str) -> Result<[u8; 32], String> {
        self.clear_runtime(reason, true)
    }

    /// As [`Self::clear_runtime_selection`] (or the deselect) for an event that is not an entry: a
    /// VT release or an input loss. With every redraw used, or the scope refusing the redraw, the
    /// runner's own selection is already gone, the missing redraw is journaled and `None` comes
    /// back; the event never ends the session.
    fn clear_selection_event(
        &mut self,
        reason: &str,
        deselect: bool,
    ) -> Result<Option<[u8; 32]>, String> {
        // What was pointed at goes with the selection.
        self.pointed = None;
        if self.console_redraws.used() < crate::surveillance::MAX_PRESENTATION_UPDATES {
            if !self.console_redraws.add() {
                return Err("console redraw counter overflow; REPORT TO TECHNICIAN".into());
            }
            let input = if deselect {
                LogInput::Deselect
            } else {
                LogInput::ClearSelection
            };
            if let Ok(digest) = self.control(&input)? {
                self.journal_event(format!(
                    "CLEAR_SELECTION\t{reason}\t{}\n",
                    oa_sha256::to_hex(&digest)
                ))?;
                return Ok(Some(digest));
            }
        }
        self.journal_event(format!("CLEAR_SELECTION_NOT_DRAWN\t{reason}\n"))?;
        Ok(None)
    }

    fn clear_runtime(&mut self, reason: &str, deselect: bool) -> Result<[u8; 32], String> {
        self.reserve_presentation_update()?;
        let input = if deselect {
            LogInput::Deselect
        } else {
            LogInput::ClearSelection
        };
        let digest = self.control(&input)??;
        operator_journal_push(
            &mut self.journal,
            format!(
                "CLEAR_SELECTION\t{reason}\t{}\n",
                oa_sha256::to_hex(&digest)
            ),
        )?;
        Ok(digest)
    }

    fn input_lost(&mut self, ordinal: u64, kind: &str, stamp: ClockStamp) -> Result<(), String> {
        let discarded = self.queue.len();
        self.queue.clear();
        self.input(&LogInput::TakeCancel)?;
        self.input_loss_unresolved = true;
        self.selected = None;
        self.pointed = None;
        self.actor = None;
        // The scope's own selection, with its ownership line, goes with the runner's.
        if crate::runtime::regional_has_selection(&self.runtime) {
            self.clear_selection_event("INPUT_LOSS", true)?;
        }
        let cutoff = self
            .current_frame
            .as_ref()
            .map_or(0, |frame| frame.surveillance.time_ns);
        operator_journal_push(
            &mut self.journal,
            format!(
                "INPUT_LOSS\t{ordinal}\t{kind}\t{discarded}\t{cutoff}\t{}\t{}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        Ok(())
    }

    fn reject_input(&mut self, reason: &str, stamp: ClockStamp) -> Result<(), String> {
        if let Some(limit) = self.entry_limit(false) {
            return self.refuse_at_limit(limit);
        }
        self.next_action = self
            .next_action
            .checked_add(1)
            .ok_or("operator action ordinal overflow; REPORT TO TECHNICIAN")?;
        let ordinal = self.next_action;
        let cutoff = self
            .current_frame
            .as_ref()
            .map_or(0, |frame| frame.surveillance.time_ns);
        operator_journal_push(
            &mut self.journal,
            format!(
                "ACTION_REJECTED\t{ordinal}\t{}\t{}\t{cutoff}\t{reason}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.refusal(ordinal, reason)
    }
}

/// The surveillance configuration the console runs with; a replay builds the same one.
fn console_config() -> crate::surveillance::SurveillanceConfig {
    crate::surveillance::SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 180.0,
    }
}

/// Starts the entry chain of a console session, in its output directory.
fn start_entry_audit(
    runtime: &mut RegionalRuntime,
    mut log: Option<&mut FileLog>,
    output: &Path,
) -> Result<InputSide, String> {
    // The console has no option for them: the default is stated under a reduced minimum.
    crate::cli::set_session_separation(runtime, log.as_deref_mut(), None)?;
    start_entry_audit_at(runtime, log, &output.join(ENTRY_AUDIT_FILE))
}

/// Starts the entry chain in `file`, through the log when there is one, and returns the side paths
/// the session applies later inputs with. A chain that cannot start is an error, never a session
/// that goes on without one.
pub(crate) fn start_entry_audit_at(
    runtime: &mut RegionalRuntime,
    log: Option<&mut FileLog>,
    file: &Path,
) -> Result<InputSide, String> {
    let mut side = InputSide::none();
    // Resolved here, once, against the working directory the session starts in.
    let audit_path = std::path::absolute(file).map_err(|e| format!("audit file path: {e}"))?;
    side.entry_audit_path = Some(audit_path);
    // Every entry is recorded here before it takes effect; the file exists once one is recorded.
    let audit = LogInput::SetAudit {
        registry: crate::entry_audit::local_unit_registry_text().to_vec(),
    };
    match log {
        Some(log) => {
            log.side_mut().entry_audit_path = side.entry_audit_path.clone();
            log.apply_strict(runtime, &audit)?;
        }
        None => {
            if let Evidence::Refused(reason) = apply_with(runtime, &mut side, &audit).evidence {
                return Err(reason);
            }
        }
    }
    Ok(side)
}

/// The input log of a console session. With a `person` at it (the device session, live or training)
/// the picture comes before the log: a disk too slow for the log never makes a frame late, and past
/// its bound the log stops and says so. A script has nobody at it, and its log waits for the disk.
/// A log with no writer thread syncs beside the step, which would hold the picture for as long as the
/// disk takes, so a session with a person at it does not start on one.
fn console_log(path: &Path, model_sha: [u8; 32], person: bool) -> Result<FileLog, String> {
    let mut log = FileLog::create(path, model_sha)?;
    drive_log(&mut log, person)?;
    Ok(log)
}

/// Sets which side of the rule of [`console_log`] the log is on.
fn drive_log(log: &mut FileLog, person: bool) -> Result<(), String> {
    use crate::durable_sync::Pacing;
    let pacing = if person {
        Pacing::Paced
    } else {
        Pacing::Unpaced
    };
    log.set_pacing(pacing);
    if person && log.pacing() != Some(Pacing::Paced) {
        return Err("the input log has no writer thread; REPORT TO TECHNICIAN".into());
    }
    Ok(())
}

#[cfg(test)]
fn init_runner(
    output: &Path,
    model_source: &crate::cli::ModelSource,
    batches: Vec<RecordedBatch>,
    input_log: Option<&Path>,
) -> Result<(SessionRunner, [u8; 32], [u8; 32]), String> {
    init_runner_with_holds(
        output,
        model_source,
        batches,
        input_log,
        None,
        Loaded::default(),
    )
}

/// The files a run was given, read and checked.
#[derive(Clone, Copy, Default)]
// A7.2: cold struct, size guard waived; one per run.
struct Loaded<'a> {
    sectors: Option<&'a crate::sectors::SectorConfig>,
    code_bank: Option<&'a crate::code_bank_session::CodeBankConfig>,
    sua: Option<&'a crate::sua::SuaConfig>,
    acquisition: Option<&'a crate::track_control::AcqConfig>,
    terrain_volumes: Option<&'a crate::terrain_volumes::TerrainVolumesConfig>,
    signin: Option<&'a SignInSetup>,
    /// The scope's size when it is not the 1200x604 default.
    scope: Option<(u32, u32)>,
    /// The session's loop settles its entries (the device session's): the deferral is logged once,
    /// after the entry chain is set and before the first cutoff and any entry (OA-REG-116).
    defer_entries: bool,
    /// The session is a training session: its mode is the first record of its log (OA-TRN-001).
    training: bool,
}

impl Loaded<'_> {
    /// Turns each file's feature on in a new runtime, as a run and its replay both do.
    fn enable(&self, runtime: &mut RegionalRuntime) -> Result<(), String> {
        if let Some(config) = self.sectors {
            crate::runtime::regional_enable_sectors(runtime, config)?;
        }
        if let Some(config) = self.code_bank {
            crate::runtime::regional_enable_code_bank(runtime, config)?;
        }
        if let Some(config) = self.sua {
            crate::runtime::regional_enable_sua(runtime, config)?;
        }
        if let Some(config) = self.acquisition {
            crate::runtime::regional_enable_acquisition(runtime, config)?;
        }
        if let Some(config) = self.terrain_volumes {
            crate::runtime::regional_enable_terrain_volumes(runtime, config)?;
        }
        if let Some(setup) = self.signin {
            crate::runtime::regional_enable_signin(runtime, &setup.registry)?;
        }
        Ok(())
    }
}

/// The runtime of an operated session and what it was started from: the label of the model, the
/// verified activation of an issued package and the processor report. A refused issued package
/// leaves its report in a new output directory.
type StartedRuntime = (
    RegionalRuntime,
    &'static str,
    Option<oa_adapt::local_inventory::LocalActivation>,
    String,
);

fn start_runtime(
    output: &Path,
    model_source: &crate::cli::ModelSource,
    cfg: crate::surveillance::SurveillanceConfig,
    profile: crate::runtime::RegionalRunProfile,
) -> Result<StartedRuntime, String> {
    match model_source {
        crate::cli::ModelSource::IssuedPackage {
            root,
            expected_manifest_sha256,
            processor_id,
        } => {
            let (package, activation) = match oa_adapt::local_inventory::verify_local_startup(
                root,
                *expected_manifest_sha256,
                *processor_id,
            ) {
                Ok(verified) => verified,
                Err(error) => {
                    let unissued = matches!(error, oa_adapt::manifest::VerifyError::NotIssued);
                    fs::create_dir(output).map_err(|e| e.to_string())?;
                    let mut refusal = crate::processor_inventory::startup_refusal_report(
                        *processor_id,
                        *expected_manifest_sha256,
                        crate::processor_inventory::observed_unix_time_ns(),
                    );
                    if unissued {
                        refusal.push_str(crate::processor_inventory::NOT_ISSUED_LINE);
                    }
                    write_processor_report(
                        &output.join("processor-report.tsv"),
                        refusal.as_bytes(),
                    )?;
                    if unissued {
                        return Err("the adaptation package has no issue record; no model activated; REPORT TO TECHNICIAN".into());
                    }
                    return Err(
                        "issued adaptation startup verification refused; no model activated; REPORT TO TECHNICIAN".into(),
                    );
                }
            };
            let runtime = match regional_new_from_issued_package(package, *b"ZAU1", cfg, profile) {
                Ok(runtime) => runtime,
                Err(reason) => {
                    fs::create_dir(output).map_err(|e| e.to_string())?;
                    let refusal = crate::processor_inventory::startup_refusal_report(
                        *processor_id,
                        *expected_manifest_sha256,
                        crate::processor_inventory::observed_unix_time_ns(),
                    );
                    write_processor_report(
                        &output.join("processor-report.tsv"),
                        refusal.as_bytes(),
                    )?;
                    return Err(format!(
                        "verified adaptation model did not activate; no runtime started: {reason}; REPORT TO TECHNICIAN"
                    ));
                }
            };
            let report = crate::processor_inventory::check_active_runtime_adaptation(
                &runtime,
                &activation,
                crate::processor_inventory::observed_unix_time_ns(),
            )
            .map_err(str::to_owned)?;
            if report.status != oa_adapt::local_inventory::LocalInventoryStatus::Match {
                fs::create_dir(output).map_err(|e| e.to_string())?;
                let refusal =
                    oa_adapt::local_inventory::render_processor_report_tsv("STARTUP", &report);
                write_processor_report(&output.join("processor-report.tsv"), refusal.as_bytes())?;
                return Err("issued adaptation startup disk recheck refused; loaded package retained and run not activated; REPORT TO TECHNICIAN".into());
            }
            let processor_report =
                oa_adapt::local_inventory::render_processor_report_tsv("STARTUP", &report);
            Ok((
                runtime,
                "ISSUED_PACKAGE_PIN_VERIFIED",
                Some(activation),
                processor_report,
            ))
        }
        _ => {
            let (model, model_sha, model_label) = load_model(model_source)?;
            let runtime = regional_new_with_profile(model, model_sha, *b"ZAU1", cfg, profile)?;
            Ok((
                runtime,
                model_label,
                None,
                crate::processor_inventory::unpinned_source_report(),
            ))
        }
    }
}

/// As [`init_runner`], with the caller's hold limits when it gave them.
fn init_runner_with_holds(
    output: &Path,
    model_source: &crate::cli::ModelSource,
    batches: Vec<RecordedBatch>,
    input_log: Option<&Path>,
    holds: Option<oa_hold::Config>,
    loaded: Loaded<'_>,
) -> Result<(SessionRunner, [u8; 32], [u8; 32]), String> {
    let signin = loaded.signin;
    oa_sealed::refuse(output)?;
    let cfg = console_config();
    let profile = crate::runtime::operator_run_profile(loaded.scope);
    let (runtime, model_label, local_activation, processor_report) =
        start_runtime(output, model_source, cfg, profile)?;
    let model_sha = regional_adaptation_sha256(&runtime);
    if let Some(activation) = local_activation.as_ref() {
        if model_sha != activation.loaded_adaptation_sha256() {
            return Err(
                "runtime adaptation fingerprint differs from verified startup model; REPORT TO TECHNICIAN".into(),
            );
        }
    }
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let executable_sha = crate::cli::hash_guarded(&current, MAX_EXECUTABLE_BYTES)?;
    fs::create_dir(output).map_err(|e| format!("create new output: {e}"))?;
    let mode = if loaded.training {
        crate::training::SessionMode::Training
    } else {
        crate::training::SessionMode::Live
    };
    let mut settings = format!("OA_OPERATED_SETTINGS\t1\nmode\t{}\nclock\trecorded receipt cutoffs; local input wall and monotonic time journaled\ncentre\tZAU1\nconfiguration\t{cfg:?}\ntracks\t32\nframes\t512\nmodel\t{model_label}\nnormalization\tpositive-address positions and explicit normalized state\nsha256_rounds\t{}\n", mode.word(), oa_sha256_ni::path().name());
    if loaded.training {
        // A training run says what its traffic is, so nothing that reads its files takes it for
        // a live recording (OA-TRN-010).
        settings.push_str("traffic\tSIMULATED\n");
    }
    let settings_sha256 = oa_sha256::sha256(settings.as_bytes());
    write_new(&output.join("settings.tsv"), settings.as_bytes())?;
    let start = Instant::now();
    let mut runtime = runtime;
    if let Some(config) = holds {
        crate::runtime::regional_enable_holds(&mut runtime, config)?;
    }
    loaded.enable(&mut runtime)?;
    crate::runtime::regional_print_start_memory(&mut runtime);
    let mut log = input_log
        .map(|path| console_log(path, model_sha, loaded.defer_entries))
        .transpose()?;
    if loaded.training {
        // The mode is the first record of the log, taken before any other input and before the
        // first cutoff (OA-TRN-001, OA-REG-125).
        match log.as_mut() {
            Some(log) => {
                log.apply_strict(&mut runtime, &LogInput::Training)?;
            }
            None => crate::runtime::regional_set_session_mode(
                &mut runtime,
                crate::training::SessionMode::Training,
            )?,
        }
    }
    if let Some(log) = log.as_mut() {
        crate::input_log_audit::start(log, &mut runtime)?;
    }
    let side = start_entry_audit(&mut runtime, log.as_mut(), output)?;
    if loaded.defer_entries {
        // Logged by the session itself and not a setting: there is no way to start a session whose
        // loop settles entries without it. A session with no log cannot defer, so it does not start.
        let Some(log) = log.as_mut() else {
            return Err(
                "a session that settles its entries needs an input log; REPORT TO TECHNICIAN"
                    .into(),
            );
        };
        log.apply_strict(&mut runtime, &LogInput::DeferEntries)?;
    }
    let archive = crate::archive_writer::Archive::new(output);
    let mut runner = SessionRunner {
        runtime,
        local_activation,
        processor_report,
        batches,
        next_batch: 0,
        set_aside: SetAsideRows::default(),
        next_sequence: [0; 5],
        next_action: 0,
        selected: None,
        pointed: None,
        selected_by: None,
        actor: None,
        signin: signin.map(SignInConsole::new),
        queue: Vec::with_capacity(MAX_OPERATOR_QUEUE),
        last_entry: None,
        neighbour_ordinals: Vec::new(),
        recent_results: Vec::new(),
        current_frame: None,
        journal: {
            let mut journal = operator_journal_new();
            journal.spill_through(
                &output.join(crate::operator_journal::JOURNAL_LOG_FILE),
                archive.clone(),
            );
            journal
        },
        frames: crate::operator_frames::FrameRing::new(output).through(archive.clone()),
        archive,
        archive_told: [1; 4],
        output: output.to_path_buf(),
        settings_sha256,
        console_redraws: crate::redraw_window::RedrawWindow::new(),
        limits: LimitCounts::default(),
        entry_peak: (0, 0),
        report_buf: Vec::with_capacity(REPORT_BUFFER),
        wall_start: start,
        host: crate::host_faults::HostWatch::new(),
        power: None,
        weather: None,
        input_loss_unresolved: false,
        refusal_writer: None,
        refusal_next_told: 1,
        log,
        row_ticket: None,
        recording: Vec::new(),
        waiting_entries: Vec::with_capacity(crate::entry_pending::MAX_PENDING_ENTRIES),
        waiting_controls: Vec::with_capacity(crate::entry_pending::MAX_PENDING_ENTRIES),
        trainer: None,
        links: crate::training::LinkGuard::new(if loaded.training {
            crate::training::SessionMode::Training
        } else {
            crate::training::SessionMode::Live
        }),
        log_path: input_log.map(Path::to_path_buf),
        report_latency_ns: None,
        close_unanswered: Vec::new(),
        close_limit: CLOSE_LIMIT,
        stop_told: StopTold::Nothing,
        log_stopped: None,
        polling: false,
        side,
        fill: crate::fill_monitor::FillMonitor::default(),
        markers_omitted: 0,
        later: Vec::new(),
        relief_pages: [Vec::new(), Vec::new()],
    };
    runner.log_sector_config()?;
    runner.log_code_bank()?;
    runner.log_sua_file()?;
    runner.log_acquisition_file()?;
    runner.log_terrain_volumes()?;
    runner.log_signin_config()?;
    Ok((runner, model_sha, executable_sha))
}

/// The input log a device session writes in its output directory when `--input-log` names none.
pub const DEVICE_LOG_FILE: &str = "session.oalog";
/// The same for a training session, under a name of its own so no one takes it for a live log.
pub const TRAINING_LOG_FILE: &str = "training.oalog";

/// The names [`SessionRunner::close_unanswered`] gives the files the close did not hear from.
const REFUSAL_RECORD_FILE: &str = "refusal record";
const ENTRY_CHAIN_FILE: &str = "entry chain";

/// How long the whole close of an operated session takes at the most, from the end of the loop to
/// the exit: 75 s. The waits of the close have 50 s: the entry drain limit (30 s,
/// [`crate::input_log_file::ENTRY_DRAIN_LIMIT`], twice the longest an entry can wait), the wait
/// for the log's writer (10 s, [`crate::durable_sync::WRITER_WAIT`]) and the wait for the archive
/// writer (10 s, [`crate::archive_writer::ARCHIVE_DRAIN_LIMIT`]). The calls on the files after
/// them (the hashes, the journal, the chain's last marker) have 12.5 s, and the manifest has the
/// last 12.5 s ([`CLOSE_RESERVE_DIVISOR`]). Every wait ends at its own limit or at the 50 s,
/// whichever is sooner, so the waits do not add up past it.
pub const CLOSE_LIMIT: std::time::Duration = std::time::Duration::from_secs(75);

/// The part of the limit kept for the manifest, as a divisor: a sixth, 12.5 s of 75. What comes
/// before the manifest has the rest. A close that is not finished by then writes the manifest in
/// its stead, stating the record incomplete.
const CLOSE_RESERVE_DIVISOR: u32 = 6;

/// After this long without an end, the close says on the terminal what it waits for.
const CLOSE_NOTICE_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

/// What the manifest says of a session that is not what it closed: the four hashes the session was
/// given, and the settings' hash, which the incomplete manifest also names.
// A7.2: cold struct, size guard waived; one per close.
#[derive(Clone)]
struct CloseIdentity {
    input_sha: [u8; 32],
    model_sha: [u8; 32],
    executable_sha: [u8; 32],
    script_sha: [u8; 32],
    settings_sha: [u8; 32],
    log_path: Option<PathBuf>,
    /// The stop of the input log, when it had stopped before the close began: a close that is given
    /// up has only this to say of it.
    log_stopped: Option<crate::log_stop::StopNote>,
    /// Whether the session was live or in training, which the manifest states.
    mode: crate::training::SessionMode,
}

impl CloseIdentity {
    fn new(
        runner: &SessionRunner,
        input_sha: [u8; 32],
        model_sha: [u8; 32],
        executable_sha: [u8; 32],
        script_sha: [u8; 32],
    ) -> Self {
        Self {
            input_sha,
            model_sha,
            executable_sha,
            script_sha,
            settings_sha: runner.settings_sha256,
            log_path: runner.log_path.clone(),
            log_stopped: runner.log.as_ref().and_then(|log| log.stop_note().cloned()),
            mode: runner.links.mode(),
        }
    }
}

/// Where the close stands, shared by the thread that closes and the thread that watches it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClosePhase {
    /// Closing: the files before the manifest.
    Open,
    /// The manifest and the marker are being written; nothing can take the close away now.
    Committing,
    /// The watcher gave the close up and wrote the manifest itself; the thread writes no more.
    Abandoned,
}

/// The gate of a close: the step it is at, whether it may go on, and the instant its waits end.
// A7.2: cold struct, size guard waived; one per close.
struct CloseGate {
    state: Mutex<(ClosePhase, &'static str)>,
    /// The directory the close's file calls are named under, for the test stall points.
    scope: PathBuf,
    /// The instant the waits of the close end at: the limit less two reserves, the second being
    /// the time the file calls after the waits have.
    until: Instant,
}

impl CloseGate {
    fn new(scope: &Path, until: Instant) -> Self {
        Self {
            state: Mutex::new((ClosePhase::Open, "starting")),
            scope: scope.to_path_buf(),
            until,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, (ClosePhase, &'static str)> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Names the call the close is about to make. `Err` when the close was given up: it stops.
    fn step(&self, name: &'static str) -> Result<(), String> {
        {
            let mut state = self.lock();
            if state.0 == ClosePhase::Abandoned {
                return Err("the close was given up".into());
            }
            state.1 = name;
        }
        crate::step_io::stall_point(&self.scope, &format!("close-{name}"));
        Ok(())
    }

    /// The close is about to write the manifest: from here the watcher waits for it.
    fn commit(&self) -> Result<(), String> {
        {
            let mut state = self.lock();
            if state.0 == ClosePhase::Abandoned {
                return Err("the close was given up".into());
            }
            *state = (ClosePhase::Committing, "manifest");
        }
        crate::step_io::stall_point(&self.scope, "close-manifest");
        Ok(())
    }

    /// Gives the close up when it is still before its manifest; `false` when the manifest is
    /// already being written.
    fn abandon(&self) -> bool {
        let mut state = self.lock();
        if state.0 == ClosePhase::Open {
            state.0 = ClosePhase::Abandoned;
            return true;
        }
        false
    }

    /// The call the close is at.
    fn at(&self) -> &'static str {
        self.lock().1
    }
}

/// The part of the close that makes the calls: the log, the archive writer and the journal, then,
/// when the session names itself, the rest of the output. A session that ends in an error has no
/// identity and writes no manifest, but its frames, the rows of its logs and its journal are
/// written all the same: they are the evidence nearest the failure.
fn close_steps(
    runner: &mut SessionRunner,
    identity: Option<&CloseIdentity>,
    gate: &CloseGate,
) -> Result<(), String> {
    let logged = runner.finish_log_gated(gate);
    match identity {
        Some(identity) if logged.is_ok() => close_output(runner, identity, gate),
        _ => {
            // Every error is kept, the log's first: none of the calls hides another's.
            let records = close_records(runner, gate);
            all_errors([logged, records])
        }
    }
}

/// The errors of `results` in their order, as one; `Ok` when there are none.
fn all_errors<const N: usize>(results: [Result<(), String>; N]) -> Result<(), String> {
    let mut errors: Vec<String> = results.into_iter().filter_map(Result::err).collect();
    errors.dedup();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Says on the terminal which files the close did not hear from, and gives back their names for
/// the error that ends the session; `None` when every call answered. The one function for the
/// close of a session that names itself and the close of one that ended in an error.
fn say_close_left_out(runner: &SessionRunner) -> Option<String> {
    if runner.close_unanswered.is_empty() {
        return None;
    }
    let names = runner.close_unanswered.join(", ");
    eprintln!("CLOSE INCOMPLETE: {} DID NOT ANSWER", names.to_uppercase());
    Some(names)
}

/// An error that ends a session, with what its close came to: the session's own error stays first
/// and the close's is added to it.
fn with_close_result(error: String, closed: Closed) -> String {
    match closed.1 {
        Ok(()) => error,
        Err(close_error) => format!("{error}; the close of its files: {close_error}"),
    }
}

/// The close of a session that has no manifest to write: the archive writer is waited for, the
/// journal is written. Each call is named to the gate first. What was left out (a file that did
/// not answer, the items the archive writer did not write) is said on the terminal and is in the
/// error, with a journal that could not be written.
fn close_records(runner: &mut SessionRunner, gate: &CloseGate) -> Result<(), String> {
    let unfinished = drain_archive(runner, gate)?;
    let written = gate.step("operator journal").and_then(|()| {
        write_new(
            &runner.output.join("operator.tsv"),
            operator_journal_bytes(&runner.journal),
        )
    });
    let mut errors: Vec<String> = Vec::new();
    if let Some(left_out) = say_close_left_out(runner) {
        errors.push(if unfinished > 0 {
            format!("{left_out} did not answer ({unfinished} archive items not written)")
        } else {
            format!("{left_out} did not answer")
        });
    }
    if let Err(error) = written {
        errors.push(format!("operator.tsv was not written: {error}"));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the close is incomplete: {}; REPORT TO TECHNICIAN",
            errors.join("; ")
        ))
    }
}

/// Waits for the archive writer, once nothing more is handed to it: the frames, the rows of the
/// logs and the preferences are on disk, or the close says which are not. Gives back how many
/// items it did not write, and reaps the journal's spills.
fn drain_archive(runner: &mut SessionRunner, gate: &CloseGate) -> Result<u64, String> {
    gate.step("archive writer")?;
    let until = (Instant::now() + crate::archive_writer::ARCHIVE_DRAIN_LIMIT).min(gate.until);
    let unfinished = match runner.archive.drain_until(until) {
        Ok(()) => 0,
        Err(unfinished) => {
            let running = runner.archive.running();
            runner.close_unanswered.push(if running.is_empty() {
                "archive writer"
            } else {
                running
            });
            unfinished
        }
    };
    runner.journal.reap();
    Ok(unfinished)
}

/// What a session's close gives back: the runner when the close finished, and how it ended.
type Closed = (Option<SessionRunner>, Result<(), String>);

/// Closes the session within its limit, whatever file does not answer (OA-REG-116). The closing
/// runs on a thread of its own and this one watches it: after [`CLOSE_NOTICE_AFTER`] it says on the
/// terminal what the close waits for; at the limit less the manifest's reserve it gives the close
/// up and, if the session named itself, writes a manifest that states the record incomplete; the
/// thread that did not return is left behind, never joined, and writes nothing more. With no
/// identity (the session ended in an error) the entries, the log, the archive writer and the journal
/// are closed and there is no manifest.
fn close_session(runner: SessionRunner, identity: Option<CloseIdentity>) -> Closed {
    let limit = runner.close_limit;
    let reserve = limit / CLOSE_RESERVE_DIVISOR;
    let began = Instant::now();
    let deadline = began.checked_add(limit).unwrap_or(began);
    let soft = deadline.checked_sub(reserve).unwrap_or(began);
    let waits = soft.checked_sub(reserve).unwrap_or(began);
    let gate = Arc::new(CloseGate::new(&runner.output, waits));
    let output = runner.output.clone();
    let cell = Arc::new(Mutex::new(Some(runner)));
    let (send, receive) = std::sync::mpsc::sync_channel::<Closed>(1);
    let worker = {
        let (cell, gate) = (Arc::clone(&cell), Arc::clone(&gate));
        let identity = identity.clone();
        std::thread::Builder::new()
            .name("close".into())
            .spawn(move || {
                let taken = cell
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(mut runner) = taken {
                    let result = close_steps(&mut runner, identity.as_ref(), &gate);
                    let _ = send.send((Some(runner), result));
                }
            })
    };
    if worker.is_err() {
        // No thread to close on: the close is made here, as it always was.
        let taken = cell
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        return match taken {
            Some(mut runner) => {
                let result = close_steps(&mut runner, identity.as_ref(), &gate);
                (Some(runner), result)
            }
            None => (
                None,
                Err("the close could not start; REPORT TO TECHNICIAN".into()),
            ),
        };
    }
    let mut told = false;
    loop {
        let now = Instant::now();
        let next = if told {
            soft
        } else {
            began + CLOSE_NOTICE_AFTER
        }
        .min(soft);
        match receive.recv_timeout(next.saturating_duration_since(now)) {
            Ok(closed) => return closed,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return (
                    None,
                    Err("the close ended without a result; REPORT TO TECHNICIAN".into()),
                );
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if Instant::now() >= soft {
            break;
        }
        if !told {
            told = true;
            eprintln!(
                "CLOSING: STILL WAITING FOR {}; THE CLOSE ENDS WITHIN {} S",
                gate.at().to_uppercase(),
                limit.as_secs()
            );
        }
    }
    let step = gate.at();
    if gate.abandon() {
        let given_up_after = began.elapsed();
        let text = format!(
            "the close was given up after {} s (limit {} s): {step} did not answer; the files written so far stay",
            given_up_after.as_secs(),
            limit.as_secs()
        );
        let end = identity.map_or(Ok(()), |identity| {
            let manifest = incomplete_manifest(&identity, step, given_up_after);
            let path = output.join("manifest.tsv");
            match crate::bounded_call::call_until(deadline, "manifest", move || {
                write_new(&path, manifest.as_bytes())
            }) {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => Err(error),
                Err(_) => Err("the manifest did not answer".to_owned()),
            }
        });
        let said = match end {
            Ok(()) => format!("{text}; manifest.tsv states the record incomplete"),
            Err(error) => format!("{text}; manifest.tsv was not written ({error})"),
        };
        eprintln!("CLOSE INCOMPLETE: {said}; REPORT TO TECHNICIAN");
        return (None, Err(format!("{said}; REPORT TO TECHNICIAN")));
    }
    // The manifest is being written: it gets what is left of the limit.
    match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(closed) => closed,
        Err(_) => {
            let said = format!(
                "the manifest did not finish within {} s ({} did not answer)",
                limit.as_secs(),
                gate.at()
            );
            eprintln!("CLOSE INCOMPLETE: {said}; REPORT TO TECHNICIAN");
            (None, Err(format!("{said}; REPORT TO TECHNICIAN")))
        }
    }
}

/// The manifest lines for what the archive writer did not do, whether or not it answered.
fn archive_manifest_lines(runner: &SessionRunner, archive_unfinished: u64) -> String {
    let mut lines = String::new();
    if archive_unfinished > 0 {
        lines.push_str(&format!(
            "archive_items_not_written\t{archive_unfinished}\n"
        ));
    }
    let (prefs_failed, prefs_reason) = runner.archive.prefs_failed();
    if prefs_failed > 0 {
        let reason: String = prefs_reason
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        lines.push_str(&format!(
            "preferences_not_saved\t{prefs_failed}\t{reason}\n"
        ));
    }
    if runner.archive.spill_failures() > 0 {
        lines.push_str(&format!(
            "operator_journal_log_failed\t{}\n",
            runner.archive.spill_failures()
        ));
    }
    lines
}

/// The manifest lines of a log that stopped before its session did: the stop, and that the file
/// beside the log that states it could not be written, when it could not.
pub(crate) fn stopped_log_lines(note: &crate::log_stop::StopNote, missing: Option<&str>) -> String {
    let mut lines = format!("{}\n", note.line());
    if let Some(reason) = missing {
        let reason: String = reason
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        lines.push_str(&format!("input_log_stop_file\tnot written\t{reason}\n"));
    }
    lines
}

/// Writes the marker of a session that closed in order, and syncs it with `directory`: `COMPLETE`,
/// which holds the manifest's hash, or, when the input log had stopped, a marker of another name
/// that says so behind the hash, since a session whose log is a part of it is not a complete record.
/// A marker that cannot be made whole is removed.
pub(crate) fn write_completion_marker(
    output: &Path,
    manifest: &[u8],
    stopped: Option<&crate::log_stop::StopNote>,
    directory: &fs::File,
) -> Result<(), String> {
    let mut complete = format!("{}\n", oa_sha256::to_hex(&oa_sha256::sha256(manifest)));
    let marker = match stopped {
        None => output.join("COMPLETE"),
        Some(note) => {
            complete.push_str(&format!("{}\n", note.line()));
            output.join(crate::log_stop::PARTIAL_MARKER)
        }
    };
    oa_sealed::refuse(&marker).map_err(|e| e.to_string())?;
    // seal-allow: create-new completion marker after path refusal; remove only this created file
    // if verification, write, fsync or parent-directory sync fails.
    let mut marker_file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&marker)
        .map_err(|e| format!("create completion marker: {e}"))?;
    let marker_result = oa_sealed::Sealed::production()
        .verify_open(&marker, &marker_file)
        .map_err(|e| e.to_string())
        .and_then(|_| {
            marker_file
                .write_all(complete.as_bytes())
                .map_err(|e| e.to_string())
        })
        .and_then(|_| marker_file.sync_all().map_err(|e| e.to_string()))
        .and_then(|_| directory.sync_all().map_err(|e| e.to_string()));
    drop(marker_file);
    if let Err(error) = marker_result {
        let _ = fs::remove_file(&marker);
        let _ = directory.sync_all();
        return Err(format!(
            "could not durably close operated session: {error}; REPORT TO TECHNICIAN"
        ));
    }
    Ok(())
}

/// The manifest a close that did not finish writes in place of the whole one: what the session
/// was, and that its record is incomplete, with the call it was at and how long the close had run
/// when it was given up.
fn incomplete_manifest(
    identity: &CloseIdentity,
    step: &str,
    given_up_after: std::time::Duration,
) -> String {
    let mut text = format!(
        "OA_OPERATED_MANIFEST\t1\nmode\t{}\ninput_sha256\t{}\nmodel_sha256\t{}\nexecutable_sha256\t{}\nsettings\tsettings.tsv\t{}\nscript_sha256\t{}\n",
        identity.mode.word(),
        oa_sha256::to_hex(&identity.input_sha),
        oa_sha256::to_hex(&identity.model_sha),
        oa_sha256::to_hex(&identity.executable_sha),
        oa_sha256::to_hex(&identity.settings_sha),
        oa_sha256::to_hex(&identity.script_sha),
    );
    if let Some(path) = identity.log_path.as_ref() {
        // The log's identity is not taken: the close was given up before it could be.
        text.push_str(&format!(
            "{}{}\t-\t-\n",
            crate::input_log_file::INPUT_LOG_MARK,
            log_file_name(path)
        ));
    }
    if let Some(note) = identity.log_stopped.as_ref() {
        text.push_str(&format!("{}\n", note.line()));
    }
    text.push_str(&format!(
        "close_incomplete\t{step}\tdid not answer; the close was given up after {} s\n",
        given_up_after.as_secs()
    ));
    text
}

/// The file name of an input log, which is how the manifest names it.
pub(crate) fn log_file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// The manifest line that names the input log with its length and the hash of its two ends
/// ([`crate::input_log_identity`]), so that the log and the manifest can be told to belong to one
/// another; `-` for both when the log could not be read. It names the log and does not check its
/// contents: the replay and the entry chain do that.
pub(crate) fn input_log_line(path: &Path) -> String {
    let identity =
        crate::input_log_identity::log_identity(path).unwrap_or_else(|_| "-\t-".to_owned());
    format!(
        "{}{}\t{identity}\n",
        crate::input_log_file::INPUT_LOG_MARK,
        log_file_name(path)
    )
}

fn close_output(
    runner: &mut SessionRunner,
    identity: &CloseIdentity,
    gate: &CloseGate,
) -> Result<(), String> {
    let CloseIdentity {
        input_sha,
        model_sha,
        executable_sha,
        script_sha,
        ..
    } = *identity;
    let archive_unfinished = drain_archive(runner, gate)?;
    gate.step("processor report")?;
    write_processor_report(
        &runner.output.join("processor-report.tsv"),
        runner.processor_report.as_bytes(),
    )?;
    gate.step("operator journal")?;
    write_new(
        &runner.output.join("operator.tsv"),
        operator_journal_bytes(&runner.journal),
    )?;
    let mut manifest = format!("OA_OPERATED_MANIFEST\t1\nmode\t{}\ninput_sha256\t{}\nmodel_sha256\t{}\nexecutable_sha256\t{}\nsettings\tsettings.tsv\t{}\noperator_journal\toperator.tsv\t{}\nprocessor_report\tprocessor-report.tsv\t{}\nscript_sha256\t{}\n",
        identity.mode.word(),
        oa_sha256::to_hex(&input_sha), oa_sha256::to_hex(&model_sha), oa_sha256::to_hex(&executable_sha),
        oa_sha256::to_hex(&runner.settings_sha256),
        oa_sha256::to_hex(&oa_sha256::sha256(operator_journal_bytes(&runner.journal))),
        oa_sha256::to_hex(&oa_sha256::sha256(runner.processor_report.as_bytes())),
        oa_sha256::to_hex(&script_sha));
    // A session longer than the journal's window: the rows moved out are in the log, which is
    // named here with its hash; operator.tsv holds the newest window.
    if let Some((log_path, rows, bytes)) = runner.journal.moved() {
        gate.step("operator journal log")?;
        let file = oa_sealed::open(log_path).map_err(|e| format!("{}: {e}", log_path.display()))?;
        let hash = oa_sha256::sha256_reader(file).map_err(|e| e.to_string())?;
        manifest.push_str(&format!(
            "operator_journal_log\t{}\t{}\t{rows}\t{bytes}\n",
            crate::operator_journal::JOURNAL_LOG_FILE,
            oa_sha256::to_hex(&hash)
        ));
    }
    if let Some(path) = identity.log_path.as_ref() {
        gate.step("input log hash")?;
        manifest.push_str(&input_log_line(path));
    }
    if let Some((note, missing)) = runner.log_stopped.as_ref() {
        manifest.push_str(&stopped_log_lines(note, missing.as_deref()));
    }
    manifest.push_str(&archive_manifest_lines(runner, archive_unfinished));
    let audit_path = runner.output.join(ENTRY_AUDIT_FILE);
    // A gap still open is closed by a last marker if the log takes one; what is lost, and any
    // gap that stays open, is in the manifest (the exit leaves no other record of it). The marker
    // moves the end of the chain, so the final position is named and carried by the runtime.
    if let Some(checkpoint) = crate::runtime::regional_entry_checkpoint(&runner.runtime) {
        gate.step("entry chain")?;
        let close = crate::entry_audit::close_chain(&audit_path, checkpoint);
        if close.lost_total > 0 {
            manifest.push_str(&format!("entry_audit_lost\t{}\n", close.lost_total));
        }
        if close.gap.alarm() {
            manifest.push_str(&format!(
                "entry_audit_open_gap\t{}\t{}\t{}\n",
                close.gap.lost(),
                close.gap.first_ns(),
                close.gap.last_ns()
            ));
        }
        if close.checkpoint != checkpoint {
            crate::runtime::regional_set_entry_checkpoint(&mut runner.runtime, close.checkpoint);
            manifest.push_str(&format!(
                "entry_audit_final\t{}\t{}\n",
                close.checkpoint.count,
                oa_sha256::to_hex(&close.checkpoint.tail)
            ));
        }
    }
    let baro_expired = crate::runtime::regional_baro_expired(&runner.runtime);
    if baro_expired > 0 {
        manifest.push_str(&format!("baro_evidence_expired\t{baro_expired}\n"));
    }
    let ended_rows = crate::runtime::regional_ended_rows(&runner.runtime);
    if ended_rows > 0 {
        manifest.push_str(&format!("rows_of_ended_tracks\t{ended_rows}\n"));
    }
    let uncounted = crate::entry_audit::uncounted_losses();
    if uncounted > 0 {
        manifest.push_str(&format!("entry_audit_uncounted\t{uncounted}\n"));
    }
    if audit_path.exists() {
        gate.step("entry chain hash")?;
        // Streamed: the chain has no size limit and is never held whole in memory.
        let (audit_file, _) =
            oa_sealed::open_regular(&audit_path).map_err(|e| format!("guarded input: {e}"))?;
        let audit_hash = oa_sha256::sha256_reader(audit_file).map_err(|e| e.to_string())?;
        manifest.push_str(&format!(
            "entry_audit\t{ENTRY_AUDIT_FILE}\t{}\n",
            oa_sha256::to_hex(&audit_hash)
        ));
    }
    // Refusals that never reached the refusal record: told, not hidden.
    let refusals_lost = runner
        .refusal_writer
        .as_ref()
        .map_or(0, crate::refusal_writer::RefusalWriter::lost);
    if refusals_lost > 0 {
        manifest.push_str(&format!("refusal_audit_lost\t{refusals_lost}\n"));
    }
    // The refusal record, when a refusal was made with a position set; not part of any replay.
    let refusal_path = runner.output.join(REFUSAL_AUDIT_FILE);
    if refusal_path.exists() {
        gate.step("refusal record hash")?;
        let (refusal_file, _) =
            oa_sealed::open_regular(&refusal_path).map_err(|e| format!("guarded input: {e}"))?;
        let refusal_hash = oa_sha256::sha256_reader(refusal_file).map_err(|e| e.to_string())?;
        manifest.push_str(&format!(
            "refusal_audit\t{REFUSAL_AUDIT_FILE}\t{}\n",
            oa_sha256::to_hex(&refusal_hash)
        ));
    }
    gate.step("frames")?;
    manifest.push_str(&runner.frames.manifest()?);
    // A file whose call at the close did not return is named in the manifest: the record is
    // stated incomplete, and no completion marker follows it.
    for name in &runner.close_unanswered {
        manifest.push_str(&format!("close_incomplete\t{name}\tdid not answer\n"));
    }
    gate.commit()?;
    write_new(&runner.output.join("manifest.tsv"), manifest.as_bytes())?;
    let directory = oa_sealed::open(&runner.output).map_err(|e| e.to_string())?;
    directory.sync_all().map_err(|e| e.to_string())?;
    if let Some(left_out) = say_close_left_out(runner) {
        return Err(format!(
            "the close is incomplete: {} did not answer; manifest.tsv says so and no completion marker was written; REPORT TO TECHNICIAN",
            left_out
        ));
    }
    gate.step("completion marker")?;
    let stopped = runner.log_stopped.as_ref().map(|(note, _)| note);
    write_completion_marker(&runner.output, manifest.as_bytes(), stopped, &directory)?;
    if let Some(note) = stopped {
        eprintln!(
            "THE SESSION CLOSED AND ITS INPUT LOG IS PARTIAL: {}; REPORT TO TECHNICIAN",
            note.text()
        );
    }
    Ok(())
}

/// Performs one explicit package inventory check after operation has stopped advancing frames.
fn finish_processor_inventory(runner: &mut SessionRunner) -> Result<(), String> {
    if let Some(activation) = runner.local_activation.as_ref() {
        let report = crate::processor_inventory::check_active_runtime_adaptation(
            &runner.runtime,
            activation,
            crate::processor_inventory::observed_unix_time_ns(),
        )
        .map_err(str::to_owned)?;
        runner
            .processor_report
            .push_str(&oa_adapt::local_inventory::render_processor_report_tsv(
                "ON_DEMAND",
                &report,
            ));
        write_processor_report(
            &runner.output.join("processor-report.tsv"),
            runner.processor_report.as_bytes(),
        )?;
        if report.status != oa_adapt::local_inventory::LocalInventoryStatus::Match {
            return Err("issued adaptation on-demand verification found a mismatch; loaded model was retained and no completion marker was written; REPORT TO TECHNICIAN".into());
        }
    }
    Ok(())
}

fn write_processor_report(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_PROCESSOR_REPORT_BYTES {
        return Err("processor report exceeds 1 MiB bound; REPORT TO TECHNICIAN".into());
    }
    write_new(path, bytes)
}

/// What a session reads at its start: its recording and the rows set aside from it, or the
/// scenario of a training session and its simulator.
struct StartInput {
    sha256: [u8; 32],
    batches: Vec<RecordedBatch>,
    set_aside: SetAsideRows,
    trainer: Option<crate::training::Trainer>,
}

/// Reads the input of a session and declares it to the check that keeps training and live
/// traffic apart (OA-TRN-005, OA-TRN-008): a training session reads its scenario and no
/// recording, and a live session refuses a recording the simulator wrote, each with a reason.
fn start_input(input: &Path, files: &ConsoleFiles<'_>) -> Result<StartInput, String> {
    if let Some(scenario) = files.training {
        // A recording given with a scenario is a live input in training: refused, never read. So
        // are a weather directory, and a preferences file, which training would write and a live
        // session then take.
        let given = Some(input).filter(|p| !p.as_os_str().is_empty());
        admit_training_start(given, files.weather.is_some(), files.preferences)?;
        let bytes = crate::cli::read_guarded(scenario, crate::training::MAX_SCENARIO_BYTES)
            .map_err(|e| format!("{}: {e}", scenario.display()))?;
        let parsed = crate::training::parse_scenario(&bytes)
            .map_err(|e| format!("{}: {e}", scenario.display()))?;
        return Ok(StartInput {
            sha256: oa_sha256::sha256(&bytes),
            batches: Vec::new(),
            set_aside: SetAsideRows::default(),
            trainer: Some(crate::training::Trainer::new(&parsed)),
        });
    }
    let bytes = crate::cli::read_guarded(input, MAX_RECORDING_BYTES)?;
    // The file is named in the refusal; the parse below refuses the same bytes without a name.
    crate::training::live_recording_bytes(&bytes, &format!("--input {}", input.display()))?;
    let mut set_aside = SetAsideRows::default();
    let batches = parse_recording_set_aside(&bytes, &mut set_aside)?;
    Ok(StartInput {
        sha256: oa_sha256::sha256(&bytes),
        batches,
        set_aside,
        trainer: None,
    })
}

/// Headless recorded-session runner. Logical frames and pixels are deterministic; receipt-time
/// action journal clocks intentionally make complete bundle bytes vary by run.
pub fn run_script_session(
    input: &Path,
    output: &Path,
    model_source: &crate::cli::ModelSource,
    script: &Path,
    input_log: Option<&Path>,
) -> Result<(), String> {
    run_script_session_with_holds(input, output, model_source, script, input_log, None)
}

/// The controller registry and the preference file a run was given (OA-FLT-066).
// A7.2: cold struct, size guard waived; one per run.
pub(crate) struct SignInSetup {
    registry: crate::signin::ControllerRegistry,
    preferences: Option<PathBuf>,
}

/// The console's own view of sign-in: the registry, where the preferences are kept and what was
/// read from there at the start (the reason when it could not be read).
struct SignInConsole {
    path: Option<PathBuf>,
    file: Result<crate::signin::PreferenceFile, String>,
}

impl SignInConsole {
    fn new(setup: &SignInSetup) -> Self {
        let file = match setup.preferences.as_deref() {
            None => Ok(crate::signin::PreferenceFile::default()),
            Some(path) => read_preferences(path, &setup.registry),
        };
        Self {
            path: setup.preferences.clone(),
            file,
        }
    }
}

/// The preference file, read through the guard and checked. A file that is not there yet is an
/// empty one (the first sign-out creates it); one that cannot be read or does not parse is the
/// reason, naming the line.
fn read_preferences(
    path: &Path,
    registry: &crate::signin::ControllerRegistry,
) -> Result<crate::signin::PreferenceFile, String> {
    oa_sealed::refuse(path)?;
    if !path.try_exists().is_ok_and(|exists| exists) {
        return Ok(crate::signin::PreferenceFile::default());
    }
    let bytes = crate::cli::read_guarded(path, crate::signin::MAX_PREFERENCE_BYTES)?;
    crate::signin::parse_preferences(&bytes, registry)
}

/// The controller registry the caller named, read through the guard and checked, with the
/// preference file's path, or none. A preference file with no registry is refused.
fn load_signin(files: &ConsoleFiles<'_>) -> Result<Option<SignInSetup>, String> {
    let Some(path) = files.controllers else {
        if files.preferences.is_some() {
            return Err("--preferences needs --controllers".into());
        }
        return Ok(None);
    };
    let bytes = crate::cli::read_guarded(path, crate::signin::MAX_REGISTRY_BYTES)?;
    Ok(Some(SignInSetup {
        registry: crate::signin::parse_registry(&bytes)?,
        preferences: files.preferences.map(Path::to_path_buf),
    }))
}

/// The sector config the caller named, read through the guard and checked, or none.
fn load_sector_config(path: Option<&Path>) -> Result<Option<crate::sectors::SectorConfig>, String> {
    path.map(|path| {
        let bytes = crate::cli::read_guarded(path, crate::sectors::MAX_CONFIG_BYTES)?;
        crate::sectors::parse_config(&bytes).map_err(|e| format!("{}: {e}", path.display()))
    })
    .transpose()
}

/// The code bank file the caller named, read once through the guard and checked, or none.
fn load_code_bank(
    path: Option<&Path>,
) -> Result<Option<crate::code_bank_session::CodeBankConfig>, String> {
    path.map(|path| {
        let bytes = crate::cli::read_guarded(path, crate::code_bank_session::MAX_BANK_BYTES)?;
        crate::code_bank_session::parse_bank_file(&bytes)
            .map_err(|e| format!("{}: {e}", path.display()))
    })
    .transpose()
}

/// The special use area file the caller named, read once through the guard and checked, or none.
fn load_sua(path: Option<&Path>) -> Result<Option<crate::sua::SuaConfig>, String> {
    path.map(|path| {
        let bytes = crate::cli::read_guarded(path, crate::sua::MAX_FILE_BYTES)?;
        crate::sua::parse_file(&bytes).map_err(|e| format!("{}: {e}", path.display()))
    })
    .transpose()
}

/// The auto-acquisition area file the caller named, read once through the guard and checked, or
/// none.
fn load_acquisition(
    path: Option<&Path>,
) -> Result<Option<crate::track_control::AcqConfig>, String> {
    path.map(|path| {
        let bytes = crate::cli::read_guarded(path, crate::track_control::MAX_FILE_BYTES)?;
        crate::track_control::parse_file(&bytes).map_err(|e| format!("{}: {e}", path.display()))
    })
    .transpose()
}

/// The terrain volume file the caller named, read once through the guard and checked, or none.
fn load_terrain_volumes(
    path: Option<&Path>,
) -> Result<Option<crate::terrain_volumes::TerrainVolumesConfig>, String> {
    path.map(|path| {
        let bytes = crate::cli::read_guarded(path, crate::terrain_volumes::MAX_VOLUMES_BYTES)?;
        crate::terrain_volumes::parse_volumes_file(&bytes)
            .map_err(|e| format!("{}: {e}", path.display()))
    })
    .transpose()
}

/// As [`run_script_session`], with the caller's hold limits when it gave them.
pub fn run_script_session_with_holds(
    input: &Path,
    output: &Path,
    model_source: &crate::cli::ModelSource,
    script: &Path,
    input_log: Option<&Path>,
    holds: Option<oa_hold::Config>,
) -> Result<(), String> {
    run_script_session_with_sectors(input, output, model_source, script, input_log, holds, None)
}

/// As [`run_script_session_with_holds`], with the caller's sector config file when it gave one.
pub fn run_script_session_with_sectors(
    input: &Path,
    output: &Path,
    model_source: &crate::cli::ModelSource,
    script: &Path,
    input_log: Option<&Path>,
    holds: Option<oa_hold::Config>,
    sector_config: Option<&Path>,
) -> Result<(), String> {
    let files = ConsoleFiles {
        sector_config,
        code_bank: None,
        ..ConsoleFiles::default()
    };
    run_script_session_with_files(
        input,
        output,
        model_source,
        script,
        input_log,
        holds,
        &files,
    )
}

/// As [`run_script_session_with_sectors`], with the sector config and code bank files it gave.
pub fn run_script_session_with_files(
    input: &Path,
    output: &Path,
    model_source: &crate::cli::ModelSource,
    script: &Path,
    input_log: Option<&Path>,
    holds: Option<oa_hold::Config>,
    files: &ConsoleFiles<'_>,
) -> Result<(), String> {
    let sectors = load_sector_config(files.sector_config)?;
    let code_bank = load_code_bank(files.code_bank)?;
    let sua = load_sua(files.sua_file)?;
    let acquisition = load_acquisition(files.acquisition_file)?;
    let terrain_volumes = load_terrain_volumes(files.terrain_volumes)?;
    let signin = load_signin(files)?;
    let started = start_input(input, files)?;
    let input_sha = started.sha256;
    let script_bytes = crate::cli::read_guarded(script, MAX_SCRIPT_BYTES)?;
    let script_sha = oa_sha256::sha256(&script_bytes);
    let actions = parse_actions(&script_bytes).map_err(|e| format!("{}: {e}", script.display()))?;
    let (mut runner, model_sha, executable_sha) = init_runner_with_holds(
        output,
        model_source,
        started.batches,
        input_log,
        holds,
        Loaded {
            sectors: sectors.as_ref(),
            code_bank: code_bank.as_ref(),
            sua: sua.as_ref(),
            acquisition: acquisition.as_ref(),
            terrain_volumes: terrain_volumes.as_ref(),
            signin: signin.as_ref(),
            scope: files.scope,
            defer_entries: false,
            training: started.trainer.is_some(),
        },
    )?;
    runner.set_aside = started.set_aside;
    runner.trainer = started.trainer;
    runner.start_weather(files.weather, true)?;
    runner.power = files
        .power_status
        .map(|dir| crate::power_status::PowerWatch::new(dir.to_path_buf()));
    // A script runs as fast as it is driven and has no picture to keep live: a full queue of the
    // archive writer is waited out, as the input log's is, and no frame file is lost to speed.
    runner.archive.set_unpaced();
    // A script has no operator to see a recording mark: its audit sync runs in the step, so a
    // command's row is its result and the journal does not depend on the speed of the disk.
    if let Some(log) = runner.log.as_mut() {
        log.sync_beside_step();
    }
    let result = (|| {
        for action in actions {
            let quit = runner.action(action, clock_stamp(runner.wall_start)?)?;
            if quit {
                break;
            }
        }
        if runner.current_frame.is_none() {
            return Err("operated session completed no frame; REPORT TO TECHNICIAN".into());
        }
        if !runner.queue.is_empty() {
            return Err("operated session ends with queued commands; enter NEXT first".into());
        }
        if runner.input_loss_unresolved {
            return Err(
                "operated session ends with unresolved input loss; REPORT TO TECHNICIAN".into(),
            );
        }
        Ok(())
    })();
    if let Err(error) = result {
        // The same close as for any error: the entries, the log and the archive writer are waited
        // for within the limit and the journal is written, and no manifest.
        return Err(with_close_result(error, close_session(runner, None)));
    }
    let inventory = finish_processor_inventory(&mut runner);
    if let Err(error) = inventory {
        // The log is closed as for any other error that ends the run.
        return Err(with_close_result(error, close_session(runner, None)));
    }
    let identity = CloseIdentity::new(&runner, input_sha, model_sha, executable_sha, script_sha);
    close_session(runner, Some(identity)).1
}

/// Clears `buffer` (a native frame of `width` by `height` pixels) and copies the regional frame,
/// `scope` pixels wide and high, into its centre, as the console does before every present. A
/// scope of the display's own size is copied whole. Only the bytes outside the copied rows are
/// cleared, so a frame of the display's own size is written once.
pub(crate) fn centre_into_native(
    pixels: &[u8],
    scope: (u32, u32),
    buffer: &mut [u8],
    width: u32,
    height: u32,
) -> Result<(), String> {
    let (scope_width, scope_height) = scope;
    let row_bytes = usize::try_from(
        scope_width
            .checked_mul(4)
            .ok_or("frame row overflow; REPORT TO TECHNICIAN")?,
    )
    .map_err(|_| "frame row width")?;
    let dst_stride = usize::try_from(
        width
            .checked_mul(4)
            .ok_or("native row overflow; REPORT TO TECHNICIAN")?,
    )
    .map_err(|_| "native row width")?;
    let rows = usize::try_from(scope_height).map_err(|_| "frame height")?;
    let expected = row_bytes
        .checked_mul(rows)
        .ok_or("source frame overflow; REPORT TO TECHNICIAN")?;
    if pixels.len() != expected {
        return Err("regional pixel buffer has unexpected size; REPORT TO TECHNICIAN".into());
    }
    let x = usize::try_from(
        width
            .checked_sub(scope_width)
            .ok_or("native frame narrower than the regional frame; choose a larger display mode")?
            / 2,
    )
    .map_err(|_| "native x offset")?
    .checked_mul(4)
    .ok_or("native x byte offset overflow; REPORT TO TECHNICIAN")?;
    let y = usize::try_from(
        height
            .checked_sub(scope_height)
            .ok_or("native frame shorter than the regional frame; choose a larger display mode")?
            / 2,
    )
    .map_err(|_| "native y offset")?;
    // The bytes before each copied row, from the end of the one before, are cleared as the rows
    // are copied, and the bytes after the last.
    let mut cleared_to = 0usize;
    for row in 0..rows {
        let src_start = row
            .checked_mul(row_bytes)
            .ok_or("source row offset overflow; REPORT TO TECHNICIAN")?;
        let dst_start = (y + row)
            .checked_mul(dst_stride)
            .and_then(|v| v.checked_add(x))
            .ok_or("native row offset overflow; REPORT TO TECHNICIAN")?;
        let src = pixels
            .get(src_start..src_start + row_bytes)
            .ok_or("source row outside frame; REPORT TO TECHNICIAN")?;
        buffer
            .get_mut(cleared_to..dst_start)
            .ok_or("native row outside buffer; REPORT TO TECHNICIAN")?
            .fill(0);
        let dst = buffer
            .get_mut(dst_start..dst_start + row_bytes)
            .ok_or("native row outside buffer; REPORT TO TECHNICIAN")?;
        dst.copy_from_slice(src);
        cleared_to = dst_start + row_bytes;
    }
    buffer
        .get_mut(cleared_to..)
        .ok_or("native row outside buffer; REPORT TO TECHNICIAN")?
        .fill(0);
    Ok(())
}

fn present_native(
    display: &mut oa_display_present::KmsDisplay,
    runtime: &RegionalRuntime,
    buffer: &mut [u8],
    width: u32,
    height: u32,
) -> Result<(), String> {
    if display.lifecycle() != oa_display_present::KmsLifecycle::Active {
        return Ok(());
    }
    let pixels = regional_pixels(runtime)?;
    let spec = regional_frame_spec(runtime)?;
    centre_into_native(pixels, (spec.width, spec.height), buffer, width, height)?;
    display
        .present(oa_display_present::PixelFrame {
            pixels: buffer,
            width,
            height,
            stride: width * 4,
        })
        .map_err(|e| format!("KMS present: {e:?}"))
}

fn key_ascii(event: oa_display_present::InputEvent, shifted: bool) -> Option<char> {
    if event.kind != oa_display_present::EV_KEY {
        return None;
    }
    let code = event.code;
    let letter = match code {
        16 => 'Q',
        17 => 'W',
        18 => 'E',
        19 => 'R',
        20 => 'T',
        21 => 'Y',
        22 => 'U',
        23 => 'I',
        24 => 'O',
        25 => 'P',
        30 => 'A',
        31 => 'S',
        32 => 'D',
        33 => 'F',
        34 => 'G',
        35 => 'H',
        36 => 'J',
        37 => 'K',
        38 => 'L',
        44 => 'Z',
        45 => 'X',
        46 => 'C',
        47 => 'V',
        48 => 'B',
        49 => 'N',
        50 => 'M',
        _ => {
            return match code {
                57 => Some(' '),
                12 if shifted => Some('_'),
                12 => Some('-'),
                2 => Some('1'),
                3 => Some('2'),
                4 => Some('3'),
                5 => Some('4'),
                6 => Some('5'),
                7 => Some('6'),
                8 => Some('7'),
                9 => Some('8'),
                10 => Some('9'),
                11 => Some('0'),
                _ => None,
            }
        }
    };
    Some(letter)
}

/// True when the confirming entry still has the flight and generation the take was armed on.
/// A library's reason as the console row gives it: one that has a next action of its own (after a
/// semicolon) as it is, any other sent to the technician (OA-REG-102).
fn with_next_action(reason: &str) -> String {
    if reason.contains("; ") {
        reason.to_owned()
    } else {
        format!("{reason}; REPORT TO TECHNICIAN")
    }
}

fn take_matches(selected: Option<SelectedTarget>, take: &PendingTake) -> bool {
    selected.is_some_and(|selected| {
        selected.identity == take.identity && selected.view.generation == take.generation
    })
}

fn usable_key_edge(event: oa_display_present::InputEvent, shift: bool) -> bool {
    event.kind == oa_display_present::EV_KEY
        && ((matches!(event.code, 42 | 54) && event.value == 0)
            || (oa_display_present::input_event_is_action_press(event)
                && (matches!(event.code, 1 | 14 | 28 | 42 | 54)
                    || key_ascii(event, shift).is_some())))
}

fn submit_line(
    runner: &mut SessionRunner,
    line: &mut String,
    stamp: ClockStamp,
) -> Result<bool, String> {
    let command = core::mem::take(line);
    // The words of the pilot are told to the simulated pilot, not made a request of the engine.
    let words: Vec<&str> = command.split_ascii_whitespace().collect();
    if let Some(word) = crate::training::read_pilot(&words) {
        return runner.pilot_entry(word, stamp);
    }
    // The reference console reads the typed line with the grammar into a request and makes that
    // request; an empty line is the bare Enter key, the second entry that confirms a pending take.
    let (position, principal) = runner.console_claim();
    let display_seq = runner.next_action.saturating_add(1);
    let parsed = if command.trim().is_empty() {
        Ok(crate::entry_request::request_for(
            &Action::Enter,
            display_seq,
            position,
            principal,
        ))
    } else {
        crate::entry_request::parse_request(&command, display_seq, position, principal)
    };
    let request = match parsed {
        Ok(request) => request,
        Err(reason) => {
            runner.reject_input(&reason, stamp)?;
            return Ok(false);
        }
    };
    runner.request(&request, stamp)
}

/// Native single-thread owner loop. Use only from a dedicated process that exits on every
/// returned error: a failed CRTC/VT restoration can require process termination.
pub fn run_device_session(
    input: &Path,
    output: &Path,
    model_source: &crate::cli::ModelSource,
    device: &NativeConsoleConfig<'_>,
    input_log: Option<&Path>,
) -> Result<(), String> {
    run_device_session_with_holds(input, output, model_source, device, input_log, None)
}

/// As [`run_device_session`], with the caller's hold limits when it gave them.
pub fn run_device_session_with_holds(
    input: &Path,
    output: &Path,
    model_source: &crate::cli::ModelSource,
    device: &NativeConsoleConfig<'_>,
    input_log: Option<&Path>,
    holds: Option<oa_hold::Config>,
) -> Result<(), String> {
    run_device_session_with_sectors(input, output, model_source, device, input_log, holds, None)
}

/// As [`run_device_session_with_holds`], with the caller's sector config file when it gave one.
pub fn run_device_session_with_sectors(
    input: &Path,
    output: &Path,
    model_source: &crate::cli::ModelSource,
    device: &NativeConsoleConfig<'_>,
    input_log: Option<&Path>,
    holds: Option<oa_hold::Config>,
    sector_config: Option<&Path>,
) -> Result<(), String> {
    let files = ConsoleFiles {
        sector_config,
        code_bank: None,
        ..ConsoleFiles::default()
    };
    run_device_session_with_files(
        input,
        output,
        model_source,
        device,
        input_log,
        holds,
        &files,
    )
}

/// As [`run_device_session_with_sectors`], with the sector config and code bank files it gave.
pub fn run_device_session_with_files(
    input: &Path,
    output: &Path,
    model_source: &crate::cli::ModelSource,
    device: &NativeConsoleConfig<'_>,
    input_log: Option<&Path>,
    holds: Option<oa_hold::Config>,
    files: &ConsoleFiles<'_>,
) -> Result<(), String> {
    let sectors = load_sector_config(files.sector_config)?;
    let code_bank = load_code_bank(files.code_bank)?;
    let sua = load_sua(files.sua_file)?;
    let acquisition = load_acquisition(files.acquisition_file)?;
    let terrain_volumes = load_terrain_volumes(files.terrain_volumes)?;
    let signin = load_signin(files)?;
    let NativeConsoleConfig {
        drm,
        tty,
        connector,
        input_device,
        idle_limit_seconds,
    } = *device;
    if idle_limit_seconds == 0 || idle_limit_seconds > NATIVE_IDLE_LIMIT_SECONDS {
        return Err("native idle limit must be 1..=300 seconds".into());
    }
    let started = start_input(input, files)?;
    let input_sha = started.sha256;
    // A session with a controller in front of it always has an input log, for the entries are
    // recorded off its loop and settled by it: with none named it writes one in its output
    // directory, under a fixed name, and says so. If the log cannot be created the session does
    // not start (see `init_runner_with_holds`).
    // A training session's own name keeps its log apart from a live session's (OA-TRN-010).
    let default_log = if started.trainer.is_some() {
        TRAINING_LOG_FILE
    } else {
        DEVICE_LOG_FILE
    };
    let log_path = input_log.map_or_else(|| output.join(default_log), Path::to_path_buf);
    if input_log.is_none() {
        eprintln!(
            "oa-regional-console: no --input-log named; the input log is {} (--input-log names another place)",
            log_path.display()
        );
    }
    // The display is opened first: the scope is drawn at its size (OA-REG-089), which the runtime
    // is built for. A refusal from here on closes it explicitly.
    let mut display = oa_display_present::open_kms(drm, tty, connector)
        .map_err(|e| format!("KMS open: {e:?}"))?;
    let scope = match console_scope_size(files.scope, display.dimensions()) {
        Ok(scope) => scope,
        Err(error) => {
            let _ = display.close();
            return Err(error);
        }
    };
    let init = init_runner_with_holds(
        output,
        model_source,
        started.batches,
        Some(&log_path),
        holds,
        Loaded {
            sectors: sectors.as_ref(),
            code_bank: code_bank.as_ref(),
            sua: sua.as_ref(),
            acquisition: acquisition.as_ref(),
            terrain_volumes: terrain_volumes.as_ref(),
            signin: signin.as_ref(),
            scope: Some(scope),
            defer_entries: true,
            training: started.trainer.is_some(),
        },
    );
    let (mut runner, model_sha, executable_sha) = match init {
        Ok(init) => init,
        Err(error) => {
            let _ = display.close();
            return Err(error);
        }
    };
    runner.set_aside = started.set_aside;
    runner.trainer = started.trainer;
    // A live console never waits for the reading thread.
    runner.start_weather(files.weather, false)?;
    runner.power = Some(crate::power_status::PowerWatch::new(
        files.power_status.map_or_else(
            || PathBuf::from(crate::power_status::DEFAULT_DIR),
            Path::to_path_buf,
        ),
    ));
    // Include every post-acquisition initialization path in explicit cleanup; Drop is only
    // a fallback and cannot report a failed restore to the dedicated owner process.
    let operation = (|| {
        let mut evdev = oa_display_present::open_evdev(input_device)
            .map_err(|e| format!("evdev open: {e:?}"))?;
        let start = Instant::now();
        let initial_input = evdev
            .resynchronize(1024, 1000)
            .map_err(|e| format!("initial input resynchronization: {e:?}"))?;
        let initial_stamp = clock_stamp(start)?;
        operator_journal_push(
            &mut runner.journal,
            format!(
                "INPUT_RESYNC_INITIAL\t{}\t{}\t{}\t{}\n",
                initial_input.discarded_records,
                initial_input.relative_motion_lost,
                oa_sha256::to_hex(&input_snapshot_key_sha256(&initial_input)),
                initial_stamp.monotonic_ns
            ),
        )?;
        let (width, height) = display.dimensions();
        let bytes = usize::try_from(
            width
                .checked_mul(4)
                .and_then(|stride| stride.checked_mul(height))
                .ok_or("native buffer size overflow; REPORT TO TECHNICIAN")?,
        )
        .map_err(|_| "native buffer size width")?;
        if bytes == 0
            || bytes > MAX_NATIVE_BUFFER_BYTES
            || bytes > oa_display_present::MAX_FRAME_BYTES
        {
            return Err("selected KMS mode exceeds the bounded native frame buffer; choose a smaller display mode".into());
        }
        let mut pixels = vec![0u8; bytes];
        display.start().map_err(|e| format!("KMS start: {e:?}"))?;
        // Start presents a zeroed frame. The regional view appears only after the first receipt.
        let mut last_input = Instant::now();
        let mut line = String::with_capacity(MAX_ACTION_BYTES);
        let mut shift = false;
        let mut quit = false;
        let mut was_active = true;
        let mut inactive_discarded = 0u32;
        let mut native_polls = NativePolls::default();
        let mut records_since_present = 0u32;
        // The digest of a control redraw is taken after the frame is shown, as the response run
        // measures; the evidence and the journal are the same bytes either way.
        runner.defer_digests()?;
        let result = (|| {
            while !quit {
                if native_polls.exhausted() {
                    return Err(
                        "native console polling rate exceeded its bound; start the console again"
                            .into(),
                    );
                }
                if last_input.elapsed().as_secs() >= idle_limit_seconds {
                    return Err("native console idle limit reached; start the console again".into());
                }
                display
                    .service_vt(first_vt_wait_ms(display.lifecycle()))
                    .map_err(|e| format!("VT service: {e:?}"))?;
                if display.must_terminate_owner() {
                    return Err("KMS owner must terminate after a faulted VT transition; REPORT TO TECHNICIAN".into());
                }
                let active = device_actions_enabled(display.lifecycle());
                if !active {
                    // An inactive pass always waited on the signal fd, so it is charged as before.
                    native_polls.charge(start.elapsed().as_millis() as u64);
                    if was_active {
                        let discarded_commands = runner.queue.len();
                        let pending_bytes = line.len();
                        runner.queue.clear();
                        runner.selected = None;
                        runner.actor = None;
                        line.clear();
                        shift = false;
                        runner.input_loss_unresolved = true;
                        let clear_digest = if runner.current_frame.is_some() {
                            runner.clear_selection_event("VT_RELEASE", false)?
                        } else {
                            None
                        };
                        let stamp = clock_stamp(start)?;
                        let cutoff = runner
                            .current_frame
                            .as_ref()
                            .map_or(0, |frame| frame.surveillance.time_ns);
                        runner.journal_event(format!("VT_RELEASE\t{discarded_commands}\t{pending_bytes}\t{cutoff}\t{}\t{}\t{}\n",
                        inactive_discarded, stamp.wall_ms, stamp.monotonic_ns))?;
                        if let Some(digest) = clear_digest {
                            runner.journal_event(format!(
                                "VT_CLEAR_SELECTION\t{}\n",
                                oa_sha256::to_hex(&digest)
                            ))?;
                        }
                        was_active = false;
                    }
                    match evdev.read_record(25) {
                        Ok(_) => {
                            inactive_discarded = inactive_discarded.checked_add(1).ok_or(
                                "inactive input discard counter overflow; REPORT TO TECHNICIAN",
                            )?
                        }
                        Err(error) if is_idle_input_timeout(&error) => {}
                        Err(error) => {
                            return Err(format!(
                                "evdev input while VT inactive: {error:?}; REPORT TO TECHNICIAN"
                            ))
                        }
                    }
                    continue;
                }
                if !was_active {
                    let snapshot = evdev
                        .resynchronize(1024, 1000)
                        .map_err(|e| format!("VT reacquire input resynchronization: {e:?}"))?;
                    line.clear();
                    shift = false;
                    runner.input_loss_unresolved = false;
                    let stamp = clock_stamp(start)?;
                    let cutoff = runner
                        .current_frame
                        .as_ref()
                        .map_or(0, |frame| frame.surveillance.time_ns);
                    runner.journal_event(format!(
                        "VT_REACQUIRE\t{inactive_discarded}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                        snapshot.discarded_records,
                        snapshot.relative_motion_lost,
                        oa_sha256::to_hex(&input_snapshot_key_sha256(&snapshot)),
                        cutoff,
                        stamp.wall_ms,
                        stamp.monotonic_ns
                    ))?;
                    inactive_discarded = 0;
                    was_active = true;
                    runner.notice_overlay("VT REACQUIRED; READY", runner.next_action, stamp)?;
                    continue;
                }
                runner.service()?;
                let read_wait_ms = runner.wait_ms(key_read_wait_ms(records_since_present));
                // The writers' ring ends the wait as an input would: a record that landed is shown
                // at once, not at the next idle pass.
                let wake = runner.wake();
                let mut input_poll = match wake.as_ref().and_then(|wake| wake.raw_fd()) {
                    Some(fd) => evdev.read_record_or_wake(read_wait_ms, fd),
                    None => evdev.read_record(read_wait_ms),
                };
                // A wake is a pass like a timeout that waited less: what was rung is taken before
                // the state is read, the rows are shown, and the picture is presented below. It is
                // not charged, as a record pass is not.
                let woken = matches!(input_poll, Err(oa_display_present::InputDeviceError::Woken));
                if woken {
                    if let Some(wake) = wake.as_ref() {
                        wake.take();
                    }
                    runner.service()?;
                    input_poll = Err(oa_display_present::InputDeviceError::Timeout);
                }
                display
                    .service_vt(0)
                    .map_err(|e| format!("VT service before input dispatch: {e:?}"))?;
                if !device_actions_enabled(display.lifecycle()) {
                    if input_poll.is_ok() {
                        inactive_discarded = inactive_discarded.checked_add(1).ok_or(
                            "inactive input discard counter overflow; REPORT TO TECHNICIAN",
                        )?;
                    }
                    continue;
                }
                let timed_out = matches!(&input_poll, Err(error) if is_idle_input_timeout(error));
                if poll_is_charged(timed_out && !woken, read_wait_ms) {
                    native_polls.charge(start.elapsed().as_millis() as u64);
                }
                if input_poll.is_ok() {
                    records_since_present = records_since_present.saturating_add(1);
                }
                match input_poll {
                    Err(error) if is_idle_input_timeout(&error) => {}
                    Err(error) => {
                        runner.input_lost(
                            runner.next_action.saturating_add(1),
                            &format!("{error:?}"),
                            clock_stamp(start)?,
                        )?;
                        return Err(format!("evdev input lost: {error:?}; REPORT TO TECHNICIAN"));
                    }
                    Ok(record) => match record.kind {
                        oa_display_present::InputRecordKind::SyncLost => {
                            line.clear();
                            shift = false;
                            runner.input_lost(
                                runner.next_action.saturating_add(1),
                                "SYN_DROPPED",
                                clock_stamp(start)?,
                            )?;
                            if runner.current_frame.is_some() {
                                runner.clear_selection_event("INPUT_LOSS", false)?;
                            }
                            let snapshot = evdev
                                .resynchronize(1024, 1000)
                                .map_err(|e| format!("input resynchronization: {e:?}"))?;
                            runner.input_loss_unresolved = false;
                            let stamp = clock_stamp(start)?;
                            let cutoff = runner
                                .current_frame
                                .as_ref()
                                .map_or(0, |frame| frame.surveillance.time_ns);
                            runner.journal_event(format!(
                                "INPUT_RESYNC\t{}\t{}\t{}\t{}\t{}\t{}\n",
                                snapshot.discarded_records,
                                snapshot.relative_motion_lost,
                                oa_sha256::to_hex(&input_snapshot_key_sha256(&snapshot)),
                                cutoff,
                                stamp.wall_ms,
                                stamp.monotonic_ns
                            ))?;
                            runner.notice_overlay(
                                "INPUT RESYNCHRONIZED; READY",
                                runner.next_action,
                                stamp,
                            )?;
                        }
                        oa_display_present::InputRecordKind::Resynchronized => {
                            shift = false;
                            runner.input_loss_unresolved = false;
                            let stamp = clock_stamp(start)?;
                            let cutoff = runner
                                .current_frame
                                .as_ref()
                                .map_or(0, |frame| frame.surveillance.time_ns);
                            runner.journal_event(format!(
                                "INPUT_RESYNC\t{}\t{}\t{}\t{}\t{}\n",
                                record.snapshot.discarded_records,
                                record.snapshot.relative_motion_lost,
                                cutoff,
                                stamp.wall_ms,
                                stamp.monotonic_ns
                            ))?;
                            runner.notice_overlay(
                                "INPUT RESYNCHRONIZED",
                                runner.next_action,
                                clock_stamp(start)?,
                            )?;
                        }
                        oa_display_present::InputRecordKind::Event => {
                            // Relative motion, unmapped keys and kernel repeats cannot keep an
                            // unattended console alive. Only usable keyboard edges refresh idle.
                            let event = record.event;
                            if usable_key_edge(event, shift) {
                                last_input = Instant::now();
                            }
                            if runner.input_loss_unresolved {
                                runner.journal_event(format!(
                                    "INPUT_IGNORED\t{}\t{}\t{}\n",
                                    runner.next_action.saturating_add(1),
                                    record.event.kind,
                                    record.event.code
                                ))?;
                                continue;
                            }
                            if record.event.kind == oa_display_present::EV_KEY
                                && (record.event.code == 42 || record.event.code == 54)
                            {
                                if record.event.value == 1 {
                                    shift = true;
                                } else if record.event.value == 0 {
                                    shift = false;
                                }
                            } else if oa_display_present::input_event_is_action_press(record.event)
                            {
                                match record.event.code {
                                    1 => {
                                        line.clear();
                                        quit = runner.action(Action::Quit, clock_stamp(start)?)?;
                                    }
                                    28 => {
                                        quit = submit_line(
                                            &mut runner,
                                            &mut line,
                                            clock_stamp(start)?,
                                        )?;
                                    }
                                    14 => {
                                        line.pop();
                                    }
                                    _ => {
                                        if let Some(ch) = key_ascii(record.event, shift) {
                                            let limit = action_limit(&line);
                                            if line_has_room(&line) {
                                                line.push(ch);
                                            } else {
                                                runner.reject_input(
                                                    &format!(
                                                        "command line exceeds {limit} ASCII bytes; shorten the line"
                                                    ),
                                                    clock_stamp(start)?,
                                                )?;
                                                line.clear();
                                            }
                                        }
                                    }
                                }
                            }
                            if !line.is_empty() && !runner.echo_line(&line, clock_stamp(start)?)? {
                                // The typed line cannot be shown, so it is not kept to be entered.
                                line.clear();
                            }
                        }
                        oa_display_present::InputRecordKind::Discarded => {
                            runner.journal_event(format!(
                                "INPUT_DISCARDED\t{}\t{}\n",
                                runner.next_action.saturating_add(1),
                                record.snapshot.discarded_records
                            ))?;
                        }
                        oa_display_present::InputRecordKind::SyncReport => {}
                    },
                }
                if present_now(timed_out, records_since_present) {
                    records_since_present = 0;
                    if runner.current_frame.is_some() {
                        present_native(&mut display, &runner.runtime, &mut pixels, width, height)?;
                        runner.settle_digests()?;
                    }
                }
            }
            if runner.current_frame.is_none() {
                return Err("operated session completed no frame; REPORT TO TECHNICIAN".into());
            }
            if !runner.queue.is_empty() {
                return Err(
                    "QUIT with queued local commands is unresolved; enter NEXT first".into(),
                );
            }
            if runner.input_loss_unresolved {
                return Err(
                    "QUIT before evdev resynchronization is incomplete; REPORT TO TECHNICIAN"
                        .into(),
                );
            }
            Ok(())
        })();
        result
    })();
    let close_result = display.close();
    if let Err(error) = operation {
        // The close is the one every error makes: the entries, the log and the archive writer are
        // waited for within the limit and the journal is written, and no manifest.
        let error = with_close_result(error, close_session(runner, None));
        return match close_result {
            Ok(()) => Err(error),
            Err(close_error) => Err(format!("{error}; KMS cleanup failed ({close_error:?}); dedicated owner process must terminate; REPORT TO TECHNICIAN")),
        };
    }
    close_result
        .map_err(|e| format!("KMS close: {e:?}; dedicated owner process must terminate"))?;
    let inventory = finish_processor_inventory(&mut runner);
    if let Err(error) = inventory {
        return Err(with_close_result(error, close_session(runner, None)));
    }
    let identity = CloseIdentity::new(
        &runner,
        input_sha,
        model_sha,
        executable_sha,
        oa_sha256::sha256(b"NO_SCRIPT_DEVICE_MODE"),
    );
    close_session(runner, Some(identity)).1
}

/// Rebuilds the console's runtime from `model_source` the way a session does, without writing
/// anything, so a log of the session can be replayed against it.
fn replay_runtime(
    model_source: &crate::cli::ModelSource,
    holds: Option<oa_hold::Config>,
    loaded: Loaded<'_>,
) -> Result<RegionalRuntime, String> {
    let mut runtime = replay_runtime_unheld(model_source, loaded.scope)?;
    if let Some(config) = holds {
        crate::runtime::regional_enable_holds(&mut runtime, config)?;
    }
    loaded.enable(&mut runtime)?;
    Ok(runtime)
}

fn replay_runtime_unheld(
    model_source: &crate::cli::ModelSource,
    scope: Option<(u32, u32)>,
) -> Result<RegionalRuntime, String> {
    let cfg = console_config();
    let profile = crate::runtime::operator_run_profile(scope);
    if let crate::cli::ModelSource::IssuedPackage {
        root,
        expected_manifest_sha256,
        processor_id,
    } = model_source
    {
        let (package, _) = oa_adapt::local_inventory::verify_local_startup(
            root,
            *expected_manifest_sha256,
            *processor_id,
        )
        .map_err(|_| "issued adaptation startup verification refused".to_owned())?;
        return regional_new_from_issued_package(package, *b"ZAU1", cfg, profile);
    }
    let (model, model_sha, _) = load_model(model_source)?;
    regional_new_with_profile(model, model_sha, *b"ZAU1", cfg, profile)
}

/// Replays a console session's input log alone; the lines are those the live run wrote beside
/// its log. With `check`, they must equal that evidence file.
pub fn replay_input_log(
    log: &Path,
    model_source: &crate::cli::ModelSource,
    check: Option<&Path>,
) -> Result<String, String> {
    replay_input_log_with_holds(log, model_source, check, None)
}

/// As [`replay_input_log`], with the hold limits the live run was given. A log with hold entries
/// replayed without them differs at the first such record.
pub fn replay_input_log_with_holds(
    log: &Path,
    model_source: &crate::cli::ModelSource,
    check: Option<&Path>,
    holds: Option<oa_hold::Config>,
) -> Result<String, String> {
    replay_input_log_with_sectors(log, model_source, check, holds, None)
}

/// As [`replay_input_log_with_holds`], with the sector config file the live run was given. A log
/// with sector entries replayed without it differs at the first such record.
pub fn replay_input_log_with_sectors(
    log: &Path,
    model_source: &crate::cli::ModelSource,
    check: Option<&Path>,
    holds: Option<oa_hold::Config>,
    sector_config: Option<&Path>,
) -> Result<String, String> {
    let files = ConsoleFiles {
        sector_config,
        code_bank: None,
        ..ConsoleFiles::default()
    };
    replay_input_log_with_files(log, model_source, check, holds, &files)
}

/// As [`replay_input_log_with_sectors`], with the sector config and code bank files the live run
/// was given. A log written under a bank replayed without it, or with another file, is refused by
/// name at its record.
pub fn replay_input_log_with_files(
    log: &Path,
    model_source: &crate::cli::ModelSource,
    check: Option<&Path>,
    holds: Option<oa_hold::Config>,
    files: &ConsoleFiles<'_>,
) -> Result<String, String> {
    let sectors = load_sector_config(files.sector_config)?;
    let code_bank = load_code_bank(files.code_bank)?;
    let sua = load_sua(files.sua_file)?;
    let acquisition = load_acquisition(files.acquisition_file)?;
    let terrain_volumes = load_terrain_volumes(files.terrain_volumes)?;
    let signin = load_signin(files)?;
    let loaded = Loaded {
        sectors: sectors.as_ref(),
        code_bank: code_bank.as_ref(),
        sua: sua.as_ref(),
        acquisition: acquisition.as_ref(),
        terrain_volumes: terrain_volumes.as_ref(),
        signin: signin.as_ref(),
        scope: files.scope,
        defer_entries: false,
        training: false,
    };
    let runtime = replay_runtime(model_source, holds, loaded)?;
    crate::cli::replay_given_log(runtime, log, &crate::cli::MsawSource::Disabled, check)
}

fn load_model(source: &crate::cli::ModelSource) -> Result<(Model, [u8; 32], &'static str), String> {
    let (bytes, label) = match source {
        crate::cli::ModelSource::Synthetic => (
            oa_airspace::core::snapshot::encode(&crate::cli::synthetic_model()?)
                .map_err(|e| format!("synthetic snapshot: {e:?}"))?,
            "SYNTHETIC",
        ),
        crate::cli::ModelSource::Snapshot(path) => (
            crate::cli::read_guarded(path, MAX_SNAPSHOT_BYTES)?,
            "SUPPLIED_SNAPSHOT",
        ),
        crate::cli::ModelSource::IssuedPackage { .. } => {
            return Err(
                "issued packages must be verified and activated as one runtime source; REPORT TO TECHNICIAN".into(),
            )
        }
    };
    let model =
        oa_airspace::core::snapshot::decode(&bytes).map_err(|e| format!("snapshot: {e:?}"))?;
    Ok((model, oa_sha256::sha256(&bytes), label))
}

pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    oa_sealed::refuse(path)?;
    // seal-allow: create-new output after path refusal; verify the opened file before writing.
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    oa_sealed::Sealed::production()
        .verify_open(path, &file)
        .map_err(|e| e.to_string())?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())
}

/// A frame's report and picture, and their hashes, ready to be written.
struct RenderedFrame {
    report: String,
    ppm: Vec<u8>,
    report_hash: [u8; 32],
    ppm_hash: [u8; 32],
}

/// The frame's two files as bytes in memory: the report and the picture, with their hashes. The
/// archive writer writes them (see [`crate::archive_writer`]).
fn render_frame(frame: &RegionalFrame, runtime: &RegionalRuntime) -> Result<RenderedFrame, String> {
    let pixels = regional_pixels(runtime)?;
    let spec = regional_frame_spec(runtime)?;
    let mut ppm = Vec::new();
    oa_display::ppm::write_ppm(&mut ppm, &spec, pixels).map_err(|e| format!("PPM: {e}"))?;
    let ppm_hash = oa_sha256::sha256(&ppm);
    let report = format!("OA_REGIONAL_OPERATED_FRAME\t1\npixels_ppm_sha256\t{}\nrendered_frame_sha256\t{}\n{frame:#?}\n",
        oa_sha256::to_hex(&ppm_hash), oa_sha256::to_hex(&frame.surveillance.frame_sha256));
    if report.len() > MAX_FRAME_REPORT_BYTES {
        return Err("frame report exceeds 512 KiB; REPORT TO TECHNICIAN".into());
    }
    let report_hash = oa_sha256::sha256(report.as_bytes());
    Ok(RenderedFrame {
        report,
        ppm,
        report_hash,
        ppm_hash,
    })
}

#[cfg(test)]
mod native_state_tests {
    use super::{
        device_actions_enabled, first_vt_wait_ms, is_idle_input_timeout, key_read_wait_ms,
        poll_is_charged, present_now, usable_key_edge, NativePolls, MAX_NATIVE_POLLS_PER_WINDOW,
        MAX_RECORDS_PER_PRESENT, NATIVE_POLL_WINDOW_MS,
    };

    // REQ: OA-REG-016
    #[test]
    fn a_script_that_is_not_utf8_is_refused_naming_its_first_bad_line() {
        assert_eq!(
            crate::operator::parse_actions(b"NEXT\nNEXT\n\xFF\n\xC0\xAF\n").err(),
            Some("script line 3 is not UTF-8; correct the script and start again".to_owned())
        );
        assert_eq!(
            crate::operator::parse_actions(b"NEXT\nQUIT\xE2\x82").err(),
            Some("script line 2 is not UTF-8; correct the script and start again".to_owned())
        );
    }

    // REQ: OA-REG-016
    #[test]
    fn unrelated_motion_repeats_and_unmapped_keys_do_not_refresh_console_idle() {
        let press = oa_display_present::InputEvent {
            kind: oa_display_present::EV_KEY,
            code: 16,
            value: 1,
            ..oa_display_present::InputEvent::default()
        };
        assert!(usable_key_edge(press, false));
        assert!(!usable_key_edge(
            oa_display_present::InputEvent { value: 2, ..press },
            false
        ));
        assert!(!usable_key_edge(
            oa_display_present::InputEvent { code: 500, ..press },
            false
        ));
        assert!(!usable_key_edge(
            oa_display_present::InputEvent { kind: 2, ..press },
            false
        ));
        assert!(usable_key_edge(
            oa_display_present::InputEvent {
                code: 42,
                value: 0,
                ..press
            },
            false
        ));
    }

    // REQ: OA-REG-016
    #[test]
    fn idle_evdev_timeout_is_not_a_failure() {
        assert!(is_idle_input_timeout(
            &oa_display_present::InputDeviceError::Timeout
        ));
        assert!(!is_idle_input_timeout(
            &oa_display_present::InputDeviceError::Disconnected
        ));
    }

    // REQ: OA-REG-016
    #[test]
    fn first_vt_wait_is_zero_only_for_an_active_display_with_no_flip_pending() {
        use oa_display_present::KmsLifecycle as L;
        assert_eq!(first_vt_wait_ms(L::Active), 0);
        // Every other lifecycle keeps today's 25 ms wait, listed by hand so a new variant is a
        // compile error here.
        for lifecycle in [
            L::Prepared,
            L::FlipPending,
            L::ReleasePending,
            L::ReleasePendingFlip,
            L::ReleaseAckPending,
            L::Suspended,
            L::Acquiring,
            L::FaultedReleaseAckPending,
            L::Faulted,
            L::Closed,
        ] {
            match lifecycle {
                L::Active => unreachable!(),
                L::Prepared
                | L::FlipPending
                | L::ReleasePending
                | L::ReleasePendingFlip
                | L::ReleaseAckPending
                | L::Suspended
                | L::Acquiring
                | L::FaultedReleaseAckPending
                | L::Faulted
                | L::Closed => assert_eq!(first_vt_wait_ms(lifecycle), 25, "{lifecycle:?}"),
            }
        }
        // The wait never exceeds the 25 ms evdev wait that the pass already spends, so a VT
        // signal that arrives during the key wait is still seen within 25 ms.
        assert_eq!(super::IDLE_PASS_WAIT_MS, 25);
    }

    // REQ: OA-REG-016
    #[test]
    fn the_picture_is_presented_when_the_queue_is_empty_or_after_eight_records() {
        assert_eq!(MAX_RECORDS_PER_PRESENT, 8);
        // Nothing queued: present, whatever was handled.
        for handled in [0, 1, 7, 8, 9] {
            assert!(present_now(true, handled), "{handled}");
        }
        // Records still queued: present only from the eighth record on.
        for handled in 0..8 {
            assert!(!present_now(false, handled), "{handled}");
        }
        assert!(present_now(false, 8));
        assert!(present_now(false, 9));
        assert!(present_now(false, u32::MAX));
        // Nothing handled: wait the full 25 ms; anything handled: look at the queue only.
        assert_eq!(key_read_wait_ms(0), 25);
        assert_eq!(key_read_wait_ms(1), 0);
        assert_eq!(key_read_wait_ms(8), 0);
    }

    // REQ: OA-REG-016
    #[test]
    fn only_a_full_wait_that_timed_out_is_charged_to_the_poll_budget() {
        assert!(poll_is_charged(true, 25));
        assert!(!poll_is_charged(true, 24));
        assert!(!poll_is_charged(true, 0));
        assert!(!poll_is_charged(false, 25));
        assert!(!poll_is_charged(false, 0));
        // Derivation: a charged pass spends at least 25 ms in poll, so a window that is all
        // charged passes holds 60,000 ms / 25 ms = 2,400 charges, under the 3,000 limit.
        let most_charges = NATIVE_POLL_WINDOW_MS / 25;
        assert_eq!(most_charges, 2_400);
        assert!(most_charges < u64::from(MAX_NATIVE_POLLS_PER_WINDOW));
    }

    // REQ: OA-REG-016
    #[test]
    fn the_poll_limit_is_a_rate_so_a_session_of_any_length_never_reaches_it() {
        // A console that charges a pass every 25 ms for three days is never exhausted.
        let mut polls = NativePolls::default();
        let mut now = 0;
        while now < 3 * 24 * 3_600_000 {
            polls.charge(now);
            assert!(!polls.exhausted(), "at {now} ms");
            now += 25;
        }
        // A burst past the limit inside one window is caught, and the next window starts clean.
        let mut burst = NativePolls::default();
        for _ in 0..=MAX_NATIVE_POLLS_PER_WINDOW {
            burst.charge(1_000);
        }
        assert!(burst.exhausted());
        let mut edge = NativePolls::default();
        for _ in 0..MAX_NATIVE_POLLS_PER_WINDOW {
            edge.charge(1_000);
        }
        assert!(!edge.exhausted());
        edge.charge(1_000 + NATIVE_POLL_WINDOW_MS);
        assert!(!edge.exhausted());
    }

    // REQ: OA-REG-016
    #[test]
    fn only_the_active_vt_accepts_global_input_actions() {
        assert!(device_actions_enabled(
            oa_display_present::KmsLifecycle::Active
        ));
        assert!(!device_actions_enabled(
            oa_display_present::KmsLifecycle::Suspended
        ));
        assert!(!device_actions_enabled(
            oa_display_present::KmsLifecycle::Acquiring
        ));
        assert!(!device_actions_enabled(
            oa_display_present::KmsLifecycle::ReleasePending
        ));
    }
}

#[cfg(test)]
#[path = "operator_log_limit_tests.rs"]
mod log_limit_tests;

#[cfg(test)]
#[path = "operator_defer_tests.rs"]
mod defer_tests;

#[cfg(test)]
#[path = "operator_entry_tests.rs"]
mod entry_request_runner_tests;

#[cfg(test)]
#[path = "operator_loop_tests.rs"]
mod loop_tests;

#[cfg(test)]
#[path = "operator_close_tests.rs"]
mod close_tests;

#[cfg(test)]
#[path = "operator_archive_tests.rs"]
mod archive_tests;

#[cfg(test)]
#[path = "operator_hung_tests.rs"]
mod hung_tests;

#[cfg(test)]
#[path = "operator_start_records_tests.rs"]
mod start_records_tests;

#[cfg(test)]
#[path = "operator_log_stopped_tests.rs"]
mod log_stopped_tests;

#[cfg(test)]
mod entry_console_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    const SECOND_US: u64 = 1_000_000;

    #[test]
    fn the_size_limits_on_the_files_the_operator_reads_are_these() {
        assert_eq!(MAX_SNAPSHOT_BYTES, 67_108_864);
        assert_eq!(MAX_EXECUTABLE_BYTES, 536_870_912);
    }

    // REQ: OA-REG-072
    // REQ: OA-REG-072
    #[test]
    fn a_recording_line_that_is_not_utf8_is_set_aside_by_line_and_the_rest_parses_alike() {
        let source = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap();
        let expected = parse_recording(source.as_bytes()).unwrap();
        let rows: Vec<&str> = source.lines().collect();
        let (header, body) = rows.split_first().unwrap();
        let last = body.len() + 1;
        // First, middle and last (line numbers count the header), each with a different kind of
        // bad bytes, with LF and with CRLF.
        for end in ["\n", "\r\n"] {
            for (at, bad) in [
                (2, &b"\xFF"[..]),
                (4, &b"x\xC0\xAFy"[..]),
                (last + 1, &b"row\xE2\x82"[..]),
            ] {
                let mut bytes = Vec::new();
                for (index, line) in std::iter::once(header).chain(body.iter()).enumerate() {
                    if index + 1 == at {
                        bytes.extend_from_slice(bad);
                        bytes.extend_from_slice(end.as_bytes());
                    }
                    bytes.extend_from_slice(line.as_bytes());
                    bytes.extend_from_slice(end.as_bytes());
                }
                if at > last {
                    bytes.extend_from_slice(bad);
                }
                // Strict parsing still refuses the recording.
                assert!(parse_recording(&bytes).is_err());
                let mut aside = SetAsideRows::default();
                let batches = parse_recording_set_aside(&bytes, &mut aside).unwrap();
                assert_eq!(batches, expected, "{at}");
                let found: Vec<(u64, crate::input::InputError)> = aside
                    .rows
                    .iter()
                    .map(|(row, _)| (row.line, row.kind))
                    .collect();
                assert_eq!(found, [(at as u64, crate::input::InputError::NotUtf8)]);
                assert_eq!(aside.unlisted, 0);
            }
        }
        // A bad header still stops the run.
        let mut bytes = b"OA-RS\t\xFF\n".to_vec();
        bytes.extend_from_slice(source.lines().nth(1).unwrap().as_bytes());
        assert!(parse_recording_set_aside(&bytes, &mut SetAsideRows::default()).is_err());
    }

    #[test]
    fn a_recording_row_that_does_not_parse_is_set_aside_by_line_and_the_rest_parses_alike() {
        let source = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap();
        let mut lines = source.lines();
        let header = lines.next().unwrap();
        let mut dirty = format!("{header}\nbad row\nv1\t{}\n", "9".repeat(900));
        for line in lines {
            dirty.push_str(line);
            dirty.push('\n');
        }
        // Strict parsing still refuses the recording.
        assert!(parse_recording(dirty.as_bytes()).is_err());
        let mut aside = SetAsideRows::default();
        let batches = parse_recording_set_aside(dirty.as_bytes(), &mut aside).unwrap();
        assert_eq!(batches, parse_recording(source.as_bytes()).unwrap());
        let lines: Vec<u64> = aside.rows.iter().map(|(row, _)| row.line).collect();
        assert_eq!(lines, [2, 3]);
        assert_eq!(aside.unlisted, 0);
        // A sealed time is the log's own guard: the run still stops.
        let stamp = oa_sealed::sealed_windows().first().unwrap().from_ns;
        let sealed = format!(
            "{header}\nv1\t{stamp}\t{stamp}\t1\tSURVEILLANCE\t{:032x}\tABC123\tZAU1\tGROUND_UNKNOWN\n",
            0
        );
        assert!(
            parse_recording_set_aside(sealed.as_bytes(), &mut SetAsideRows::default())
                .unwrap_err()
                .contains("SealedTimestamp")
        );
    }

    fn stamp(monotonic_us: u64) -> ClockStamp {
        ClockStamp {
            wall_ms: 1_000,
            monotonic_ns: monotonic_us * 1000,
        }
    }

    /// The synthetic session without its recorded controller entries, so every entry is typed.
    fn runner(name: &str) -> (SessionRunner, PathBuf) {
        let source = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap();
        let recording: String = source
            .lines()
            .filter(|line| !line.contains("\tCOMMAND\t"))
            .map(|line| format!("{line}\n"))
            .collect();
        let output =
            std::env::temp_dir().join(format!("oa-operator-entry-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&output);
        let batches = parse_recording(recording.as_bytes()).unwrap();
        let (runner, _, _) =
            init_runner(&output, &crate::cli::ModelSource::Synthetic, batches, None).unwrap();
        (runner, output)
    }

    /// `runner` with the scope drawn at `scope` pixels.
    fn runner_at(name: &str, scope: Option<(u32, u32)>) -> (SessionRunner, PathBuf) {
        let source = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap();
        let recording: String = source
            .lines()
            .filter(|line| !line.contains("\tCOMMAND\t"))
            .map(|line| format!("{line}\n"))
            .collect();
        let output =
            std::env::temp_dir().join(format!("oa-operator-scope-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&output);
        let batches = parse_recording(recording.as_bytes()).unwrap();
        let (runner, _, _) = init_runner_with_holds(
            &output,
            &crate::cli::ModelSource::Synthetic,
            batches,
            None,
            None,
            Loaded {
                scope,
                ..Loaded::default()
            },
        )
        .unwrap();
        (runner, output)
    }

    /// The first frame file's PPM bytes after one `NEXT`.
    fn first_frame_ppm(name: &str, scope: Option<(u32, u32)>) -> Vec<u8> {
        let (mut runner, output) = runner_at(name, scope);
        run(&mut runner, 0, "NEXT");
        runner.archive_settled();
        let ppm = fs::read(output.join("frame-0001.ppm")).unwrap();
        let _ = fs::remove_dir_all(&output);
        ppm
    }

    #[test]
    fn a_connector_id_is_decimal_or_0x_hexadecimal_and_positive() {
        assert_eq!(parse_connector("12"), Ok(12));
        assert_eq!(parse_connector("0x1F"), Ok(31));
        assert_eq!(parse_connector("0x1f"), Ok(31));
        assert_eq!(parse_connector("4294967295"), Ok(u32::MAX));
        for bad in [
            "0",
            "0x0",
            "",
            "0x",
            "zz",
            "-1",
            "4294967296",
            "0x100000000",
            "1F",
        ] {
            assert!(parse_connector(bad).is_err(), "{bad:?}");
        }
    }

    // The scope size: 1200x604 at least, 8192 a side at most, `WxH` and nothing else.
    // REQ: OA-REG-089
    #[test]
    fn a_scope_size_is_width_x_height_from_1200x604_to_8192_a_side() {
        assert_eq!(parse_scope_size("1200x604"), Ok((1200, 604)));
        assert_eq!(parse_scope_size("8192x8192"), Ok((8192, 8192)));
        assert_eq!(parse_scope_size("3840x2160"), Ok((3840, 2160)));
        for bad in [
            "1199x604",
            "1200x603",
            "8193x604",
            "1200x8193",
            "0x0",
            "1200",
            "x604",
            "1200x",
            "1200x604x1",
            "1200X604",
            "-1200x604",
            "1200x-604",
            " 1200x604",
            "1200x604 ",
            "",
            "axb",
        ] {
            assert!(parse_scope_size(bad).is_err(), "{bad:?}");
        }
        let option = |args: &[&str]| {
            let mut all = vec![
                "--input",
                "i",
                "--out",
                "o",
                "--synthetic-model",
                "--script",
                "s",
            ];
            all.extend_from_slice(args);
            parse_args(&all.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>())
        };
        assert_eq!(option(&[]).unwrap().scope, None);
        assert_eq!(
            option(&["--scope-size", "1920x1080"]).unwrap().scope,
            Some((1920, 1080))
        );
        assert!(option(&["--scope-size", "799x600"]).is_err());
        assert!(option(&["--scope-size"]).is_err());
        // `--scalar-sha256` is an option wherever it stands, and given once.
        assert!(!option(&[]).unwrap().scalar_sha256);
        assert!(option(&["--scalar-sha256"]).unwrap().scalar_sha256);
        let both = option(&["--scalar-sha256", "--scope-size", "1920x1080"]).unwrap();
        assert!(both.scalar_sha256 && both.scope == Some((1920, 1080)));
        let after = option(&["--scope-size", "1920x1080", "--scalar-sha256"]).unwrap();
        assert!(after.scalar_sha256 && after.scope == Some((1920, 1080)));
        assert!(option(&["--scalar-sha256", "--scalar-sha256"]).is_err());
        assert!(option(&["--scope-size", "1200x604", "--scope-size", "1200x604"]).is_err());
    }

    // REQ: OA-REG-127, OA-TRN-001, OA-TRN-005
    #[test]
    fn the_options_of_a_training_session_are_read_and_a_live_input_in_it_is_refused() {
        let parse =
            |args: &[&str]| parse_args(&args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
        let started = parse(&[
            "--training",
            "t.tsv",
            "--out",
            "o",
            "--synthetic-model",
            "--script",
            "s",
        ])
        .unwrap();
        assert_eq!(started.training, Some(PathBuf::from("t.tsv")));
        assert_eq!(started.output, PathBuf::from("o"));
        // A live start has none.
        let live = parse(&[
            "--input",
            "i",
            "--out",
            "o",
            "--synthetic-model",
            "--script",
            "s",
        ])
        .unwrap();
        assert_eq!(live.training, None);
        // Preferences are a file the live sessions share: refused in training.
        let refused = parse(&[
            "--training",
            "t.tsv",
            "--controllers",
            "c.tsv",
            "--preferences",
            "p.tsv",
            "--out",
            "o",
            "--synthetic-model",
            "--script",
            "s",
        ])
        .err()
        .expect("a live preferences file in training is refused");
        assert!(
            refused.contains(
                "TRAINING REFUSES OUTPUT TO A LIVE CONSUMER: --preferences p.tsv; 1 REFUSED"
            ),
            "{refused}"
        );
        // Weather is real and the traffic is not: refused, with why.
        let refused = parse(&[
            "--training",
            "t.tsv",
            "--weather",
            "w",
            "--out",
            "o",
            "--synthetic-model",
            "--script",
            "s",
        ])
        .err()
        .expect("live weather in training is refused");
        assert!(
            refused.contains(
                "TRAINING REFUSES LIVE INPUT: --weather (REAL WEATHER ON SIMULATED TRAFFIC READS AS REAL); 1 REFUSED"
            ),
            "{refused}"
        );
        // A live input in training is refused with its reason and the count, and nothing starts.
        let refused = parse(&[
            "--training",
            "t.tsv",
            "--input",
            "feed.tsv",
            "--out",
            "o",
            "--synthetic-model",
            "--script",
            "s",
        ])
        .err()
        .expect("a live input in training is refused");
        assert!(
            refused.contains("TRAINING REFUSES LIVE INPUT: --input feed.tsv; 1 REFUSED"),
            "{refused}"
        );
        // The order of the options does not matter to the check.
        assert!(parse(&[
            "--input",
            "feed.tsv",
            "--training",
            "t.tsv",
            "--out",
            "o",
            "--synthetic-model",
            "--script",
            "s",
        ])
        .is_err());
        // A scenario twice, and a replay with a scenario, are not a session.
        assert!(parse(&[
            "--training",
            "a",
            "--training",
            "b",
            "--out",
            "o",
            "--synthetic-model",
            "--script",
            "s"
        ])
        .is_err());
        assert!(parse(&["--replay-log", "l", "--training", "t", "--synthetic-model"]).is_err());
        // A training start still names its output.
        assert!(parse(&["--training", "t.tsv", "--synthetic-model", "--script", "s"]).is_err());
    }

    // REQ: OA-REG-128, OA-TRN-012
    #[test]
    fn a_pilot_word_is_an_action_of_the_script_and_has_no_request() {
        assert!(matches!(
            parse_action("HEADING 270"),
            Ok(Action::Pilot(Ok(oa_display::console::PilotEntry::Heading(
                270
            ))))
        ));
        assert!(matches!(
            parse_action("SPEED 250"),
            Ok(Action::Pilot(Ok(oa_display::console::PilotEntry::Speed(
                250
            ))))
        ));
        assert!(matches!(
            parse_action("RESUME"),
            Ok(Action::Pilot(Ok(oa_display::console::PilotEntry::Resume)))
        ));
        // Past a bound it is still a pilot's word, which the session refuses as one.
        assert!(matches!(
            parse_action("HEADING 0"),
            Ok(Action::Pilot(Err("HEADING")))
        ));
        assert!(matches!(
            parse_action("SPEED 501"),
            Ok(Action::Pilot(Err("SPEED")))
        ));
        // It has no form on the wire: a request made of it is no kind.
        let pilot = Action::Pilot(Ok(oa_display::console::PilotEntry::Resume));
        let request = crate::entry_request::request_for(&pilot, 1, 0, [0; 8]);
        assert_eq!((request.kind, request.args.len()), (0, 0));
        assert!(crate::entry_request::checked_request_bytes(&pilot, 1).is_err());
    }

    // The console's scope size on a display: its own size, 8192 a side at most, the smaller
    // chosen size when it fits, and 1200x604 at least.
    // REQ: OA-REG-089
    #[test]
    fn the_console_draws_its_scope_at_the_display_size_within_the_minimum_and_maximum() {
        assert_eq!(console_scope_size(None, (1200, 604)), Ok((1200, 604)));
        // The old 800 x 600 minimum is refused now: the strip needs 1,200 px.
        assert!(console_scope_size(None, (800, 600)).is_err());
        assert_eq!(console_scope_size(None, (1920, 1080)), Ok((1920, 1080)));
        assert_eq!(console_scope_size(None, (3840, 2160)), Ok((3840, 2160)));
        assert_eq!(console_scope_size(None, (8192, 8192)), Ok((8192, 8192)));
        assert_eq!(console_scope_size(None, (9000, 8193)), Ok((8192, 8192)));
        assert_eq!(
            console_scope_size(None, (10_000, 700 + 100)),
            Ok((8192, 800))
        );
        assert!(console_scope_size(None, (1199, 604)).is_err());
        assert!(console_scope_size(None, (1200, 603)).is_err());
        assert!(console_scope_size(Some((1200, 604)), (1199, 1080)).is_err());
        // A chosen size is kept when it fits, at the minimum and at the display's own size.
        assert_eq!(
            console_scope_size(Some((1200, 604)), (3840, 2160)),
            Ok((1200, 604))
        );
        assert_eq!(
            console_scope_size(Some((3840, 2160)), (3840, 2160)),
            Ok((3840, 2160))
        );
        assert_eq!(
            console_scope_size(Some((8192, 8192)), (9000, 9000)),
            Ok((8192, 8192))
        );
        // And refused when it is smaller than the minimum or larger than the display.
        assert!(console_scope_size(Some((1199, 604)), (1920, 1080)).is_err());
        assert!(console_scope_size(Some((1200, 603)), (1920, 1080)).is_err());
        assert!(console_scope_size(Some((1921, 1080)), (1920, 1080)).is_err());
        assert!(console_scope_size(Some((1920, 1081)), (1920, 1080)).is_err());
        assert!(console_scope_size(Some((8193, 600)), (9000, 9000)).is_err());
    }

    // The copy toward the screen: a scope of the display's size is copied whole, a smaller one
    // is centred with the rest cleared, and a size that does not match is refused.
    // REQ: OA-REG-089
    #[test]
    fn the_scope_is_copied_whole_at_the_display_size_and_centred_when_smaller() {
        let scope = |w: u32, h: u32| -> Vec<u8> {
            (0..w * h * 4)
                .map(|i| u8::try_from(i % 251).unwrap() | 1)
                .collect()
        };
        let pixels = scope(8, 6);
        let mut whole = vec![9u8; 8 * 6 * 4];
        centre_into_native(&pixels, (8, 6), &mut whole, 8, 6).unwrap();
        assert_eq!(whole, pixels);
        let mut wide = vec![9u8; 12 * 10 * 4];
        centre_into_native(&pixels, (8, 6), &mut wide, 12, 10).unwrap();
        for y in 0..10usize {
            for x in 0..12usize {
                let at = (y * 12 + x) * 4;
                let inside = (2..10).contains(&x) && (2..8).contains(&y);
                let expected = if inside {
                    let source = ((y - 2) * 8 + (x - 2)) * 4;
                    pixels[source..source + 4].to_vec()
                } else {
                    vec![0; 4]
                };
                assert_eq!(wide[at..at + 4], expected[..], "({x},{y})");
            }
        }
        // A buffer longer than the frame has its tail cleared, the frame written once before it.
        let mut long = vec![9u8; 8 * 6 * 4 + 5];
        centre_into_native(&pixels, (8, 6), &mut long, 8, 6).unwrap();
        assert_eq!(long[..8 * 6 * 4], pixels[..]);
        assert_eq!(long[8 * 6 * 4..], [0; 5]);
        // A scope of the display's width and less height clears the rows above and below it, and
        // a scope of its height and less width the bytes at both sides of every row.
        let mut tall = vec![9u8; 8 * 10 * 4];
        centre_into_native(&pixels, (8, 6), &mut tall, 8, 10).unwrap();
        assert_eq!(tall[..2 * 8 * 4], [0; 2 * 8 * 4]);
        assert_eq!(tall[2 * 8 * 4..8 * 8 * 4], pixels[..]);
        assert_eq!(tall[8 * 8 * 4..], [0; 2 * 8 * 4]);
        let mut slim = vec![9u8; 12 * 6 * 4];
        centre_into_native(&pixels, (8, 6), &mut slim, 12, 6).unwrap();
        for row in 0..6usize {
            let line = &slim[row * 12 * 4..(row + 1) * 12 * 4];
            assert_eq!(line[..2 * 4], [0; 8], "row {row}");
            assert_eq!(line[2 * 4..10 * 4], pixels[row * 8 * 4..(row + 1) * 8 * 4]);
            assert_eq!(line[10 * 4..], [0; 8], "row {row}");
        }
        // An odd margin puts the extra pixel after the scope: the offset is half, rounded down.
        let mut odd = vec![9u8; 9 * 7 * 4];
        centre_into_native(&pixels, (8, 6), &mut odd, 9, 7).unwrap();
        let px = |x: usize, y: usize| odd[(y * 9 + x) * 4..(y * 9 + x) * 4 + 4].to_vec();
        assert_eq!(px(0, 0), pixels[0..4]);
        assert_eq!(px(7, 5), pixels[(5 * 8 + 7) * 4..(5 * 8 + 7) * 4 + 4]);
        assert_eq!(px(8, 0), [0, 0, 0, 0]);
        assert_eq!(px(0, 6), [0, 0, 0, 0]);
        // The wrong pixel count, or a display smaller than the scope, is refused.
        assert!(centre_into_native(&pixels[4..], (8, 6), &mut wide, 12, 10).is_err());
        assert!(centre_into_native(&pixels, (8, 6), &mut [0; 7 * 6 * 4], 7, 6).is_err());
        assert!(centre_into_native(&pixels, (8, 6), &mut [0; 8 * 5 * 4], 8, 5).is_err());
    }

    // The runtime draws at the size it is given, and at the default size it draws the same
    // pixels as it did before the size could be chosen.
    // REQ: OA-REG-089
    #[test]
    fn the_scope_is_drawn_at_the_chosen_size_and_the_default_is_unchanged() {
        let default = first_frame_ppm("default", None);
        assert!(default.starts_with(b"P6\n1200 604\n255\n"));
        assert_eq!(first_frame_ppm("min", Some((1200, 604))), default);
        let big = first_frame_ppm("big", Some((1920, 1080)));
        assert!(big.starts_with(b"P6\n1920 1080\n255\n"));
        assert_eq!(big.len(), b"P6\n1920 1080\n255\n".len() + 1920 * 1080 * 3);
        let tall = first_frame_ppm("tall", Some((2048, 2048)));
        assert!(tall.starts_with(b"P6\n2048 2048\n255\n"));
    }

    // A log written at a scope size replays to the same evidence at that size, and not at another:
    // the frames' digests are those of the pixels, which the size changes.
    // REQ: OA-REG-089
    #[test]
    fn a_log_written_at_a_scope_size_replays_at_that_size_and_not_at_another() {
        let log = std::env::temp_dir().join(format!("oa-scope-log-{}.oalog", std::process::id()));
        let _ = fs::remove_file(&log);
        let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
        let source = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap();
        let recording: String = source
            .lines()
            .filter(|line| !line.contains("\tCOMMAND\t"))
            .map(|line| format!("{line}\n"))
            .collect();
        let output = std::env::temp_dir().join(format!("oa-scope-log-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&output);
        let (mut runner, _, _) = init_runner_with_holds(
            &output,
            &crate::cli::ModelSource::Synthetic,
            parse_recording(recording.as_bytes()).unwrap(),
            Some(&log),
            None,
            Loaded {
                scope: Some((1280, 768)),
                ..Loaded::default()
            },
        )
        .unwrap();
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        let summary = runner.log.take().unwrap().finish();
        assert_eq!(summary.stop, None);
        let evidence = crate::input_log_file::evidence_path(&log);
        let replay = |scope| {
            replay_input_log_with_files(
                &log,
                &crate::cli::ModelSource::Synthetic,
                Some(&evidence),
                None,
                &ConsoleFiles {
                    scope,
                    ..ConsoleFiles::default()
                },
            )
        };
        assert_eq!(
            log_limit_tests::first_line(replay(Some((1280, 768)))),
            Ok(format!(
                "replay matches live evidence: {} records",
                summary.records
            ))
        );
        assert!(replay(None).is_err());
        assert!(replay(Some((1280, 769))).is_err());
        let _ = fs::remove_dir_all(output);
    }

    // The operated profile with no size is the profile it was.
    // REQ: OA-REG-089
    #[test]
    fn the_operator_profile_without_a_size_is_the_operator_profile() {
        use crate::runtime::{operator_run_profile, OPERATOR_REGIONAL_RUN_PROFILE};
        assert_eq!(operator_run_profile(None), OPERATOR_REGIONAL_RUN_PROFILE);
        let sized = operator_run_profile(Some((8192, 8192)));
        assert_eq!(
            (
                sized.surveillance.frame_width,
                sized.surveillance.frame_height
            ),
            (8192, 8192)
        );
        let mut same = sized;
        same.surveillance.frame_width = FRAME_WIDTH;
        same.surveillance.frame_height = FRAME_HEIGHT;
        assert_eq!(same, OPERATOR_REGIONAL_RUN_PROFILE);
    }

    /// `runner` over the rows received up to `until_ns`, then `extra` recorded rows.
    pub(super) fn runner_with_rows(
        name: &str,
        until_ns: u64,
        extra: &str,
    ) -> (SessionRunner, PathBuf) {
        let source = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap();
        let mut recording: String = source
            .lines()
            .filter(|line| !line.contains("\tCOMMAND\t"))
            .filter(|line| {
                line.split('\t')
                    .nth(1)
                    .and_then(|ns| ns.parse::<u64>().ok())
                    .is_none_or(|ns| ns <= until_ns)
            })
            .map(|line| format!("{line}\n"))
            .collect();
        recording.push_str(extra);
        let output = std::env::temp_dir().join(format!(
            "oa-operator-ownership-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&output);
        let batches = parse_recording(recording.as_bytes()).unwrap();
        let (runner, _, _) =
            init_runner(&output, &crate::cli::ModelSource::Synthetic, batches, None).unwrap();
        (runner, output)
    }

    /// The ownership line on the scope now, and whether one was left out for want of room.
    fn ownership_line(runner: &SessionRunner) -> (Option<String>, bool) {
        crate::runtime::regional_ownership_line_for_test(&runner.runtime)
    }

    fn line_is(runner: &SessionRunner, text: &str) {
        assert_eq!(ownership_line(runner), (Some(text.to_owned()), false));
    }

    fn no_line(runner: &SessionRunner) {
        assert_eq!(ownership_line(runner), (None, false));
    }

    /// The synthetic session with its recorded controller entries (offer at 3 s, accept at 4 s,
    /// take at 5 s), so nothing is typed after the one selection.
    fn recorded_runner(name: &str) -> (SessionRunner, PathBuf) {
        let source = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap();
        let output = std::env::temp_dir().join(format!(
            "oa-operator-recorded-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&output);
        let batches = parse_recording(source.as_bytes()).unwrap();
        let (runner, _, _) =
            init_runner(&output, &crate::cli::ModelSource::Synthetic, batches, None).unwrap();
        (runner, output)
    }

    // REQ: OA-UI-022, OA-DSP-112
    #[test]
    fn one_select_follows_the_flight_through_offer_accept_and_take_across_frames() {
        let (mut runner, output) = recorded_runner("ownership-follow");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        // No selection, no line.
        no_line(&runner);
        run(&mut runner, 0, "SELECT ABC101");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | CURRENT");
        let frame_clears = |runner: &SessionRunner| {
            rows(&journal(runner), "CLEAR_SELECTION")
                .iter()
                .filter(|row| row.starts_with("CLEAR_SELECTION\tFRAME:"))
                .count()
        };
        assert_eq!(frame_clears(&runner), 2);
        // The 3 s frame applies the recorded offer; the controller selects nothing more.
        run(&mut runner, 0, "NEXT");
        assert_eq!(frame_clears(&runner), 3, "every frame clears the selection");
        assert!(
            runner.selected.is_none(),
            "commands still need a new selection"
        );
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | OFFERED TO SECTOR2");
        run(&mut runner, 0, "NEXT");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | ACCEPTED BY SECTOR2");
        run(&mut runner, 0, "NEXT");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR2 | CURRENT");
        // A frame in which nothing changes leaves it as it was.
        run(&mut runner, 0, "NEXT");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR2 | CURRENT");
        let _ = fs::remove_dir_all(output);
    }

    // REQ: OA-UI-022
    #[test]
    fn typed_entries_show_on_the_line_the_frame_they_apply_and_never_retarget_it() {
        let (mut runner, output) = runner("ownership");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "SELECT ABC101");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | CURRENT");

        // Typing the entry changes nothing yet; the frame that applies it does.
        run(&mut runner, 0, "ACTOR 1");
        run(&mut runner, 0, "HO_OFFER 2");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | CURRENT");
        run(&mut runner, 0, "NEXT");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | OFFERED TO SECTOR2");

        // The receiving unit selects to send its accept; the owner is still the offering unit.
        run(&mut runner, 0, "SELECT ABC101");
        run(&mut runner, 0, "ACTOR 2");
        run(&mut runner, 0, "HO_ACCEPT 2");
        run(&mut runner, 0, "NEXT");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | ACCEPTED BY SECTOR2");

        // A take needs its second entry, and the new owner shows once the frame applies it.
        run(&mut runner, 10 * SECOND_US, "SELECT ABC101");
        run(&mut runner, 10 * SECOND_US, "ACTOR 2");
        run(&mut runner, 10 * SECOND_US, "HO_TAKE 2");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | ACCEPTED BY SECTOR2");
        run(&mut runner, 11 * SECOND_US, "ENTER");
        run(&mut runner, 11 * SECOND_US, "NEXT");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR2 | CURRENT");

        // The line does not target anything: with no new selection a command is not sendable.
        run(&mut runner, 12 * SECOND_US, "ASSIGNED 31000");
        assert!(runner.queue.is_empty());
        assert!(journal(&runner).contains("NOT SENDABLE: SELECT one bound current flight"));
        let _ = fs::remove_dir_all(output);
    }

    // REQ: OA-UI-022, OA-DSP-112
    #[test]
    fn deselecting_selecting_another_or_losing_input_ends_the_line() {
        let (mut runner, output) = runner("ownership-end");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "SELECT ABC101");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | CURRENT");
        // A select that is refused deselects, and the line stays gone through later frames.
        run(&mut runner, 0, "SELECT ABC103");
        no_line(&runner);
        run(&mut runner, 0, "NEXT");
        no_line(&runner);
        // Input lost clears it and the scope's own selection.
        run(&mut runner, 0, "SELECT ABC101");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | CURRENT");
        runner.input_lost(77, "EVDEV", stamp(SECOND_US)).unwrap();
        assert!(runner.selected.is_none());
        no_line(&runner);
        assert_eq!(
            rows(&journal(&runner), "CLEAR_SELECTION")
                .iter()
                .filter(|row| row.starts_with("CLEAR_SELECTION\tINPUT_LOSS\t"))
                .count(),
            1
        );
        run(&mut runner, 0, "NEXT");
        no_line(&runner);
        // The frame clears the selection but not the followed flight, and losing input still
        // ends the line.
        run(&mut runner, 0, "SELECT ABC101");
        run(&mut runner, 0, "NEXT");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | CURRENT");
        runner
            .input_lost(79, "EVDEV", stamp(3 * SECOND_US))
            .unwrap();
        no_line(&runner);
        // Input lost again with nothing followed clears nothing more.
        let cleared = rows(&journal(&runner), "CLEAR_SELECTION").len();
        runner
            .input_lost(78, "EVDEV", stamp(2 * SECOND_US))
            .unwrap();
        assert_eq!(rows(&journal(&runner), "CLEAR_SELECTION").len(), cleared);
        let _ = fs::remove_dir_all(output);
    }

    // REQ: OA-UI-022, OA-DSP-112
    #[test]
    fn an_offer_refused_as_stale_shows_as_stale_for_its_frame_while_the_owner_stays() {
        // The next receipt is 6 s after the 8 s one, so an entry typed before it has aged out.
        let row = |seconds: u64, sequence: u64| {
            format!("v1\t{seconds}000000000\t{seconds}000000000\t{sequence}\tSURVEILLANCE\t00000000000000000000000000000001\tABC101\tZAU1\tPOS\t410000000\t-869900000\t10000\t100000\t0\t0\tCALLSIGN\tABC101\n")
        };
        let rows = row(14, 13) + &row(15, 14) + &row(16, 15);
        let (mut runner, output) = runner_with_rows("stale", 8_000_000_000, &rows);
        for _ in 0..6 {
            run(&mut runner, 0, "NEXT");
        }
        run(&mut runner, 0, "SELECT ABC101");
        run(&mut runner, 0, "ACTOR 1");
        run(&mut runner, 0, "HO_OFFER 2");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | CURRENT");
        run(&mut runner, 0, "NEXT");
        assert!(
            journal(&runner).contains("REFUSED: OPERATOR TRACK EVIDENCE IS STALE"),
            "{}",
            journal(&runner)
        );
        line_is(
            &runner,
            "FLIGHT ABC101 OWNER SECTOR1 | STALE OFFER TO SECTOR2",
        );
        // The refusal belongs to its own frame: the next frame leaves nothing of it.
        run(&mut runner, 0, "NEXT");
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | CURRENT");
        // An offer refused for want of authority, not as stale, shows nothing of itself.
        run(&mut runner, 0, "SELECT ABC101");
        run(&mut runner, 0, "ACTOR 2");
        run(&mut runner, 0, "HO_OFFER 1");
        run(&mut runner, 0, "NEXT");
        assert!(journal(&runner).contains("REFUSED: OPERATOR UNIT HAS NO AUTHORITY"));
        line_is(&runner, "FLIGHT ABC101 OWNER SECTOR1 | CURRENT");
        let _ = fs::remove_dir_all(output);
    }

    // REQ: OA-REG-016, OA-DSP-112
    #[test]
    fn input_lost_before_any_frame_has_no_selection_to_clear() {
        let (mut runner, output) = runner("ownership-lost-early");
        runner.input_lost(1, "EVDEV", stamp(0)).unwrap();
        assert!(rows(&journal(&runner), "CLEAR_SELECTION").is_empty());
        assert_eq!(rows(&journal(&runner), "INPUT_LOSS").len(), 1);
        let _ = fs::remove_dir_all(output);
    }

    fn journal(runner: &SessionRunner) -> String {
        String::from_utf8(operator_journal_bytes(&runner.journal).to_vec()).unwrap()
    }

    fn run(runner: &mut SessionRunner, at_us: u64, line: &str) {
        let action = parse_action(line).unwrap();
        assert!(!runner.action(action, stamp(at_us)).unwrap());
    }

    fn rows(journal: &str, kind: &str) -> Vec<String> {
        journal
            .lines()
            .filter(|line| line.starts_with(&format!("{kind}\t")))
            .map(str::to_owned)
            .collect()
    }

    // REQ: OA-DSP-117
    // REQ: OA-DEMO-004
    #[test]
    fn the_console_reads_the_pilot_words_for_training_and_a_lower_case_word_is_unknown() {
        // The three words are the simulated pilot's (OA-TRN-012): the grammar reads them, a live
        // session refuses each with its reason and counts it, and none has a form on the wire.
        for line in ["heading 270", "speed 250", "resume"] {
            assert_eq!(
                parse_action(line),
                Err("unknown or malformed console action".to_owned()),
                "{line}"
            );
        }
        for line in ["HEADING 270", "SPEED 250", "RESUME"] {
            assert!(matches!(parse_action(line), Ok(Action::Pilot(_))), "{line}");
        }
    }

    #[test]
    fn controller_tool_entries_parse_and_refuse_with_a_reason() {
        use oa_display::core::ctl_tools::{Anchor, CtlCommand, CtlKind};
        assert_eq!(
            parse_action("RBL ABC101 ABC102"),
            Ok(Action::Ctl(CtlCommand::Line(
                Anchor::Target(0xABC101),
                Anchor::Target(0xABC102)
            )))
        );
        assert_eq!(
            parse_action("RBL ABC101 41.5,-87.25"),
            Ok(Action::Ctl(CtlCommand::Line(
                Anchor::Target(0xABC101),
                Anchor::Point {
                    lat_e7: 415_000_000,
                    lon_e7: -872_500_000
                }
            )))
        );
        assert_eq!(
            parse_action("HALO ABC101 5"),
            Ok(Action::Ctl(CtlCommand::Halo(0xABC101, 50)))
        );
        assert_eq!(
            parse_action("HALO ABC101 2.5"),
            Ok(Action::Ctl(CtlCommand::Halo(0xABC101, 25)))
        );
        assert!(parse_action("HALO ABC101 0").is_err());
        assert!(parse_action("HALO ABC101 101").is_err());
        assert!(parse_action("HALO ABC101 2.55").is_err());
        assert!(parse_action("RBL ABC101 91,0").is_err());
        assert!(parse_action("SEP ABC101 0").is_err());
        assert_eq!(
            parse_action("TRAIL 10"),
            Ok(Action::Ctl(CtlCommand::Trail(10)))
        );
        assert!(parse_action("TRAIL -1").is_err());
        assert_eq!(
            parse_action("LOOK ZAU12"),
            Ok(Action::Ctl(CtlCommand::Look(*b"ZAU12\0\0\0")))
        );
        assert!(parse_action("LOOK zau").is_err());
        assert_eq!(
            parse_action("CLEAR ALL"),
            Ok(Action::Ctl(CtlCommand::Clear(CtlKind::All)))
        );
        assert!(parse_action("CLEAR EVERYTHING").is_err());
    }

    // REQ: OA-DSP-117
    #[test]
    fn controller_tool_clear_kinds_and_the_bounds_of_points_radii_and_names_parse_exactly() {
        use oa_display::core::ctl_tools::{Anchor, CtlCommand, CtlKind, MAX_HALO_TENTHS};
        for (word, kind) in [
            ("RBL", CtlKind::Lines),
            ("HALO", CtlKind::Halos),
            ("SEP", CtlKind::Seps),
            ("LOOK", CtlKind::Looks),
        ] {
            assert_eq!(
                parse_action(&format!("CLEAR {word}")),
                Ok(Action::Ctl(CtlCommand::Clear(kind))),
                "{word}"
            );
        }
        // A point has an optional sign, at least one digit and at most seven fraction digits, and
        // the sign is read once.
        let point = |text: &str| parse_action(&format!("RBL ABC101 {text}"));
        assert_eq!(
            point("1.1234567,-0.5"),
            Ok(Action::Ctl(CtlCommand::Line(
                Anchor::Target(0xABC101),
                Anchor::Point {
                    lat_e7: 11_234_567,
                    lon_e7: -5_000_000
                }
            )))
        );
        for bad in [
            "1.12345678,0",
            "1.2a,0",
            "--5,0",
            "-+5,0",
            "+-5,0",
            "1a,0",
            ".5,0",
            ",0",
        ] {
            assert!(point(bad).is_err(), "{bad}");
        }
        // A halo is 0.1 to the table's largest radius, to one decimal.
        let halo = |text: &str| parse_action(&format!("HALO ABC101 {text}"));
        let top = format!("{}.{}", MAX_HALO_TENTHS / 10, MAX_HALO_TENTHS % 10);
        assert_eq!(
            halo(&top),
            Ok(Action::Ctl(CtlCommand::Halo(0xABC101, MAX_HALO_TENTHS)))
        );
        let over = format!("{}.{}", MAX_HALO_TENTHS / 10, MAX_HALO_TENTHS % 10 + 1);
        assert!(halo(&over).is_err());
        assert!(halo("1.x").is_err());
        // A name is one to eight uppercase letters or digits.
        assert_eq!(
            parse_action("LOOK ABCDEFGH"),
            Ok(Action::Ctl(CtlCommand::Look(*b"ABCDEFGH")))
        );
        assert!(parse_action("LOOK ABCDEFGHI").is_err());
    }

    // REQ: OA-DSP-117
    #[test]
    fn each_accepted_controller_tool_entry_shows_its_label_on_the_console_row() {
        let (mut runner, _output) = runner("ctl-labels");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        for line in [
            "RBL ABC101 ABC102",
            "HALO ABC101 3",
            "SEP ABC101 ABC102",
            "TRAIL 4",
            "LOOK ZAU12",
            "CLEAR ALL",
        ] {
            run(&mut runner, 0, line);
        }
        let labels: Vec<String> = rows(&journal(&runner), "CONSOLE")
            .iter()
            .filter_map(|row| row.split('\t').nth(4).map(str::to_owned))
            .collect();
        for want in [
            "RBL SET",
            "HALO ABC101 3.0 NM",
            "SEP SET",
            "TRAIL 4 FROM NEXT FRAME",
            "LOOK ZAU12 FROM NEXT FRAME",
            "CLEARED",
        ] {
            assert!(labels.iter().any(|l| l == want), "{want}: {labels:?}");
        }
    }

    // REQ: OA-REG-072
    #[test]
    fn a_recording_row_is_too_long_only_over_the_line_limit() {
        let row = |len: usize| format!("OA-RS\t1\n{}\n", "x".repeat(len));
        let limit = MAX_EVENT_LINE_BYTES;
        let at = parse_recording(row(limit).as_bytes()).unwrap_err();
        assert!(at.starts_with("input: "), "{at}");
        for over in [limit + 1, limit + 2] {
            let error = parse_recording(row(over).as_bytes()).unwrap_err();
            assert_eq!(
                error,
                "recording event row exceeds input line limit; REPORT TO TECHNICIAN"
            );
        }
    }

    // REQ: OA-REG-072
    #[test]
    fn set_aside_rows_are_listed_up_to_the_bound_and_counted_beyond_it() {
        let source = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap();
        let mut lines = source.lines();
        let mut dirty = format!("{}\n", lines.next().unwrap());
        for _ in 0..crate::runtime::MAX_REJECTED_ROWS + 2 {
            dirty.push_str("bad row\n");
        }
        for line in lines {
            dirty.push_str(line);
            dirty.push('\n');
        }
        let mut aside = SetAsideRows::default();
        parse_recording_set_aside(dirty.as_bytes(), &mut aside).unwrap();
        assert_eq!(aside.rows.len(), crate::runtime::MAX_REJECTED_ROWS);
        assert_eq!(aside.unlisted, 2);
        let last = aside.rows.last().unwrap().0.line;
        assert_eq!(last, crate::runtime::MAX_REJECTED_ROWS as u64 + 1);
    }

    // REQ: OA-REG-072
    #[test]
    fn a_set_aside_row_is_refused_in_the_frame_of_the_group_after_it_and_not_before() {
        use crate::runtime::{regional_rejected_rows, RejectedRow};
        let (mut runner, _output) = runner("aside-timing");
        let kind = crate::input::InputError::BadFieldCount;
        runner.set_aside = SetAsideRows {
            rows: vec![
                (RejectedRow { line: 2, kind }, 0),
                (RejectedRow { line: 9, kind }, 1),
            ],
            unlisted: 0,
            share_refused: [0; 5],
        };
        let lines = |runner: &SessionRunner| -> Vec<u64> {
            regional_rejected_rows(&runner.runtime)
                .0
                .iter()
                .map(|row| row.line)
                .collect()
        };
        assert!(lines(&runner).is_empty());
        run(&mut runner, 0, "NEXT");
        assert_eq!(lines(&runner), [2]);
        run(&mut runner, 0, "NEXT");
        assert_eq!(lines(&runner), [2, 9]);
    }

    // REQ: OA-REG-016
    #[test]
    fn the_device_session_refuses_an_idle_limit_outside_one_to_the_maximum_before_any_device() {
        let device = |idle_limit_seconds| NativeConsoleConfig {
            drm: "/dev/null",
            tty: "/dev/null",
            connector: 0,
            input_device: "/dev/null",
            idle_limit_seconds,
        };
        let input = Path::new("/nonexistent/oa-operator-input.tsv");
        let output = std::env::temp_dir().join("oa-operator-device-refused");
        let source = crate::cli::ModelSource::Synthetic;
        for bad in [0, NATIVE_IDLE_LIMIT_SECONDS + 1] {
            assert_eq!(
                run_device_session(input, &output, &source, &device(bad), None),
                Err("native idle limit must be 1..=300 seconds".to_owned())
            );
        }
        // Within the limit the next refusal is the unreadable input, still before any device.
        let error = run_device_session(
            input,
            &output,
            &source,
            &device(NATIVE_IDLE_LIMIT_SECONDS),
            None,
        )
        .unwrap_err();
        assert!(error.starts_with("guarded input"), "{error}");
    }

    // REQ: OA-DSP-117
    #[test]
    fn a_tool_row_says_when_a_target_is_not_on_the_scope_and_is_unchanged_when_it_is() {
        let (mut runner, _output) = runner("ctl-off-scope");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        // 0xFFFFF1 is in no frame of the synthetic session.
        for (entry, row) in [
            ("RBL ABC101 ABC102", "RBL SET"),
            ("RBL ABC101 FFFFF1", "RBL SET, TARGET NOT ON SCOPE"),
            ("RBL FFFFF1 ABC101", "RBL SET, TARGET NOT ON SCOPE"),
            ("RBL FFFFF1 41.5,-87.25", "RBL SET, TARGET NOT ON SCOPE"),
            ("HALO FFFFF1 3", "HALO FFFFF1 3.0 NM, TARGET NOT ON SCOPE"),
            ("SEP ABC101 FFFFF1", "SEP SET, TARGET NOT ON SCOPE"),
            ("SEP FFFFF1 ABC102", "SEP SET, TARGET NOT ON SCOPE"),
            ("HALO ABC101 3", "HALO ABC101 3.0 NM"),
            ("SEP ABC101 ABC102", "SEP SET"),
        ] {
            run(&mut runner, 0, entry);
            let last = journal(&runner)
                .lines()
                .rev()
                .find(|line| line.starts_with("CONSOLE\t"))
                .unwrap()
                .to_owned();
            assert_eq!(
                last.rsplit('\t').nth(1).unwrap_or(""),
                row,
                "{entry}: {last}"
            );
        }
    }

    // REQ: OA-DSP-117
    #[test]
    fn controller_tools_draw_follow_refuse_and_leave_flights_alone() {
        let (mut runner, output) = runner("ctl-tools");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        let before = regional_pixels(&runner.runtime).unwrap().to_vec();
        run(&mut runner, 0, "RBL ABC101 ABC102");
        run(&mut runner, 0, "HALO ABC101 3");
        run(&mut runner, 0, "SEP ABC101 ABC102");
        let with_tools = regional_pixels(&runner.runtime).unwrap().to_vec();
        let differing = before
            .iter()
            .zip(&with_tools)
            .filter(|(a, b)| a != b)
            .count();
        assert!(differing > 500, "tools drew {differing} bytes");
        std::fs::write(output.join("ctl-tools.rgba"), &with_tools).unwrap();
        // The bounds refuse with a reason, journaled.
        for pair in [
            "ABC101 41.0,-87.0",
            "ABC101 41.1,-87.0",
            "ABC101 41.2,-87.0",
            "ABC101 41.3,-87.0",
        ] {
            run(&mut runner, 0, &format!("RBL {pair}"));
        }
        assert!(journal(&runner).contains("RBL table full (4 lines)"));
        run(&mut runner, 0, "TRAIL 10");
        assert_eq!(crate::runtime::regional_trail_n(&runner.runtime), (10, 10));
        run(&mut runner, 0, "CLEAR ALL");
        // Tools are aids: no entry was queued for a flight and the journal records each one.
        assert!(runner.queue.is_empty());
        assert!(!rows(&journal(&runner), "CTL").is_empty());
        run(&mut runner, 0, "NEXT");
    }

    /// Two stationary aircraft 85 m apart at 10,000 ft, reported every 10 s from 6 s to 126 s:
    /// the conflict between ABC101 and ABC102 that the synthetic session opens at 5 s goes on.
    fn conflict_rows() -> String {
        // ABC102 gets the identity ABC101 has, so a controller can name it.
        let mut rows = String::new();
        for (n, second) in (6..=130_u64).step_by(10).enumerate() {
            let ns = second * 1_000_000_000;
            let seq = 100 + 2 * n;
            rows.push_str(&format!(
                "v1\t{ns}\t{ns}\t{seq}\tSURVEILLANCE\t00000000000000000000000000000001\tABC101\tZAU1\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tABC101\n"
            ));
            rows.push_str(&format!(
                "v1\t{ns}\t{ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000002\tABC102\tZAU1\tPOS\t410000000\t-869990000\t10000\t0\t0\t0\tCALLSIGN\tABC102\n",
                seq + 1
            ));
            if n == 0 {
                rows.push_str(&format!("v1\t{ns}\t{ns}\t20\tFLIGHT\t00000000000000000000000000000002\tABC102\tZAU1\tFLIGHT\tIDENTITY\tABC102\tKAAA\tKBBB\n"));
            }
        }
        rows
    }

    /// The data blocks on the scope now that carry the `CI` tag.
    fn ci_blocks(runner: &SessionRunner) -> usize {
        crate::runtime::regional_text_rows_for_test(&runner.runtime)
            .iter()
            .filter(|text| text.split(' ').any(|word| word == "CI"))
            .count()
    }

    // Derivation: the synthetic session's ABC101 and ABC102 are in conflict from its second frame,
    // and the extra rows keep them 85 m apart and reported every 10 s. At the 6 s frame the
    // actor, unit 1, selects ABC101 and suppresses the pair with ABC102 (address ABC102): the
    // entry is accepted and audited, and from the next frame both data blocks carry `CI`. The
    // suppression is for 120 s, so it runs to 126 s: at 116 s both blocks still carry the mark; at
    // the 126 s frame it is gone and the chain holds one end record, EXPIRED, under principal 1,
    // dated 126 s.
    // REQ: OA-CA-035, OA-CA-060, OA-CA-061, OA-AUDIT-005
    #[test]
    fn a_console_pair_suppression_marks_both_blocks_and_its_expiry_is_audited() {
        let (mut runner, output) = runner_with_rows("ca-suppress", 5_000_000_000, &conflict_rows());
        // The synthetic model ships no facility preset, which permits no suppression; an issued
        // package carries one. Give the runner a runtime on a preset that allows 120 s.
        let (model, model_sha, _) = load_model(&crate::cli::ModelSource::Synthetic).unwrap();
        let preset = "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=120000000000\nallow_military_group_suppression=false\n";
        runner.runtime = crate::runtime::regional_new_with_ca_preset_and_profile_for_test(
            model,
            model_sha,
            *b"ZAU1",
            crate::surveillance::SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            crate::runtime::OPERATOR_REGIONAL_RUN_PROFILE,
            preset.as_bytes(),
        )
        .unwrap();
        crate::runtime::regional_set_entry_audit(
            &mut runner.runtime,
            crate::alert_control::AlertControlAudit {
                audit_log: output.join(ENTRY_AUDIT_FILE),
                checkpoint: oa_audit_core::genesis(),
                registry: crate::entry_audit::local_unit_registry().unwrap(),
            },
        );
        for _ in 0..5 {
            run(&mut runner, 0, "NEXT");
        }
        let frame = runner.current_frame.as_ref().unwrap();
        assert_eq!(frame.surveillance.time_ns, 6_000_000_000);
        assert_eq!(frame.surveillance.ca_open.len(), 1, "the conflict is open");
        assert_eq!(ci_blocks(&runner), 0);
        run(&mut runner, 0, "SELECT ABC101");
        run(&mut runner, 0, "ACTOR 1");
        run(&mut runner, 0, "CA_SUPPRESS ABC102");
        let entered = rows(&journal(&runner), "CA_CONTROL");
        assert_eq!(entered.len(), 1, "{}", journal(&runner));
        assert!(entered[0].contains("ACCEPTED"), "{entered:?}");

        // 16 s to 116 s: in force.
        for _ in 0..11 {
            run(&mut runner, 0, "NEXT");
            let frame = runner.current_frame.as_ref().unwrap();
            assert!(frame.surveillance.time_ns < 126_000_000_000);
            assert_eq!(
                ci_blocks(&runner),
                2,
                "both blocks at {} ns",
                frame.surveillance.time_ns
            );
        }
        let checkpoint = crate::runtime::regional_entry_checkpoint(&runner.runtime).unwrap();
        let end_records = |checkpoint| {
            let mut ends = 0;
            let mut last = None;
            oa_audit_log::shell::read_records(
                &output.join(ENTRY_AUDIT_FILE),
                checkpoint,
                &mut |record: oa_audit_core::Record| {
                    let details = &record.event.details[..usize::from(record.event.details_len)];
                    if String::from_utf8_lossy(details).contains("\nop\tend\n") {
                        ends += 1;
                        last = Some(record);
                    }
                },
            )
            .unwrap();
            (ends, last)
        };
        assert_eq!(end_records(checkpoint).0, 0, "nothing ended yet");

        // 126 s: the 120 s are over.
        run(&mut runner, 0, "NEXT");
        let frame = runner.current_frame.as_ref().unwrap();
        assert_eq!(frame.surveillance.time_ns, 126_000_000_000);
        assert_eq!(ci_blocks(&runner), 0);
        let checkpoint = crate::runtime::regional_entry_checkpoint(&runner.runtime).unwrap();
        let (ends, last) = end_records(checkpoint);
        assert_eq!(ends, 1);
        let record = last.unwrap();
        assert_eq!(record.event.principal, 1);
        assert_eq!(record.event.time_ns, 126_000_000_000);
        let details = &record.event.details[..usize::from(record.event.details_len)];
        assert!(String::from_utf8_lossy(details).contains("\noperator_reason\tEXPIRED\n"));
        let _ = fs::remove_dir_all(output);
    }

    /// A runner on the conflict rows with a facility preset that allows a 120 s suppression, military
    /// group suppression and a 60 s area inhibit up to 5 degrees across, and a registry of principal
    /// 51 (operate), 52 (monitor) and 53 (configure). Test values, not facility minima.
    fn control_runner(name: &str) -> (SessionRunner, PathBuf) {
        control_runner_on(name, &conflict_rows(), false)
    }

    /// The control runner over `rows`, with the intruder alert on when `mci` (14 km, 1,000 ft).
    fn control_runner_on(name: &str, rows: &str, mci: bool) -> (SessionRunner, PathBuf) {
        let (mut runner, output) = runner_with_rows(name, 5_000_000_000, rows);
        let (model, model_sha, _) = load_model(&crate::cli::ModelSource::Synthetic).unwrap();
        let preset = "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=120000000000\nallow_military_group_suppression=true\ninhibit_max_duration_ns=60000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\n";
        runner.runtime = crate::runtime::regional_new_with_ca_preset_and_profile_for_test(
            model,
            model_sha,
            *b"ZAU1",
            crate::surveillance::SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            crate::runtime::OPERATOR_REGIONAL_RUN_PROFILE,
            preset.as_bytes(),
        )
        .unwrap();
        crate::runtime::regional_set_entry_audit(
            &mut runner.runtime,
            crate::alert_control::AlertControlAudit {
                audit_log: output.join(ENTRY_AUDIT_FILE),
                checkpoint: oa_audit_core::genesis(),
                registry: oa_audit_core::parse_principal_registry(
                    b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n51\toperate\n52\tmonitor\n53\tconfigure\n",
                )
                .unwrap(),
            },
        );
        if mci {
            let config = crate::mci_session::parse_config(
                b"look_ahead_s 60\nbase_ft 0\nhorizontal_m 14000\nvertical_ft 1000\n",
            )
            .unwrap();
            crate::runtime::regional_enable_mci(&mut runner.runtime, &config).unwrap();
        }
        for _ in 0..5 {
            run(&mut runner, 0, "NEXT");
        }
        (runner, output)
    }

    /// The outcome line of the newest control command in the journal.
    fn last_control(runner: &SessionRunner) -> String {
        let all = rows(&journal(runner), "CA_CONTROL");
        all.last().unwrap().rsplit('\t').next().unwrap().to_owned()
    }

    fn control_count(runner: &SessionRunner) -> usize {
        rows(&journal(runner), "CA_CONTROL").len()
    }

    fn scope_rows(runner: &SessionRunner, prefix: &str) -> Vec<String> {
        crate::runtime::regional_text_rows_for_test(&runner.runtime)
            .into_iter()
            .filter(|text| text.starts_with(prefix))
            .collect()
    }

    fn audit_records(runner: &SessionRunner, output: &Path) -> usize {
        let checkpoint = crate::runtime::regional_entry_checkpoint(&runner.runtime).unwrap();
        let mut n = 0;
        oa_audit_log::shell::read_records(&output.join(ENTRY_AUDIT_FILE), checkpoint, &mut |_| {
            n += 1;
        })
        .unwrap();
        n
    }

    const SQUARE: &str = "40.0,-88.0/42.0,-88.0/42.0,-86.0/40.0,-86.0";

    // Derivation: every refusal below is a command that must change nothing. Each one is journaled
    // with its reason, the conflict-alert strip notice stays absent and no terrain row shows an
    // inhibit. Unknown principal 99, monitor 52 and principal 0 are refused before an audit record
    // can be made (no valid role); the other five are refused by the facility policy or the role
    // claim and each is on the chain as refused, so the chain holds exactly 5 records.
    // REQ: OA-CA-062
    #[test]
    fn a_refused_control_command_changes_nothing_and_says_why() {
        let (mut runner, output) = control_runner("ca-control-refused");
        let refusals = [
            ("CA_GROUP 99 operate 60 ABC101,ABC102 EXERCISE", "alert control principal refused: UnknownPrincipal; REPORT TO TECHNICIAN"),
            ("CA_GROUP 52 monitor 60 ABC101,ABC102 EXERCISE", "alert control principal refused: RoleDenied; REPORT TO TECHNICIAN"),
            ("CA_GROUP 0 operate 60 ABC101,ABC102 EXERCISE", "audit principal and timestamp must be positive; REPORT TO TECHNICIAN"),
            ("CA_GROUP 51 configure 60 ABC101,ABC102 EXERCISE", "the principal's role is Operate, not the Configure claimed; REPORT TO TECHNICIAN"),
            ("CA_GROUP 53 operate 60 ABC101,ABC102 EXERCISE", "the principal's role is Configure, not the Operate claimed; REPORT TO TECHNICIAN"),
            ("CA_GROUP 51 operate 121 ABC101,ABC102 EXERCISE", "the duration exceeds the facility maximum suppression; give a shorter duration"),
            ("CA_GROUP 51 operate 60 ABC101 EXERCISE", "a group needs two to 64 tracks"),
            ("CA_INHIBIT 53 configure 60 0 60000 30.0,-88.0/42.0,-88.0/42.0,-86.0 EXERCISE", "the area exceeds the facility extent limit; give a smaller area"),
            ("CA_INHIBIT 53 configure 61 0 60000 40.0,-88.0/42.0,-88.0/42.0,-86.0/40.0,-86.0 EXERCISE", "the duration exceeds the facility maximum; give a shorter duration"),
            ("TERRAIN_INHIBIT 53 configure 7 EXERCISE", "no adapted volume has that number; give a volume the facility adapted"),
            ("CA_REMOVE 53 configure group 1 NOTHING THERE", "no such control in force; check the id"),
        ];
        for (n, (line, reason)) in refusals.iter().enumerate() {
            run(&mut runner, 0, line);
            assert_eq!(control_count(&runner), n + 1);
            let outcome = last_control(&runner);
            assert!(
                outcome.ends_with(&format!(" REFUSED: {reason}")),
                "{line}: {outcome}"
            );
        }
        run(&mut runner, 0, "NEXT");
        assert!(scope_rows(&runner, "CA SUPPRESSIONS").is_empty());
        assert!(scope_rows(&runner, "MSAW ").is_empty());
        // 3 refused before audit; 8 on the chain as refused.
        assert_eq!(audit_records(&runner, &output), 8);
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: principal 51 (operate) suppresses the group of both aircraft for 60 s, principal
    // 53 (configure) inhibits conflict alert in a 2 by 2 degree square around them, then inhibits
    // terrain warning in the adapted volume 7. The strip counts the group and the
    // area, the terrain net's line on the scope shows one inhibit while it is in force, and 53
    // removes the terrain inhibit and the group by number: the strip and the terrain line go back.
    // Every accepted command is on the chain, 5 records.
    // REQ: OA-CA-062
    #[test]
    fn the_console_takes_a_group_an_area_and_a_terrain_inhibit_and_removes_them() {
        let (mut runner, output) = control_runner("ca-control-accepted");
        let accepted_id = |runner: &SessionRunner, label: &str| -> u32 {
            let outcome = last_control(runner);
            let rest = outcome
                .strip_prefix(label)
                .and_then(|r| r.strip_prefix(" ACCEPTED "));
            assert!(rest.is_some(), "{label}: {outcome}");
            rest.unwrap().split(' ').next().unwrap().parse().unwrap()
        };
        run(
            &mut runner,
            0,
            "CA_GROUP 51 operate 60 ABC101,ABC102 EXERCISE",
        );
        let group = accepted_id(&runner, "CA_GROUP P51");
        run(
            &mut runner,
            0,
            &format!("CA_INHIBIT 53 configure 60 0 60000 {SQUARE} EXERCISE"),
        );
        let area = accepted_id(&runner, "CA_INHIBIT P53");
        run(&mut runner, 0, "NEXT");
        assert_eq!(
            scope_rows(&runner, "CA SUPPRESSIONS"),
            ["CA SUPPRESSIONS 1 INHIBITS 1 ENDED 0"]
        );
        let volumes = crate::terrain_volumes::parse_volumes_file(
            format!("volume 7 0 60000 {SQUARE}\n").as_bytes(),
        )
        .unwrap();
        crate::runtime::regional_enable_terrain_volumes(&mut runner.runtime, &volumes).unwrap();
        run(&mut runner, 0, "TERRAIN_INHIBIT 53 configure 7 EXERCISE");
        let terrain = accepted_id(&runner, "TERRAIN_INHIBIT P53");
        run(&mut runner, 0, "NEXT");
        assert_eq!(
            scope_rows(&runner, "MSAW "),
            ["MSAW NO END BY P53: EXERCISE"]
        );
        assert_eq!(
            scope_rows(&runner, "CA SUPPRESSIONS"),
            ["CA SUPPRESSIONS 1 INHIBITS 1 ENDED 0"],
            "a terrain inhibit is not a conflict-alert inhibit"
        );
        run(
            &mut runner,
            0,
            &format!("CA_REMOVE 53 configure terrain {terrain} DONE"),
        );
        assert!(
            last_control(&runner).contains("ACCEPTED"),
            "{}",
            last_control(&runner)
        );
        run(
            &mut runner,
            0,
            &format!("CA_REMOVE 53 configure group {group} DONE"),
        );
        assert!(
            last_control(&runner).contains("ACCEPTED"),
            "{}",
            last_control(&runner)
        );
        run(&mut runner, 0, "NEXT");
        assert!(scope_rows(&runner, "MSAW ").is_empty());
        assert_eq!(
            scope_rows(&runner, "CA SUPPRESSIONS"),
            ["CA SUPPRESSIONS 0 INHIBITS 1 ENDED 2"]
        );
        let _ = area;
        assert_eq!(audit_records(&runner, &output), 5);
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: the actor, unit 1, suppresses the pair with ABC102 (principal 1 is `operate`),
    // which marks both blocks `CI`. Principal 53 then names the number as a group and is refused
    // with the actual kind, audited, and both blocks keep the mark; naming it as a pair ends it and
    // the marks go at the next frame. The chain holds the suppression, the refusal and the
    // removal, 3 records.
    // REQ: OA-CA-062
    #[test]
    fn a_console_removal_of_a_pair_names_its_kind() {
        let (mut runner, output) = control_runner("ca-control-pair");
        run(&mut runner, 0, "SELECT ABC101");
        run(&mut runner, 0, "ACTOR 1");
        run(&mut runner, 0, "CA_SUPPRESS ABC102");
        let outcome = last_control(&runner);
        let id: u32 = outcome
            .strip_prefix("CA_SUPPRESS 00ABC101 00ABC102 ACCEPTED ")
            .and_then(|rest| rest.split(' ').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(u32::MAX);
        assert_ne!(id, u32::MAX, "{outcome}");
        run(&mut runner, 0, "NEXT");
        assert_eq!(ci_blocks(&runner), 2);
        run(
            &mut runner,
            0,
            &format!("CA_REMOVE 53 configure group {id} WRONG KIND"),
        );
        assert!(
            last_control(&runner).ends_with(&format!(
                "REFUSED: control {id} is a pair control, not a group control; give the control's own kind"
            )),
            "{}",
            last_control(&runner)
        );
        run(&mut runner, 0, "NEXT");
        assert_eq!(ci_blocks(&runner), 2, "the refused removal ended nothing");
        run(
            &mut runner,
            0,
            &format!("CA_REMOVE 53 configure pair {id} DONE"),
        );
        assert!(
            last_control(&runner)
                .starts_with(&format!("CA_REMOVE pair {id} P53 ACCEPTED {id} AUDIT")),
            "{}",
            last_control(&runner)
        );
        run(&mut runner, 0, "NEXT");
        assert_eq!(ci_blocks(&runner), 0);
        assert_eq!(audit_records(&runner, &output), 3);
        let _ = fs::remove_dir_all(output);
    }

    /// Rows of the intruder tests: the aircraft `ABD201` holds a flight owned by `SECTOR1`, and
    /// `ABD202`, 12 km east of it (outside the 5 NM two aircraft not eligible for 3 NM are held to,
    /// OA-CA-070, widened by their position radii), has none. Reported every second from 6 s to 30 s.
    fn intruder_rows() -> String {
        let mut rows = String::new();
        for (n, second) in (6..=30_u64).enumerate() {
            let ns = second * 1_000_000_000;
            let seq = 1000 + 8 * n;
            rows.push_str(&format!(
                "v1\t{ns}\t{ns}\t{seq}\tSURVEILLANCE\t00000000000000000000000000000000\tABD201\tZAU1\tPOS\t405000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tABD201\n"
            ));
            rows.push_str(&format!(
                "v1\t{ns}\t{ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\tABD202\tZAU1\tPOS\t405000000\t-868574000\t10000\t0\t0\t0\tCALLSIGN\tABD202\n",
                seq + 1
            ));
            if n == 0 {
                for (i, body) in [
                    "FLIGHT\tPLAN\tPLAN00000001\t2",
                    "FLIGHT\tADDRESS",
                    "FLIGHT\tIDENTITY_PARTIAL\tABD201\t-\t-",
                    "FLIGHT\tASSIGNED\t12000",
                    "FLIGHT\tOWNER\tSECTOR1",
                ]
                .iter()
                .enumerate()
                {
                    rows.push_str(&format!(
                        "v1\t{ns}\t{ns}\t{}\tFLIGHT\t00000000000000000000000000000003\tABD201\tZAU1\t{body}\n",
                        seq + 2 + i
                    ));
                }
            }
        }
        rows
    }

    // Derivation: ABD201 holds a flight owned by SECTOR1 (unit 1) and ABD202 has none, 7 km east of
    // it: an intruder alert and no conflict alert. With ABD201 selected, unit 2 names ABD202 and is
    // refused, unaudited, for the reason of JO 7110.65BB 5-14-6c.4 (the position owns neither
    // flight); unit 1 names it and the entry is accepted, audited as an acknowledgement, although
    // ABD202 is no bound flight; the alert is then listed suppressed in the next frame.
    // REQ: OA-CA-085
    #[test]
    fn a_console_suppression_of_an_intruder_alert_is_held_to_the_owning_position() {
        let (mut runner, output) = control_runner_on("ca-suppress-mci", &intruder_rows(), true);
        for _ in 0..4 {
            run(&mut runner, 0, "NEXT");
        }
        run(&mut runner, 0, "SELECT ABD201");
        run(&mut runner, 0, "ACTOR 2");
        run(&mut runner, 0, "CA_SUPPRESS ABD202");
        assert_eq!(control_count(&runner), 0, "refused before any command");
        assert!(
            !output.join(ENTRY_AUDIT_FILE).exists(),
            "nothing is audited"
        );
        assert!(
            crate::runtime::regional_text_rows_for_test(&runner.runtime)
                .iter()
                .any(|text| text.contains("neither aircraft of the intruder alert")),
            "the refusal is on the console: {:?}",
            crate::runtime::regional_text_rows_for_test(&runner.runtime)
        );
        run(&mut runner, 0, "ACTOR 1");
        run(&mut runner, 0, "CA_SUPPRESS ABD202");
        assert!(
            last_control(&runner).starts_with("CA_SUPPRESS 00ABD201 00ABD202 ACCEPTED "),
            "{}",
            last_control(&runner)
        );
        assert_eq!(audit_records(&runner, &output), 1);
        run(&mut runner, 0, "NEXT");
        let shown = runner.runtime.presentation_frame().expect("a frame");
        assert!(shown.alerts.iter().any(|a| {
            a.net == oa_display_interface::NET_MODE_C_INTRUDER
                && a.ack == oa_display_interface::ACK_SUPPRESSED
        }));
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: a control line is bounded by `MAX_CONTROL_ACTION_BYTES`, every other line by 128.
    // The longest legal group (64 addresses of 7 digits, a 20 digit principal, `configure`, a 10
    // digit duration and a 32 character reason) is 595 bytes and the longest legal polygon
    // command (32 vertices, extreme altitudes) is 909; both parse. The longest terrain commands, which
    // take no area, are 113 and fit the 128 of every other line. White space pads a legal line
    // to exactly 1,024, which parses, and one byte more is refused with the bound named. The
    // control verb only lifts the bound as the first word.
    // REQ: OA-CA-062
    #[test]
    fn a_control_line_has_its_own_bound_and_other_lines_keep_128() {
        let reason = "ABCDEFGHIJKLMNOPQRSTUVWXYZ012345";
        let addresses = vec!["1ffffff"; 64].join(",");
        let group =
            format!("CA_GROUP 18446744073709551615 configure 4294967295 {addresses} {reason}");
        assert_eq!(group.len(), 595);
        assert!(matches!(parse_action(&group), Ok(Action::CaControl(_))));
        let vertices = vec!["-90.0000000,-180.0000000"; 32].join("/");
        let polygon = format!(
            "CA_INHIBIT 18446744073709551615 configure 4294967295 -2147483648 -2147483648 {vertices} {reason}"
        );
        assert_eq!(polygon.len(), 909);
        let aircraft = format!(
            "TERRAIN_INHIBIT_AIRCRAFT 18446744073709551615 configure 0xffffff BELOW_MIN_KNOWN {reason}"
        );
        assert!(aircraft.len() <= 113, "{}", aircraft.len());
        assert!(matches!(parse_action(&aircraft), Ok(Action::CaControl(_))));
        assert_eq!(action_limit(&aircraft), MAX_ACTION_BYTES);
        assert!(matches!(parse_action(&polygon), Ok(Action::CaControl(_))));
        let padded = |n: usize| {
            format!(
                "{}{}",
                polygon.replacen(" ", &" ".repeat(1 + n - polygon.len()), 1),
                ""
            )
        };
        assert_eq!(padded(1024).len(), 1024);
        assert!(parse_action(&padded(1024)).is_ok());
        assert_eq!(
            parse_action(&padded(1025)),
            Err("action must be at most 1024 printable ASCII bytes".to_owned())
        );
        let other = |n: usize| format!("SELECT ABC101{}", " ".repeat(n - 13));
        assert!(parse_action(&other(128)).is_ok());
        assert_eq!(
            parse_action(&other(129)),
            Err("action must be at most 128 printable ASCII bytes".to_owned())
        );
        let later_word = format!("NEXT {}", &group);
        assert!(parse_action(&later_word).is_err());
        assert_eq!(action_limit(&later_word), MAX_ACTION_BYTES);
        assert_eq!(action_limit("  CA_REMOVE 1"), MAX_CONTROL_ACTION_BYTES);
        assert_eq!(action_limit("CA_REMOVES 1"), MAX_ACTION_BYTES);
        assert_eq!(action_limit(""), MAX_ACTION_BYTES);
    }

    // Derivation: a legal group command padded with white space to exactly 1,024 bytes (256 more
    // than the 768 of `MAX_EVENT_LINE_BYTES`, the bound of the recorded-event reader) goes from the
    // script bytes through `parse_actions` (the script reader, which bounds each line by
    // `action_limit`) and `SessionRunner::action` to the audited alert-control table, and is
    // accepted; the typed-line buffer of the native console bounds a line by the same
    // `action_limit`. No control line is read as an event row, so the event reader, which would
    // refuse the same bytes as too long, is not between the console and the session.
    // REQ: OA-DSP-117
    #[test]
    fn a_1024_byte_control_line_passes_the_script_reader_and_reaches_the_audited_table() {
        let (mut runner, output) = control_runner("ca-control-1024");
        let head = "CA_GROUP 51 operate 60 ABC101,ABC102 EXERCISE";
        let line = format!(
            "CA_GROUP{}51 operate 60 ABC101,ABC102 EXERCISE",
            " ".repeat(1024 - head.len() + 1)
        );
        assert_eq!(line.len(), 1024);
        assert!(line.len() > MAX_EVENT_LINE_BYTES);
        assert_eq!(
            crate::parse_event_line(&line).err(),
            Some(crate::input::InputError::RowTooLong),
            "the event reader would refuse these bytes"
        );
        let actions = parse_actions(format!("{line}\nNEXT\n").as_bytes()).expect("script reader");
        assert_eq!(actions.len(), 2);
        for (at, action) in actions.into_iter().enumerate() {
            assert!(!runner.action(action, stamp(at as u64)).unwrap());
        }
        let text = journal(&runner);
        assert!(
            text.contains("CA_GROUP P51 ACCEPTED"),
            "the padded line was accepted: {text}"
        );
        assert_eq!(audit_records(&runner, &output), 1);
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: the limit is read from the first word only, and the typed line has room while it
    // is strictly under it. A line of 127 bytes of another action can take a byte and one of 128
    // cannot; a control line of 1,023 can and 1,024 cannot; the four control verbs, each alone,
    // lift the bound and a word that merely starts with one does not.
    // Mutation killed: `<` as `<=` or `>` in the room test, a verb dropped from the list, or the
    // bound taken from a later word.
    // REQ: OA-CA-062
    #[test]
    fn a_typed_line_has_room_exactly_below_its_own_limit() {
        let other = |n: usize| format!("SELECT {}", "A".repeat(n - 7));
        assert!(line_has_room(&other(127)));
        assert!(!line_has_room(&other(128)));
        assert!(!line_has_room(&other(129)));
        for verb in ["CA_GROUP", "CA_INHIBIT", "CA_REMOVE"] {
            assert_eq!(action_limit(verb), MAX_CONTROL_ACTION_BYTES, "{verb}");
            let line = |n: usize| format!("{verb}{}", " ".repeat(n - verb.len()));
            assert!(line_has_room(&line(1023)), "{verb}");
            assert!(!line_has_room(&line(1024)), "{verb}");
            assert!(!line_has_room(&line(1025)), "{verb}");
            assert_eq!(action_limit(&format!("{verb}S")), MAX_ACTION_BYTES);
            assert_eq!(action_limit(&format!("X {verb}")), MAX_ACTION_BYTES);
        }
        assert!(line_has_room(""));
    }

    // REQ: OA-CA-062
    #[test]
    fn the_control_verbs_reach_the_action_grammar_and_nothing_else_does() {
        let parsed = parse_action("CA_GROUP 51 operate 60 ABC101,ABC102 EXERCISE");
        assert!(matches!(parsed, Ok(Action::CaControl(_))), "{parsed:?}");
        let Ok(Action::CaControl(entry)) = parsed else {
            return;
        };
        assert_eq!(
            (entry.principal, entry.reason_text()),
            (51, "EXERCISE".to_owned())
        );
        assert!(parse_action("CA_GROUP").is_err());
        assert!(parse_action("CA_REMOVE 1 operate pair x R").is_err());
        assert!(matches!(
            parse_action("CA_SUPPRESS ABC101"),
            Ok(Action::CaSuppress(0xABC101))
        ));
    }

    // REQ: OA-UI-021
    #[test]
    fn preview_and_undo_are_console_entries() {
        assert_eq!(
            parse_action("PREVIEW ASSIGNED 31000"),
            Ok(Action::Preview(Intent::SetAssignedAltitude(31_000)))
        );
        assert_eq!(parse_action("UNDO"), Ok(Action::Undo));
        assert_eq!(
            parse_action("CA_SUPPRESS ac0001"),
            Ok(Action::CaSuppress(0xac0001))
        );
        assert_eq!(parse_action("CA_RESTORE 7"), Ok(Action::CaRestore(7)));
        assert!(parse_action("CA_SUPPRESS 0").is_err());
        assert_eq!(
            parse_action("CA_SUPPRESS 01ffffff"),
            Ok(Action::CaSuppress(0x01ff_ffff))
        );
        assert!(parse_action("CA_SUPPRESS 02000000").is_err());
        assert!(parse_action("CA_SUPPRESS zz").is_err());
        assert!(parse_action("CA_RESTORE -1").is_err());
        assert_eq!(parse_action("ENTER"), Ok(Action::Enter));
        assert!(parse_action("PREVIEW").is_err());
        assert!(parse_action("PREVIEW NEXT").is_err());
        assert!(parse_action("UNDO now").is_err());
    }

    fn chain_results(runner: &SessionRunner, output: &Path) -> Vec<String> {
        let mut texts = Vec::new();
        let checkpoint = crate::runtime::regional_entry_checkpoint(&runner.runtime).unwrap();
        oa_audit_log::shell::read_records(&output.join(ENTRY_AUDIT_FILE), checkpoint, &mut |r| {
            texts.push(
                String::from_utf8_lossy(&r.event.details[..usize::from(r.event.details_len)])
                    .into_owned(),
            );
        })
        .unwrap();
        texts
            .iter()
            .filter_map(|text| text.lines().find_map(|l| l.strip_prefix("result\t")))
            .map(str::to_owned)
            .collect()
    }

    // REQ: OA-UI-021, OA-UI-023, OA-UI-025, OA-UI-026
    #[test]
    fn console_previews_sends_and_undoes_an_entry() {
        let (mut runner, output) = runner("undo");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        // An entry typed before anything is selected is not sendable, and says why.
        run(&mut runner, 0, "ACTOR 1");
        run(&mut runner, 0, "ASSIGNED 31000");
        assert!(journal(&runner).contains("NOT SENDABLE: SELECT one bound current flight"));
        assert!(runner.queue.is_empty());
        run(&mut runner, 0, "SELECT ABC101");

        // The preview is shown, not sent.
        run(&mut runner, 0, "PREVIEW ASSIGNED 31000");
        assert!(runner.queue.is_empty());
        assert_eq!(
            rows(&journal(&runner), "PREVIEW"),
            ["PREVIEW\t6\tABC101 ALT 120 -> 310"]
        );
        run(&mut runner, 0, "ASSIGNED 31000");
        assert!(journal(&runner).contains("QUEUED 1: ABC101 ALT 120 -> 310"));
        run(&mut runner, 0, "NEXT");
        assert!(runner
            .recent_results
            .iter()
            .any(|(_, text)| text == "ABC101 ALT 120 -> 310 ACCEPTED"));
        assert!(runner
            .with_results("NOTE".into())
            .contains("ALT 120 -> 310 ACCEPTED"));

        // UNDO names the last entry's flight without a new selection and reverses it.
        run(&mut runner, 0, "UNDO");
        run(&mut runner, 0, "NEXT");
        assert!(runner
            .recent_results
            .iter()
            .any(|(_, text)| text == "ABC101 UNDO LAST ENTRY UNDONE"));
        assert!(runner.last_entry.is_none(), "an entry is undone once");
        assert_eq!(rows(&journal(&runner), "UNDO").len(), 1);
        run(&mut runner, 0, "UNDO");
        assert!(journal(&runner).contains("UNDO REFUSED: NOTHING TO UNDO"));

        assert_eq!(chain_results(&runner, &output), ["ACCEPTED", "UNDONE"]);
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: one entry is queued and not yet sent (the queue holds 1), so QUIT is refused:
    // the session is still running (`action` returns false), the queue is untouched, and the
    // reason is journaled as a refusal and drawn as the console row's own line, as every other
    // entry refusal is. With the unresolved input loss flag set the other QUIT reason is shown
    // the same way.
    // REQ: OA-DSP-124
    #[test]
    fn a_quit_that_cannot_end_the_session_is_refused_on_the_console_row() {
        let (mut runner, output) = runner("quit-refused");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "SELECT ABC101");
        run(&mut runner, 0, "ACTOR 1");
        run(&mut runner, 0, "ASSIGNED 31000");
        assert_eq!(runner.queue.len(), 1);
        run(&mut runner, 0, "QUIT");
        assert_eq!(runner.queue.len(), 1);
        let text = journal(&runner);
        assert!(text.contains("REFUSAL\t"));
        assert!(rows(&text, "CONSOLE")
            .iter()
            .any(|row| row
                .contains("QUIT with queued local commands is unresolved; enter NEXT first")));
        runner.queue.clear();
        runner.input_loss_unresolved = true;
        run(&mut runner, 0, "QUIT");
        assert!(rows(&journal(&runner), "CONSOLE").iter().any(|row| row
            .contains("QUIT before evdev resynchronization is incomplete; REPORT TO TECHNICIAN")));
        let _ = fs::remove_dir_all(output);
    }

    /// A runner with a frame shown, ready for typed entries.
    fn ready(name: &str) -> (SessionRunner, PathBuf) {
        let (mut runner, output) = runner(name);
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        (runner, output)
    }

    fn pad_journal_to(runner: &mut SessionRunner, bytes: usize) {
        // These tests are of a journal with no room; the one with a log is tested in its module.
        runner.journal.without_log();
        let have = operator_journal_bytes(&runner.journal).len();
        assert!(have <= bytes);
        operator_journal_push(&mut runner.journal, "X".repeat(bytes - have)).unwrap();
        assert_eq!(operator_journal_bytes(&runner.journal).len(), bytes);
    }

    /// Makes a runner a training one, with a training aircraft at the address of ABC101.
    fn train(runner: &mut SessionRunner) {
        let address = runner.selected.expect("a selected flight").view.address;
        let scenario = crate::training::parse_scenario(
            format!(
                "OA-TRAINING\t1\nAIRCRAFT\tABC101\t{address:06X}\t410000000\t-870000000\t12000\t250\t90\t1\n"
            )
            .as_bytes(),
        )
        .unwrap();
        runner.links = crate::training::LinkGuard::new(crate::training::SessionMode::Training);
        runner.trainer = Some(crate::training::Trainer::new(&scenario));
    }

    // Derivation: words of the pilot typed with no frame between them make redraws like any
    // entry. From 8,000 used, the gate of OA-REG-082 takes entries while 8,048 or fewer are used
    // and refuses the rest, whatever their number, so 300 words leave the session running; 64
    // frames on, the window is empty and the controller's entry is taken.
    // REQ: OA-REG-128, OA-REG-082
    #[test]
    fn pilot_words_past_the_entry_limit_are_refused_and_never_end_the_session() {
        for training in [false, true] {
            let (mut runner, output) = ready(&format!("limit-pilot-{training}"));
            if training {
                run(&mut runner, 0, "SELECT ABC101");
                train(&mut runner);
            }
            runner.console_redraws.set_used(8_000);
            for _ in 0..300 {
                run(&mut runner, 0, "HEADING 180");
            }
            let [presentation, journal] = runner.limits.refused();
            assert!(presentation > 200 && journal == 0, "{presentation}");
            assert!(runner.console_redraws.used() < 8_192);
            let frame = runner.console_redraws.frame();
            runner.console_redraws.advance_to(frame + 64);
            run(&mut runner, 0, "ACTOR 1");
            assert_eq!(runner.actor, Some(1));
            assert!(runner.action(Action::Quit, stamp(0)).unwrap());
            let _ = fs::remove_dir_all(output);
        }
    }

    // REQ: OA-REG-128, OA-REG-082
    #[test]
    fn a_pilot_word_with_the_journal_full_is_refused_and_the_session_goes_on() {
        let (mut runner, output) = ready("limit-pilot-journal");
        pad_journal_to(&mut runner, MAX_OPERATOR_JOURNAL_BYTES - JOURNAL_CLOSE_ROOM);
        run(&mut runner, 0, "HEADING 180");
        run(&mut runner, 0, "HEADING 0");
        assert_eq!(runner.limits.refused(), [0, 2]);
        assert!(runner.action(Action::Quit, stamp(0)).unwrap());
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: a numbered entry has a u64 ordinal and no limit on how many a session makes
    // (row w2-66). Past the old bound of 4,096 an entry is taken as before and numbered 4,097; at
    // the largest ordinal the next entry is refused with the overflow message, and the unit is
    // not changed. A QUIT still ends the session.
    // REQ: OA-REG-082
    #[test]
    fn a_session_numbers_its_entries_past_4096_and_refuses_only_at_the_u64_end() {
        let (mut runner, output) = ready("limit-actions");
        runner.next_action = 4_094;
        run(&mut runner, 0, "ACTOR 1");
        run(&mut runner, 0, "ACTOR 2");
        run(&mut runner, 0, "ACTOR 1");
        assert_eq!((runner.next_action, runner.actor), (4_097, Some(1)));
        assert_eq!(runner.limits.refused(), [0, 0]);
        assert!(!journal(&runner).contains("ACTION LIMIT"));
        runner.next_action = u64::MAX - 1;
        run(&mut runner, 0, "ACTOR 2");
        assert_eq!((runner.next_action, runner.actor), (u64::MAX, Some(2)));
        let refused = runner.action(Action::Actor(1), stamp(0));
        assert!(refused.is_err(), "{refused:?}");
        assert_eq!((runner.next_action, runner.actor), (u64::MAX, Some(2)));
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: an entry makes at most PRESENTATION_ENTRY_UPDATES (16) redraws and the last
    // PRESENTATION_REFUSAL_RESERVE (128) of the 8,192 are kept for refusal rows, so an entry
    // starts while 8,048 or fewer are used and is refused from 8,049. The refusal row itself is
    // drawn from the reserve; with all 8,192 used the text goes to the terminal and nothing ends.
    // REQ: OA-REG-082
    #[test]
    fn the_presentation_budget_edge_refuses_the_entry_and_the_session_goes_on() {
        let (mut runner, output) = ready("limit-presentation");
        runner.console_redraws.set_used(8_048);
        run(&mut runner, 0, "ACTOR 1");
        assert_eq!(
            (runner.actor, runner.console_redraws.used()),
            (Some(1), 8_049)
        );
        runner.console_redraws.set_used(8_049);
        run(&mut runner, 0, "ACTOR 2");
        assert_eq!(runner.actor, Some(1));
        assert_eq!(runner.limits.refused(), [1, 0]);
        assert_eq!(runner.console_redraws.used(), 8_050);
        assert!(rows(&journal(&runner), "CONSOLE")
            .iter()
            .any(|row| row.contains("PRESENTATION WINDOW FULL; 1 REFUSED; TRY AGAIN SHORTLY")));
        runner.console_redraws.set_used(8_192);
        run(&mut runner, 0, "ACTOR 2");
        run(&mut runner, 0, "ACTOR 2");
        assert_eq!(
            (runner.limits.refused(), runner.console_redraws.used()),
            ([3, 0], 8_192)
        );
        assert_eq!(runner.actor, Some(1));
        assert!(runner.action(Action::Quit, stamp(0)).unwrap());
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: an entry starts only with JOURNAL_ENTRY_ROOM (262,144) plus JOURNAL_CLOSE_ROOM
    // (4,096) bytes free: at 16,777,216 - 266,240 bytes it is taken; one byte more and it is
    // refused, unlogged and not applied. Rows that are not an entry's own are dropped and counted
    // from 16,777,216 - 4,096 on, the QUIT's room is never used by them, and the QUIT ends the
    // session. A journal over its limit (not reachable, but checked) is refused alike.
    // REQ: OA-REG-082
    #[test]
    fn a_journal_one_byte_short_of_full_exactly_full_and_over_refuses_without_logging() {
        let edge = MAX_OPERATOR_JOURNAL_BYTES - JOURNAL_ENTRY_ROOM - JOURNAL_CLOSE_ROOM;
        let (mut runner, output) = ready("limit-journal-edge");
        pad_journal_to(&mut runner, edge);
        run(&mut runner, 0, "ACTOR 1");
        assert_eq!((runner.actor, runner.limits.refused()), (Some(1), [0, 0]));
        let (mut runner, output2) = ready("limit-journal-over-by-one");
        pad_journal_to(&mut runner, edge + 1);
        let before = operator_journal_bytes(&runner.journal).len();
        run(&mut runner, 0, "ACTOR 1");
        assert_eq!((runner.actor, runner.next_action), (None, 2));
        assert_eq!(runner.limits.refused(), [0, 1]);
        assert!(operator_journal_bytes(&runner.journal).len() > before);
        assert!(
            journal(&runner).contains("JOURNAL FULL; 1 REFUSED, NOT LOGGED; ROTATE THE JOURNAL")
        );
        let (mut runner, output3) = ready("limit-journal-full");
        pad_journal_to(&mut runner, MAX_OPERATOR_JOURNAL_BYTES - JOURNAL_CLOSE_ROOM);
        run(&mut runner, 0, "ACTOR 1");
        run(&mut runner, 0, "ACTOR 1");
        assert_eq!((runner.actor, runner.limits.refused()), (None, [0, 2]));
        assert_eq!(
            operator_journal_bytes(&runner.journal).len(),
            MAX_OPERATOR_JOURNAL_BYTES - JOURNAL_CLOSE_ROOM
        );
        assert!(runner.limits.rows_dropped >= 2);
        assert!(runner.action(Action::Quit, stamp(0)).unwrap());
        assert!(operator_journal_bytes(&runner.journal).len() <= MAX_OPERATOR_JOURNAL_BYTES);
        let (mut runner, output4) = ready("limit-journal-over");
        pad_journal_to(&mut runner, MAX_OPERATOR_JOURNAL_BYTES);
        run(&mut runner, 0, "ACTOR 1");
        assert_eq!((runner.actor, runner.limits.refused()), (None, [0, 1]));
        for dir in [output, output2, output3, output4] {
            let _ = fs::remove_dir_all(dir);
        }
    }

    // Derivation: an entry that meets a limit is recorded on a refusal record of its own, a hash
    // chain beside the entry chain, so the entry chain is the same bytes with and without it and a
    // replay, which does not carry the refusal, makes the chain the live session made. With no
    // position set nothing is recorded (the console row's count is the record); with one set the
    // record holds each refusal in order with the position's unit and `none` for the controller.
    // REQ: OA-REG-082
    #[test]
    fn an_entry_refused_at_a_limit_is_recorded_on_the_refusal_record_and_not_the_entry_chain() {
        let (mut runner, output) = ready("limit-audit");
        let refusals = output.join(REFUSAL_AUDIT_FILE);
        pad_journal_to(&mut runner, MAX_OPERATOR_JOURNAL_BYTES - JOURNAL_CLOSE_ROOM);
        // No position is set: no unit made the entry, so nothing is recorded, and the console
        // row still counts it.
        assert_eq!(runner.actor, None);
        run(&mut runner, 0, "ACTOR 2");
        assert_eq!(runner.limits.refused(), [0, 1]);
        assert!(!refusals.exists());
        let (mut runner, output2) = ready("limit-audit-unit");
        run(&mut runner, 0, "ACTOR 1");
        let entry_chain = || fs::read(output2.join(ENTRY_AUDIT_FILE)).unwrap_or_default();
        let before = (
            entry_chain(),
            crate::runtime::regional_entry_checkpoint(&runner.runtime),
        );
        pad_journal_to(&mut runner, MAX_OPERATOR_JOURNAL_BYTES - JOURNAL_CLOSE_ROOM);
        run(&mut runner, 0, "ACTOR 2");
        run(&mut runner, 0, "ACTOR 2");
        assert_eq!(runner.limits.refused(), [0, 2]);
        // The entry chain did not move: the same bytes and the same position.
        assert_eq!(
            (
                entry_chain(),
                crate::runtime::regional_entry_checkpoint(&runner.runtime)
            ),
            before
        );
        assert!(!String::from_utf8_lossy(&entry_chain()).contains("LIMIT REFUSED"));
        // The refusal record verifies as a chain and holds both, in order.
        let path = output2.join(REFUSAL_AUDIT_FILE);
        let mut rows = Vec::new();
        let writer = runner.refusal_writer.as_mut().unwrap();
        assert!(writer.drain(std::time::Duration::from_secs(5)));
        let checkpoint = writer.checkpoint().unwrap();
        assert_eq!(checkpoint.count, 2);
        oa_audit_log::shell::read_records(&path, checkpoint, &mut |record| {
            rows.push(
                String::from_utf8_lossy(
                    &record.event.details[..usize::from(record.event.details_len)],
                )
                .into_owned(),
            );
        })
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].contains("LIMIT REFUSED unit=1 controller=none: JOURNAL FULL; 1 REFUSED"));
        assert!(rows[1].contains("LIMIT REFUSED unit=1 controller=none: JOURNAL FULL; 2 REFUSED"));
        let _ = fs::remove_dir_all(output2);
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: a refusal record the disk refuses (here the file's own path is a directory, so
    // nothing can be written) is counted on the writer's thread and told to the technician on one
    // console line at the first and at each doubling of the count, not at every record: four
    // refused records make three lines (at 1, 2 and 4). The line says to report to the technician.
    // REQ: OA-REG-082
    // REQ: OA-REG-116
    #[test]
    fn a_refusal_record_the_disk_refuses_is_told_on_a_console_line_at_each_doubling() {
        let (mut runner, output) = ready("limit-audit-unwritable");
        run(&mut runner, 0, "ACTOR 1");
        fs::create_dir(output.join(REFUSAL_AUDIT_FILE)).unwrap();
        let redraws = runner.console_redraws.used();
        for n in 1..=4u64 {
            runner
                .record_limit_refusal(&format!("JOURNAL FULL; {n} REFUSED"))
                .unwrap();
            let writer = runner.refusal_writer.as_mut().unwrap();
            assert!(writer.drain(std::time::Duration::from_secs(5)));
            assert_eq!(writer.failed(), n);
            runner.service().unwrap();
        }
        assert_eq!(runner.console_redraws.used(), redraws + 3);
        let journal = String::from_utf8_lossy(operator_journal_bytes(&runner.journal)).into_owned();
        let told: Vec<&str> = journal
            .lines()
            .filter(|line| {
                line.starts_with("CONSOLE\t")
                    && line.contains("REFUSAL NOT RECORDED; REPORT TO TECHNICIAN")
            })
            .collect();
        assert_eq!(told.len(), 3, "{told:?}");
        assert!(told[2].contains("(4 SO FAR)"), "{told:?}");
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: the refusal record is written on a thread of its own and no step waits for it.
    // With the write on the disk stalled, a refused entry returns at once and its row is drawn;
    // the queue holds REFUSAL_QUEUE records, and the refusals past it (and the one the thread is
    // on, which is not on its queue) are lost, counted, and said on their own row to be not
    // recorded. At the close the wait for the writer is bounded and what is still queued is counted
    // lost as well.
    // REQ: OA-REG-082
    // REQ: OA-REG-116
    #[test]
    fn a_hung_refusal_record_delays_no_entry_and_a_lost_refusal_is_counted_and_told() {
        use crate::refusal_writer::REFUSAL_QUEUE;
        let (mut runner, output) = ready("limit-audit-hung");
        run(&mut runner, 0, "ACTOR 1");
        pad_journal_to(&mut runner, MAX_OPERATOR_JOURNAL_BYTES - JOURNAL_CLOSE_ROOM);
        let stall = std::time::Duration::from_millis(1500);
        crate::step_io::arm_stall(&output, "audit-write", stall);
        let total = REFUSAL_QUEUE + 6;
        let began = std::time::Instant::now();
        for _ in 0..total {
            run(&mut runner, 0, "ACTOR 2");
        }
        assert!(
            began.elapsed() < stall / 2,
            "{total} refusals took {:?} with the disk stalled",
            began.elapsed()
        );
        let counted = u64::try_from(total).unwrap();
        assert_eq!(runner.limits.refused(), [0, counted]);
        let writer = runner.refusal_writer.as_mut().unwrap();
        // One record is in the call that stalls, the queue holds REFUSAL_QUEUE more; the thread may
        // not yet have taken the first when the last of them is queued.
        let room = u64::try_from(REFUSAL_QUEUE).unwrap();
        assert!(
            (counted - room - 1..=counted - room).contains(&writer.lost()),
            "{}",
            writer.lost()
        );
        let lost_by_queue = writer.lost();
        // The close does not wait longer than it was given, and counts what it did not wait for.
        assert!(!writer.drain(std::time::Duration::from_millis(100)));
        assert!(writer.lost() > lost_by_queue);
        let _ = fs::remove_dir_all(output);
        std::thread::sleep(stall + std::time::Duration::from_millis(200));
    }

    // Derivation: a session that logs its input, signs on at a position, takes an entry and is
    // then refused twice at a limit replays to its own evidence, and the replay reaches the end of
    // the entry chain the live session ended with: the refusals are in the refusal record and
    // not in the log or the chain.
    // REQ: OA-REG-082
    #[test]
    fn a_session_with_limit_refusals_replays_to_its_own_evidence() {
        let log = std::env::temp_dir().join(format!("oa-refusal-log-{}.oalog", std::process::id()));
        let _ = fs::remove_file(&log);
        let _ = fs::remove_file(crate::input_log_file::evidence_path(&log));
        let source = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap();
        let recording: String = source
            .lines()
            .filter(|line| !line.contains("\tCOMMAND\t"))
            .map(|line| format!("{line}\n"))
            .collect();
        let output = std::env::temp_dir().join(format!("oa-refusal-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&output);
        let (mut runner, _, _) = init_runner(
            &output,
            &crate::cli::ModelSource::Synthetic,
            parse_recording(recording.as_bytes()).unwrap(),
            Some(&log),
        )
        .unwrap();
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "ACTOR 1");
        pad_journal_to(&mut runner, MAX_OPERATOR_JOURNAL_BYTES - JOURNAL_CLOSE_ROOM);
        run(&mut runner, 0, "ACTOR 2");
        run(&mut runner, 0, "ACTOR 2");
        assert_eq!(runner.limits.refused(), [0, 2]);
        let writer = runner.refusal_writer.as_mut().unwrap();
        assert!(writer.drain(std::time::Duration::from_secs(5)));
        assert_eq!(writer.checkpoint().map(|c| c.count), Some(2));
        let summary = runner.log.take().unwrap().finish();
        assert_eq!(summary.stop, None);
        let evidence = crate::input_log_file::evidence_path(&log);
        assert_eq!(
            log_limit_tests::first_line(replay_input_log_with_files(
                &log,
                &crate::cli::ModelSource::Synthetic,
                Some(&evidence),
                None,
                &ConsoleFiles::default(),
            )),
            Ok(format!(
                "replay matches live evidence: {} records",
                summary.records
            ))
        );
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: a session given the adapted terrain volumes logs their digest first. A replay
    // from the same file reaches the live evidence; one given no file, or a file that differs by a
    // single altitude, is refused by name at the first record and runs nothing.
    // REQ: OA-CA-062
    #[test]
    fn a_replay_under_other_terrain_volumes_is_refused() {
        let dir = std::env::temp_dir().join(format!("oa-terrain-volumes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, low: i32| {
            let path = dir.join(name);
            fs::write(&path, format!("volume 7 {low} 5000 {SQUARE}\n")).unwrap();
            path
        };
        let (file, other) = (write("volumes", 0), write("other", 1));
        let log = dir.join("input.oalog");
        let source = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        )
        .unwrap();
        let recording: String = source
            .lines()
            .filter(|line| !line.contains("\tCOMMAND\t"))
            .map(|line| format!("{line}\n"))
            .collect();
        let volumes = load_terrain_volumes(Some(&file)).unwrap().unwrap();
        let (mut runner, _, _) = init_runner_with_holds(
            &dir.join("out"),
            &crate::cli::ModelSource::Synthetic,
            parse_recording(recording.as_bytes()).unwrap(),
            Some(&log),
            None,
            Loaded {
                terrain_volumes: Some(&volumes),
                ..Loaded::default()
            },
        )
        .unwrap();
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        let summary = runner.log.take().unwrap().finish();
        let evidence = crate::input_log_file::evidence_path(&log);
        let replay = |files: ConsoleFiles<'_>| {
            replay_input_log_with_files(
                &log,
                &crate::cli::ModelSource::Synthetic,
                Some(&evidence),
                None,
                &files,
            )
        };
        assert_eq!(
            log_limit_tests::first_line(replay(ConsoleFiles {
                terrain_volumes: Some(&file),
                ..ConsoleFiles::default()
            })),
            Ok(format!(
                "replay matches live evidence: {} records",
                summary.records
            ))
        );
        let none = replay(ConsoleFiles::default()).unwrap_err();
        assert!(
            none.contains("terrain volumes") && none.contains("this session was given none"),
            "{none}"
        );
        let wrong = replay(ConsoleFiles {
            terrain_volumes: Some(&other),
            ..ConsoleFiles::default()
        })
        .unwrap_err();
        assert!(
            wrong.contains("the log was written under terrain volumes")
                && wrong.contains("and this session was given"),
            "{wrong}"
        );
        let _ = fs::remove_dir_all(dir);
    }

    // Derivation: with the journal at its close room, a QUIT that cannot end the session writes no
    // row of its own, so trying it again and again leaves the room the real QUIT needs.
    // REQ: OA-REG-082
    #[test]
    fn a_refused_quit_does_not_use_the_close_room_of_a_full_journal() {
        let (mut runner, output) = ready("limit-quit-closing");
        runner.input_loss_unresolved = true;
        pad_journal_to(&mut runner, MAX_OPERATOR_JOURNAL_BYTES - JOURNAL_CLOSE_ROOM);
        for _ in 0..200 {
            run(&mut runner, 0, "QUIT");
        }
        assert_eq!(
            operator_journal_bytes(&runner.journal).len(),
            MAX_OPERATOR_JOURNAL_BYTES - JOURNAL_CLOSE_ROOM
        );
        runner.input_loss_unresolved = false;
        assert!(runner.action(Action::Quit, stamp(0)).unwrap());
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: the room an entry is assumed to need (262,144 journal bytes, 16 redraws) is
    // measured here for every kind of console entry: one of each is typed, eight commands are
    // queued and sent by one NEXT, and the largest use of any is read from `entry_peak`.
    // Two kinds are bounded by their tables and checked by arithmetic. A hold list writes one row
    // per hold, at most MAX_HOLDS (1,024), each a tag, an ordinal of at most 20 digits and a line
    // of an ident, fix, altitude, EFC and state under 120 bytes: under 160 bytes a row. A NEXT that
    // refuses eight queued commands makes eight redraws and two more, with one for a take that
    // expires first: 11, under the 16 allowed.
    // REQ: OA-REG-082
    #[test]
    fn no_kind_of_entry_uses_more_than_the_room_the_gate_leaves() {
        const _: () = assert!(oa_hold::MAX_HOLDS * 160 <= JOURNAL_ENTRY_ROOM);
        const _: () = assert!(MAX_OPERATOR_QUEUE + 3 <= PRESENTATION_ENTRY_UPDATES);
        let (mut runner, output) = ready("entry-room");
        let lines = [
            "SELECT ABC101",
            "ACTOR 1",
            "PREVIEW ASSIGNED 20000",
            "ASSIGNED 31000",
            "UNASSIGNED",
            "INTERIM 12000",
            "CLEAR_INTERIM",
            "UNDO",
            "RBL ABC101 ABC102",
            "HALO ABC101 5",
            "SEP ABC101 ABC102",
            "TRAIL 3",
            "LOOK ABC",
            "CLEAR ALL",
            "CA_SUPPRESS ABC102",
            "CA_RESTORE 1",
            "HOLD CANCEL",
            "HOLD NOEFC",
            "HOLDS",
            "SECTORS UNDO",
            "ENTER",
        ];
        for line in lines {
            if let Ok(action) = parse_action(line) {
                assert!(!runner.action(action, stamp(0)).unwrap(), "{line}");
            }
        }
        run(&mut runner, 0, "SELECT ABC101");
        for _ in 0..MAX_OPERATOR_QUEUE {
            run(&mut runner, 0, "ASSIGNED 31000");
        }
        assert_eq!(runner.queue.len(), MAX_OPERATOR_QUEUE);
        run(&mut runner, 0, "NEXT");
        assert!(runner.queue.is_empty());
        let (bytes, redraws) = runner.entry_peak;
        assert!(bytes > 0 && redraws > 0, "the entries were measured");
        assert!(bytes <= JOURNAL_ENTRY_ROOM, "{bytes}");
        assert!(redraws <= PRESENTATION_ENTRY_UPDATES, "{redraws}");
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: the limit is on the redraws of the last 64 frames, so a full window reopens when
    // the frames that filled it are 64 behind, and the session never ends on it.
    // REQ: OA-REG-082
    #[test]
    fn a_full_presentation_window_reopens_as_frames_pass() {
        let (mut runner, output) = ready("window-reopens");
        runner.console_redraws.set_used(8_192);
        run(&mut runner, 0, "ACTOR 2");
        assert_eq!(runner.actor, None);
        runner
            .console_redraws
            .advance_to(runner.console_redraws.frame() + 63);
        run(&mut runner, 0, "ACTOR 2");
        assert_eq!(runner.actor, None);
        runner
            .console_redraws
            .advance_to(runner.console_redraws.frame() + 1);
        assert_eq!(runner.console_redraws.used(), 0);
        run(&mut runner, 0, "ACTOR 2");
        assert_eq!(runner.actor, Some(2));
        assert!(runner.action(Action::Quit, stamp(0)).unwrap());
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: an aircraft with no flight is pointed at, and the console is released: there is
    // no selection, so EMERGENCY with no key marks nothing.
    // REQ: OA-CA-095
    #[test]
    fn a_vt_release_leaves_nothing_pointed_at_for_a_mark() {
        let (mut runner, output) = ready("vt-pointed");
        runner.pointed = Some(0x00ab_c102);
        runner.clear_selection_event("VT_RELEASE", false).unwrap();
        assert_eq!(runner.emergency_selection(1), Ok(None));
        let _ = fs::remove_dir_all(output);
    }

    // Derivation: with all 8,192 redraws used a VT release or an input loss must not end the
    // session: the selection clear is not drawn, `CLEAR_SELECTION_NOT_DRAWN` is journaled and
    // the event goes on (the input loss still clears the runner's own state and is journaled).
    // With 8,191 used the clear is drawn from the last redraw.
    // REQ: OA-REG-082
    #[test]
    fn a_selection_clear_with_every_redraw_used_does_not_end_the_session() {
        let (mut runner, output) = ready("clear-full");
        run(&mut runner, 0, "SELECT ABC101");
        runner.console_redraws.set_used(8_191);
        assert!(runner
            .clear_selection_event("VT_RELEASE", false)
            .unwrap()
            .is_some());
        assert_eq!(runner.console_redraws.used(), 8_192);
        assert!(runner
            .clear_selection_event("VT_RELEASE", false)
            .unwrap()
            .is_none());
        runner.input_lost(3, "TEST", stamp(0)).unwrap();
        let text = journal(&runner);
        assert!(text.contains("CLEAR_SELECTION\tVT_RELEASE\t"));
        assert!(text.contains("CLEAR_SELECTION_NOT_DRAWN\tVT_RELEASE\n"));
        assert!(text.contains("CLEAR_SELECTION_NOT_DRAWN\tINPUT_LOSS\n"));
        assert!(text.contains("INPUT_LOSS\t3\tTEST\t"));
        assert!(runner.input_loss_unresolved);
        let _ = fs::remove_dir_all(output);
    }

    // REQ: OA-UI-022, OA-UI-026
    #[test]
    fn console_take_needs_a_second_entry_and_expires_after_five_seconds() {
        let (mut runner, output) = runner("take");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "SELECT ABC101");
        run(&mut runner, 0, "ACTOR 1");
        run(&mut runner, 0, "HO_OFFER 2");
        run(&mut runner, 0, "NEXT");
        run(&mut runner, 0, "SELECT ABC101");
        run(&mut runner, 0, "ACTOR 2");

        // The first entry arms the take and sends nothing; ENTER at 5 s finds it expired.
        let queued_before = rows(&journal(&runner), "QUEUE").len();
        run(&mut runner, 10 * SECOND_US, "HO_TAKE 2");
        assert_eq!(rows(&journal(&runner), "QUEUE").len(), queued_before);
        assert_eq!(rows(&journal(&runner), "TAKE_PENDING").len(), 1);
        assert!(journal(&runner).contains("ABC101 TAKE FROM SECTOR1; TAKE PENDING"));
        assert!(runner.queue.is_empty());
        run(&mut runner, 15 * SECOND_US, "ENTER");
        assert_eq!(rows(&journal(&runner), "TAKE_EXPIRED").len(), 1);
        assert!(journal(&runner).contains("TAKE EXPIRED: ENTER THE TAKE AGAIN"));
        assert!(runner.queue.is_empty(), "an expired take is never sent");
        run(&mut runner, 16 * SECOND_US, "ENTER");
        assert!(journal(&runner).contains("NO TAKE PENDING; enter HO_TAKE first"));

        // A second entry just inside the window sends it; it takes effect at the next frame.
        run(&mut runner, 20 * SECOND_US, "HO_TAKE 2");
        run(&mut runner, 20 * SECOND_US + 4_999_999, "ENTER");
        assert_eq!(runner.queue.len(), 1);
        run(&mut runner, 26 * SECOND_US, "NEXT");
        assert!(runner
            .recent_results
            .iter()
            .any(|(_, text)| text == "ABC101 TAKE FROM SECTOR1 ACCEPTED"));
        assert!(runner.last_entry.is_some());

        // The offer, the expired take and the accepted take are all on the chain.
        assert_eq!(
            chain_results(&runner, &output),
            ["ACCEPTED", "EXPIRED", "ACCEPTED"]
        );
        let _ = fs::remove_dir_all(output);
    }

    // REQ: OA-UI-025
    #[test]
    fn a_result_stays_on_the_console_row_for_five_recorded_seconds() {
        let (mut runner, output) = runner("results");
        runner.recent_results = vec![(1_000_000_000, "ABC101 ALT 120 -> 310 ACCEPTED".into())];
        runner.note_results(&[], &[], 5_999_999_999).unwrap();
        assert!(runner
            .with_results("NOTE".into())
            .ends_with("| ABC101 ALT 120 -> 310 ACCEPTED"));
        runner.note_results(&[], &[], 6_000_000_000).unwrap();
        assert_eq!(runner.with_results("NOTE".into()), "NOTE");
        let _ = fs::remove_dir_all(output);
    }

    // The run hashes its own executable, which a debug test build makes large, and reads a snapshot.
    // REQ: OA-REG-008
    #[test]
    fn the_executable_may_be_512_mebibytes_and_a_snapshot_64() {
        assert_eq!(MAX_EXECUTABLE_BYTES, 512 * 1024 * 1024);
        assert_eq!(MAX_SNAPSHOT_BYTES, 64 * 1024 * 1024);
    }

    fn selected(address: u32, seed: u8, generation: u32) -> SelectedTarget {
        let identity = FlightIdentity {
            gufi: [seed; 16],
            aircraft_address: address,
            centre: *b"ZAU1",
            plan_id: [seed; 12],
        };
        SelectedTarget {
            view: TargetView {
                address,
                generation,
                identity_claims: 1,
                identity_present: 1,
                reserved: 0,
                identity,
            },
            identity,
            view_sequence: 1,
        }
    }

    // REQ: OA-UI-022
    #[test]
    fn a_take_is_sent_only_for_the_flight_and_generation_it_was_armed_on() {
        let armed = selected(0xabc101, 1, 4);
        let take = PendingTake {
            identity: armed.identity,
            generation: 4,
            unit: 2,
            since_micros: 0,
        };
        assert!(take_matches(Some(armed), &take));
        assert!(!take_matches(None, &take));
        // The same flight at another generation.
        assert!(!take_matches(Some(selected(0xabc101, 1, 5)), &take));
        // Another flight at the same generation.
        assert!(!take_matches(Some(selected(0xabc102, 2, 4)), &take));
    }

    /// The take scenario's start: unit 1 offers the flight, unit 2 is selected on it as actor.
    fn offered(runner: &mut SessionRunner) {
        run(runner, 0, "NEXT");
        run(runner, 0, "NEXT");
        run(runner, 0, "SELECT ABC101");
        run(runner, 0, "ACTOR 1");
        run(runner, 0, "HO_OFFER 2");
        run(runner, 0, "NEXT");
        run(runner, 0, "SELECT ABC101");
        run(runner, 0, "ACTOR 2");
    }

    // REQ: OA-UI-022, OA-UI-026
    #[test]
    fn any_entry_but_enter_finds_an_expired_take_and_records_it() {
        let (mut runner, output) = runner("take-expiry");
        offered(&mut runner);
        run(&mut runner, 10 * SECOND_US, "HO_TAKE 2");
        // Inside the window another entry leaves the take waiting.
        run(&mut runner, 10 * SECOND_US + 4_999_999, "ACTOR 2");
        assert!(rows(&journal(&runner), "TAKE_EXPIRED").is_empty());
        assert_eq!(rows(&journal(&runner), "TAKE_PENDING").len(), 1);
        // At the full five seconds it is dropped and recorded without an ENTER.
        run(&mut runner, 15 * SECOND_US, "ACTOR 2");
        assert_eq!(rows(&journal(&runner), "TAKE_EXPIRED").len(), 1);
        assert!(!crate::runtime::regional_take_cancel(&mut runner.runtime));
        run(&mut runner, 16 * SECOND_US, "ENTER");
        assert_eq!(rows(&journal(&runner), "TAKE_EXPIRED").len(), 1);
        assert!(journal(&runner).contains("NO TAKE PENDING; enter HO_TAKE first"));
        let _ = fs::remove_dir_all(output);
    }

    // REQ: OA-REG-016
    #[test]
    fn lost_input_discards_the_queue_the_take_and_the_selection() {
        let (mut runner, output) = runner("input-lost");
        offered(&mut runner);
        run(&mut runner, 9 * SECOND_US, "ASSIGNED 31000");
        run(&mut runner, 10 * SECOND_US, "HO_TAKE 2");
        let queued = runner.queue.len();
        // The offer went out with the next frame; only the altitude entry waits (the take is
        // held for its second entry, not queued).
        assert_eq!(queued, 1);
        assert_eq!(
            runner.queue[0].request.intent,
            Intent::SetAssignedAltitude(31_000)
        );
        assert!(runner.selected.is_some() && runner.actor.is_some());
        runner
            .input_lost(77, "EVDEV", stamp(11 * SECOND_US))
            .unwrap();
        assert!(runner.queue.is_empty());
        assert!(runner.selected.is_none() && runner.actor.is_none());
        assert!(runner.input_loss_unresolved);
        assert!(!crate::runtime::regional_take_cancel(&mut runner.runtime));
        let lost = rows(&journal(&runner), "INPUT_LOSS");
        assert_eq!(lost.len(), 1);
        assert!(
            lost[0].starts_with(&format!("INPUT_LOSS\t77\tEVDEV\t{queued}\t")),
            "{}",
            lost[0]
        );
        let _ = fs::remove_dir_all(output);
    }

    // REQ: OA-REG-016
    #[test]
    fn a_submitted_line_says_whether_the_session_is_over() {
        let (mut runner, output) = runner("submit");
        let mut line = String::from("NEXT");
        assert_eq!(submit_line(&mut runner, &mut line, stamp(0)), Ok(false));
        assert!(line.is_empty(), "the line is consumed");
        let mut line = String::from("NOT AN ACTION");
        assert_eq!(submit_line(&mut runner, &mut line, stamp(0)), Ok(false));
        assert!(!rows(&journal(&runner), "ACTION_REJECTED").is_empty());
        let mut line = String::from("QUIT");
        assert_eq!(submit_line(&mut runner, &mut line, stamp(0)), Ok(true));
        assert_eq!(rows(&journal(&runner), "QUIT").len(), 1);
        let _ = fs::remove_dir_all(output);
    }
}

#[cfg(test)]
#[path = "operator_seventh_tests.rs"]
mod seventh_tests;

#[cfg(test)]
mod relief_page_tests {
    use super::*;

    // Derivation: the pages are cut once, to leave room for the longest notice, so reading them
    // while the count of flights holding no code changes cannot move a boundary: the pages are
    // the same for any notice, and each with the longest notice (and with none, one flight and a
    // thousand) still fits a console row of 128 bytes with nothing cut.
    // REQ: OA-FLT-067
    #[test]
    fn a_page_is_the_same_whatever_the_notice_and_fits_the_row_with_it() {
        let lines: Vec<String> = vec![
            "A".repeat(10),
            "B".repeat(300),
            "C".repeat(MAX_ACTION_BYTES),
            String::new(),
        ];
        let first = relief_pages(&lines);
        assert_eq!(first, relief_pages(&lines));
        for notice in [
            None,
            crate::code_bank_session::no_code_notice(1),
            crate::code_bank_session::no_code_notice(1000),
            Some("NO CODE 99999999 FLIGHTS".to_owned()),
        ] {
            for page in &first {
                let shown = crate::code_bank_session::with_notice(
                    page,
                    notice.as_deref(),
                    MAX_ACTION_BYTES,
                );
                let want = notice
                    .as_ref()
                    .map_or(page.clone(), |n| format!("{page} | {n}"));
                assert_eq!(shown, want);
                assert!(shown.len() <= MAX_ACTION_BYTES);
            }
        }
    }

    /// An entry the chain could not take: a directory stands where the audit file belongs.
    #[allow(clippy::unwrap_used)]
    fn lose_entries_then_free_the_path(audit: &std::path::Path, times: &[u64]) {
        let (target, target_len) = oa_audit_core::target(b"ENTRY close").unwrap();
        let (details, details_len) = oa_audit_core::details(b"close").unwrap();
        fs::create_dir(audit).unwrap();
        for &time_ns in times {
            let event = oa_audit_core::Event {
                principal: 1,
                role: oa_audit_core::Role::Operate,
                action: oa_audit_core::Action::ControllerEntry,
                target,
                target_len,
                time_ns,
                details,
                details_len,
            };
            assert!(
                crate::entry_audit::append_receipt(audit, oa_audit_core::genesis(), event).is_err()
            );
        }
        fs::remove_dir(audit).unwrap();
    }

    #[allow(clippy::unwrap_used)]
    fn closed_manifest(runner: &mut SessionRunner) -> String {
        let identity = CloseIdentity::new(runner, [1; 32], [2; 32], [3; 32], [4; 32]);
        close_output(runner, &identity, &CloseGate::unbounded()).unwrap();
        fs::read_to_string(runner.output.join("manifest.tsv")).unwrap()
    }

    // A session that ends with entries lost: the final marker is written, and the manifest
    // names the count and no open gap.
    // REQ: OA-AUDIT-006
    #[test]
    #[allow(clippy::unwrap_used)]
    fn closing_a_session_with_a_gap_writes_a_last_marker_and_the_loss_count_in_the_manifest() {
        let (mut runner, output) =
            super::entry_console_tests::runner_with_rows("close-gap", 5_000_000_000, "");
        let audit = output.join(ENTRY_AUDIT_FILE);
        crate::runtime::regional_set_entry_audit(
            &mut runner.runtime,
            crate::alert_control::AlertControlAudit {
                audit_log: audit.clone(),
                checkpoint: oa_audit_core::genesis(),
                registry: crate::entry_audit::local_unit_registry().unwrap(),
            },
        );
        lose_entries_then_free_the_path(&audit, &[10, 20]);
        let manifest = closed_manifest(&mut runner);
        assert!(manifest.contains("\nentry_audit_lost\t2\n"), "{manifest}");
        assert!(!manifest.contains("entry_audit_open_gap"), "{manifest}");
        assert!(manifest.contains("\nentry_audit_final\t1\t"), "{manifest}");
        assert_eq!(
            crate::runtime::regional_entry_checkpoint(&runner.runtime).map(|c| c.count),
            Some(1),
            "the runtime carries the position the marker left"
        );
        assert!(manifest.contains("\nentry_audit\tentry-audit.log\t"));
        let mut actions = Vec::new();
        let end = oa_audit_core::Checkpoint {
            count: 1,
            ..oa_audit_core::genesis()
        };
        let _ = oa_audit_log::shell::read_records(&audit, end, &mut |record| {
            actions.push(record.event.action);
        });
        assert_eq!(actions, [oa_audit_core::Action::ChainGap]);
        let _ = fs::remove_dir_all(output);
    }

    // The log cannot take the marker (it is not where the session thinks): the open gap stays
    // and the manifest carries its count and times.
    // REQ: OA-AUDIT-006
    #[test]
    #[allow(clippy::unwrap_used)]
    fn closing_a_session_whose_gap_cannot_be_closed_names_it_in_the_manifest() {
        let (mut runner, output) =
            super::entry_console_tests::runner_with_rows("close-open-gap", 5_000_000_000, "");
        let audit = output.join(ENTRY_AUDIT_FILE);
        crate::runtime::regional_set_entry_audit(
            &mut runner.runtime,
            crate::alert_control::AlertControlAudit {
                audit_log: audit.clone(),
                checkpoint: oa_audit_core::genesis(),
                registry: crate::entry_audit::local_unit_registry().unwrap(),
            },
        );
        lose_entries_then_free_the_path(&audit, &[10, 20]);
        // Another writer put a record on the chain: the session's checkpoint no longer matches.
        let (target, target_len) = oa_audit_core::target(b"OTHER").unwrap();
        let (details, details_len) = oa_audit_core::details(b"x").unwrap();
        let event = oa_audit_core::Event {
            principal: 1,
            role: oa_audit_core::Role::Operate,
            action: oa_audit_core::Action::ControllerEntry,
            target,
            target_len,
            time_ns: 5,
            details,
            details_len,
        };
        oa_audit_log::shell::append(&audit, oa_audit_core::genesis(), event).unwrap();
        let manifest = closed_manifest(&mut runner);
        assert!(manifest.contains("\nentry_audit_lost\t2\n"), "{manifest}");
        assert!(
            manifest.contains("\nentry_audit_open_gap\t2\t10\t20\n"),
            "{manifest}"
        );
        let _ = fs::remove_dir_all(output);
    }

    // The addresses whose barometric evidence expired over the session are in the manifest, and a
    // session with none writes no line.
    // REQ: OA-REG-028
    #[test]
    fn closing_a_session_names_the_expired_baro_evidence_in_the_manifest() {
        let (mut quiet, quiet_output) =
            super::entry_console_tests::runner_with_rows("close-no-expiry", 5_000_000_000, "");
        let manifest = closed_manifest(&mut quiet);
        assert!(!manifest.contains("baro_evidence_expired"), "{manifest}");
        let (mut runner, output) =
            super::entry_console_tests::runner_with_rows("close-expiry", 5_000_000_000, "");
        crate::runtime::regional_set_baro_expired_for_test(&mut runner.runtime, 1_234_567);
        let manifest = closed_manifest(&mut runner);
        assert!(
            manifest.contains("\nbaro_evidence_expired\t1234567\n"),
            "{manifest}"
        );
        let _ = fs::remove_dir_all(output);
        let _ = fs::remove_dir_all(quiet_output);
    }

    // The rows left out of their frame because their track had ended are in the manifest, and a
    // session with none writes no line.
    // REQ: OA-REG-135
    #[test]
    fn closing_a_session_names_the_rows_of_ended_tracks_in_the_manifest() {
        let (mut quiet, quiet_output) =
            super::entry_console_tests::runner_with_rows("close-no-ended", 5_000_000_000, "");
        let manifest = closed_manifest(&mut quiet);
        assert!(!manifest.contains("rows_of_ended_tracks"), "{manifest}");
        let (mut runner, output) =
            super::entry_console_tests::runner_with_rows("close-ended", 5_000_000_000, "");
        crate::runtime::regional_set_ended_rows_for_test(&mut runner.runtime, 7);
        let manifest = closed_manifest(&mut runner);
        assert!(
            manifest.contains("\nrows_of_ended_tracks\t7\n"),
            "{manifest}"
        );
        let _ = fs::remove_dir_all(output);
        let _ = fs::remove_dir_all(quiet_output);
    }
}
