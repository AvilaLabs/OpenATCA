//! Measured simultaneous-track scale test (CAP gate J1c). Shell (B1/B3/B7).
//!
//! `regional-scale-load [--variant conus|dense|both] [--aircraft N] [--seconds N] [--warmup N]
//! [--seed N] [--render] [--msaw [--terrain DIR]] [--memory] [--heap] [--stages] [--default-profile] [--clip FILE ...] [--recovery DIR]` runs a deterministic synthetic ADS-B load through the real
//! regional runtime, one receipt cutoff per simulated second, and prints the measurement table.
//! The load and every product are deterministic; wall-clock time and memory are printed, never
//! hashed (RULESET B6). Build and run in release.
//!
//! `regional-scale-load --whole-nas --clip FILE [--gate]` runs a recorded clip with every net that
//! runs without flight plans on and the scope drawn at 1920 x 1080 (`whole_nas.rs`, OA-REG-097).

use oa_fresh_day::centre::Centre;
use oa_regional_measure::scale_clip::{run_clip_report, ClipArgs, ClipConfig};
use oa_regional_measure::scale_response::{self, ResponseConfig};
use oa_regional_measure::scale_stages::stage_table;
use oa_regional_measure::serving::ServingArgs;
use oa_regional_measure::whole_nas_commands::CommandConfig;
use oa_regional_measure::whole_nas_frames::{FramesConfig, FramesView};
use oa_regional_measure::whole_nas_pace::RealAdaptation;
use oa_regional_session::bundle;
use oa_regional_session::input_log_file::log_files;
use oa_regional_session::scale_load::{LoadSpec, LoadVariant};
use oa_regional_session::scale_recovery;
use oa_regional_session::scale_run::{
    report, run, run_default_profile, run_with_report, RunConfig,
};
use oa_regional_session::scale_state;
use oa_regional_session::stage_clock;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: regional-scale-load [--variant conus|dense|both] [--aircraft N] [--seconds N] [--warmup N] [--seed N] [--render] [--msaw [--terrain DIR]] [--ca-reference] [--progress] [--memory] [--heap] [--stages] [--phases] [--default-profile] [--recovery DIR [--keep]] [--recovery-replay LOG] [--state-at CUTOFF] [--spare-rebuild LOG [--live] [--lines FILE] [--render]] [--supervise DIR [--seat FOLDER,1|2,OTHER_SOCKET,WITNESS_SOCKET --log-link PROGRAM --to-other SOCKET --from-other SOCKET [--begin]] --feed-from UNIX_S [--feed-fast MS CUTOFFS] [--feed-clip FILE FROM_S] [--displays SOCKET [--controllers FILE]] [--render]] [--serve LOG --feed-from UNIX_S [--feed-fast MS CUTOFFS] [--feed-clip FILE FROM_S] [--displays SOCKET [--controllers FILE]] [--render]] [--standby LOG DIR [--feed-from UNIX_S [--feed-fast MS CUTOFFS] [--feed-clip FILE FROM_S] [--displays SOCKET [--controllers FILE]]] [--render]] [--input-response DIR --hold-efc-warn-s N --hold-max-efc-ahead-s N [--period-ms N] [--keep]] [--clip FILE [--out DIR] [--from S] [--to S] [--snap S,S] [--view conus|chicago] [--range NM] [--size WxH] [--mci-config FILE] [--inject-tracker-failure FROM,TO | --inject-tracker-drop FROM,TO,EVERY | --inject-output-failure FROM,TO] [--tag-audit | --tag-audit-strict] [--report-display] [--alert-dump DIR [--alert-rates]] [--ca-preset FILE|synthetic]] | regional-scale-load --whole-nas --clip FILE [--gate] [--memory] [--keep-background-cache] [--msaw-inputs MANIFEST] [--frames-dir DIR [--frames-every N] [--frames-view operational|post]] [--pace] [--snapshot FILE [--center ID [--cut-to-center]]] [--record DIR [--commands DIR [--command-seed N]]] [--safety-digest] [--grade-files [--open-alerts]] [--then FILE ...] [--receive-window START,END] [--memory-series] [--source-interval-ms N] [--daily] [--out DIR] [--from S] [--to S] [--size WxH] [--progress]";

struct Args {
    variants: Vec<LoadVariant>,
    aircraft: usize,
    seconds: u32,
    warmup_s: u32,
    seed: u64,
    render: bool,
    msaw: bool,
    /// The terrain warning of the load reads the 3DEP tiles of this directory.
    terrain: Option<PathBuf>,
    ca_reference: bool,
    progress: bool,
    clip: ClipArgs,
    memory: bool,
    heap: bool,
    stages: bool,
    /// Print where the wall time went (setup, frames, the rest) on the error stream.
    phases: bool,
    /// Measure recovery from the input log in this new directory (the first variant only).
    recovery: Option<PathBuf>,
    /// Keep the log and its evidence after a matching `--recovery`.
    keep: bool,
    /// The replay child of `--recovery`: replays this log and prints its result.
    recovery_replay: Option<PathBuf>,
    /// Measure the session's state at this cutoff (the first variant only).
    state_at: Option<u32>,
    /// The spare node (OA-REG-104): rebuild from this log, which may still be being written.
    spare_rebuild: Option<PathBuf>,
    /// The log of `--spare-rebuild` is still being written: its torn last record is cut.
    live: bool,
    /// A new file for `--spare-rebuild`: one line per record applied.
    lines: Option<PathBuf>,
    /// A session served as it happens, and its standby.
    serving: ServingArgs,
    /// Measure the time from a command to its pixels, logging into this new directory.
    input_response: Option<PathBuf>,
    /// The hold limits the console takes, in whole seconds; the caller gives both.
    hold_warn_s: Option<i64>,
    hold_ahead_s: Option<i64>,
    /// Wall milliseconds between receipt cutoffs of `--input-response`.
    period_ms: u64,
    default_profile: bool,
    /// Hash frames on the portable SHA-256 rounds, not the SHA extensions (OA-SHA-005). It covers
    /// the frame digests only: every other hash is on the portable rounds already.
    scalar_sha256: bool,
    /// Compare every redraw with a draw of the whole list and fail on a difference.
    check_redraws: bool,
    /// With `--input-response`: the commands' frame digests are taken after the frame is shown, as
    /// the console takes them (`--digests-at-once` takes them on the response path instead).
    digests_after: bool,
    /// Every net that runs without flight plans, the scope drawn, per-update times (OA-REG-097).
    whole_nas: bool,
    /// Exit 1 when the whole-NAS run is over its limits or a net did nothing.
    gate: bool,
    /// The terrain warning's manifest of a local whole-NAS run.
    msaw_inputs: Option<PathBuf>,
    /// Keep the scope's cached background in a whole-NAS run.
    keep_background_cache: bool,
    /// Save the scope's frames into this existing directory, one every `frames_every` updates.
    frames_dir: Option<PathBuf>,
    frames_every: Option<u32>,
    /// Which picture the saved frames are; `post` is a text-free picture for images only.
    frames_view: Option<FramesView>,
    /// A whole-NAS run waits for each update's second: a one-times replay (row w2-66).
    pace: bool,
    /// A whole-NAS run on this adaptation snapshot.
    snapshot: Option<PathBuf>,
    /// The centre of that snapshot; Jacksonville Center when not named.
    center: Option<Centre>,
    cut_to_center: bool,
    /// A whole-NAS run appends its record (hourly.tsv, updates.csv, margins.csv) to this existing directory as it goes.
    record: Option<PathBuf>,
    /// The daily report mode: nets with nothing to evaluate are written NOT RUN, not failed.
    daily: bool,
    /// A directory for the rolling input log: the cutoffs go through it and a command is delivered every ten seconds.
    commands: Option<PathBuf>,
    command_seed: u64,
    safety_digest: bool,
    grade_files: bool,
    open_alerts: bool,
    /// `--receive-window START,END` (UTC epoch seconds): the half-open interval the whole-NAS run reads of the clip and of the SFDPS.
    receive_window: Option<(i64, i64)>,
    memory_series: bool,
    /// `--source-interval-ms N`: how often the surveillance source reports (default live ADS-B, 1,000).
    source_interval_ms: i64,
}

fn number<T: std::str::FromStr>(value: Option<String>) -> Result<T, String> {
    value
        .ok_or_else(|| USAGE.to_string())?
        .parse()
        .map_err(|_| USAGE.to_string())
}

/// `--receive-window START,END`: two UTC epoch seconds, the first before the second.
fn receive_window(value: Option<String>) -> Result<(i64, i64), String> {
    let text = value.ok_or_else(|| USAGE.to_string())?;
    let parsed = text
        .split_once(',')
        .and_then(|(a, b)| Some((a.parse::<i64>().ok()?, b.parse::<i64>().ok()?)));
    match parsed {
        Some((a, b)) if 0 < a && a < b => Ok((a, b)),
        _ => Err("regional-scale-load: --receive-window START,END needs two UTC epoch seconds, the first before the second".to_string()),
    }
}

/// The whole-NAS options that mean nothing without `--whole-nas`, and the pairs that need each other.
fn check_options(out: &Args) -> Result<(), String> {
    oa_regional_measure::whole_nas::refuse_options(&oa_regional_measure::whole_nas::OptionsGiven {
        whole_nas: out.whole_nas,
        gate: out.gate,
        msaw_inputs: out.msaw_inputs.is_some(),
        keep_background_cache: out.keep_background_cache,
        memory: out.memory,
        out: out.clip.out.is_some(),
        frames_dir: out.frames_dir.is_some(),
        frames_every: out.frames_every.is_some(),
        frames_view: out.frames_view.is_some(),
        pace: out.pace,
        snapshot: out.snapshot.is_some(),
        record: out.record.is_some(),
        commands: out.commands.is_some(),
        safety_digest: out.safety_digest,
        grade_files: out.grade_files,
        open_alerts: out.open_alerts,
        memory_series: out.memory_series,
    })
}

/// The path an option was given.
fn path(given: Option<String>) -> Result<PathBuf, String> {
    given.map(PathBuf::from).ok_or_else(|| USAGE.to_string())
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        variants: vec![LoadVariant::Conus, LoadVariant::Dense],
        aircraft: 10_000,
        seconds: 600,
        warmup_s: 30,
        seed: 20_261_201,
        render: false,
        msaw: false,
        terrain: None,
        ca_reference: false,
        progress: false,
        clip: ClipArgs::default(),
        memory: false,
        heap: false,
        stages: false,
        phases: false,
        recovery: None,
        keep: false,
        recovery_replay: None,
        state_at: None,
        spare_rebuild: None,
        serving: ServingArgs::default(),
        live: false,
        lines: None,
        input_response: None,
        hold_warn_s: None,
        hold_ahead_s: None,
        period_ms: 1000,
        default_profile: false,
        scalar_sha256: false,
        check_redraws: false,
        digests_after: true,
        whole_nas: false,
        gate: false,
        msaw_inputs: None,
        keep_background_cache: false,
        frames_dir: None,
        frames_every: None,
        frames_view: None,
        pace: false,
        snapshot: None,
        center: None,
        cut_to_center: false,
        record: None,
        daily: false,
        commands: None,
        command_seed: 1,
        safety_digest: false,
        memory_series: false,
        grade_files: false,
        open_alerts: false,
        receive_window: None,
        source_interval_ms: oa_regional_session::route::LIVE_ADSB_INTERVAL_MS,
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--variant" => {
                let name = args.next().ok_or_else(|| USAGE.to_string())?;
                out.variants = if name == "both" {
                    vec![LoadVariant::Conus, LoadVariant::Dense]
                } else {
                    vec![LoadVariant::parse(&name).ok_or_else(|| USAGE.to_string())?]
                };
            }
            "--aircraft" => out.aircraft = number(args.next())?,
            "--seconds" => out.seconds = number(args.next())?,
            "--warmup" => out.warmup_s = number(args.next())?,
            "--seed" => out.seed = number(args.next())?,
            "--render" => out.render = true,
            "--msaw" => out.msaw = true,
            "--terrain" => out.terrain = Some(path(args.next())?),
            "--ca-reference" => out.ca_reference = true,
            "--progress" => out.progress = true,
            "--keep" => out.keep = true,
            "--recovery" => out.recovery = Some(path(args.next())?),
            "--recovery-replay" => out.recovery_replay = Some(path(args.next())?),
            "--state-at" => out.state_at = Some(number(args.next())?),
            "--spare-rebuild" => out.spare_rebuild = Some(path(args.next())?),
            "--live" => out.live = true,
            "--lines" => out.lines = Some(path(args.next())?),
            "--input-response" => out.input_response = Some(path(args.next())?),
            "--hold-efc-warn-s" => out.hold_warn_s = Some(number(args.next())?),
            "--hold-max-efc-ahead-s" => out.hold_ahead_s = Some(number(args.next())?),
            "--period-ms" => out.period_ms = number(args.next())?,
            "--memory" => out.memory = true,
            "--heap" => out.heap = true,
            "--default-profile" => out.default_profile = true,
            "--whole-nas" => out.whole_nas = true,
            "--gate" => out.gate = true,
            "--keep-background-cache" => out.keep_background_cache = true,
            "--msaw-inputs" => out.msaw_inputs = Some(path(args.next())?),
            "--frames-dir" => out.frames_dir = Some(path(args.next())?),
            "--frames-every" => out.frames_every = Some(number(args.next())?),
            "--frames-view" => {
                out.frames_view = Some(FramesView::parse(
                    &args.next().ok_or_else(|| USAGE.to_string())?,
                )?)
            }
            "--pace" => out.pace = true,
            "--snapshot" => out.snapshot = Some(path(args.next())?),
            "--center" => out.center = Some(Centre::named(&args.next().unwrap_or_default())?),
            "--cut-to-center" => out.cut_to_center = true,
            "--daily" => out.daily = true,
            "--commands" => out.commands = Some(path(args.next())?),
            "--command-seed" => out.command_seed = number(args.next())?,
            "--safety-digest" => out.safety_digest = true,
            "--grade-files" => out.grade_files = true,
            "--open-alerts" => out.open_alerts = true,
            "--receive-window" => out.receive_window = Some(receive_window(args.next())?),
            "--memory-series" => out.memory_series = true,
            "--source-interval-ms" => out.source_interval_ms = number(args.next())?,
            "--record" => out.record = Some(path(args.next())?),
            "--phases" => out.phases = true,
            "--scalar-sha256" => out.scalar_sha256 = true,
            "--check-redraws" => out.check_redraws = true,
            "--digests-after" => out.digests_after = true,
            "--digests-at-once" => out.digests_after = false,
            "--stages" => {
                out.stages = true;
                out.ca_reference = true;
            }
            other => {
                if !out.clip.accept(other, &mut args)? && !out.serving.accept(other, &mut args)? {
                    return Err(USAGE.to_string());
                }
            }
        }
    }
    check_options(&out)?;
    // The replay child of a recovery is not given the directory, and a whole-NAS run has --msaw-inputs.
    let elsewhere = out.whole_nas || out.recovery.is_some() || out.recovery_replay.is_some();
    if out.terrain.is_some() && (!out.msaw || elsewhere) {
        return Err(
            "regional-scale-load: --terrain DIR needs --msaw, and no --whole-nas or recovery"
                .to_string(),
        );
    }
    if out.center.is_some() && out.snapshot.is_none() {
        return Err("regional-scale-load: --center needs --snapshot FILE".to_string());
    }
    if out.cut_to_center && out.center.is_none() {
        return Err("regional-scale-load: --cut-to-center needs --center ID".to_string());
    }
    if let Some(dir) = &out.frames_dir {
        FramesConfig::new(dir, out.frames_every, out.frames_view.unwrap_or_default())?;
    }
    Ok(out)
}

/// The replay child of `--recovery`: one result line, exit 1 when the replay differs.
fn replay_child(variant: LoadVariant, render: bool, log: &Path) -> ExitCode {
    let report = scale_recovery::replay_child_with(variant, render, log);
    println!("{}", scale_recovery::child_line(&report));
    ExitCode::from(u8::from(!report.matched))
}

/// `--spare-rebuild LOG`: the spare node (OA-REG-104). Rebuilds the session from the log to its last
/// whole record and prints the digests; a difference names its record and digest and exits 1. The
/// time is from the start of `main`, so it covers the runtime's setup and the whole replay.
fn spare_rebuild(args: &Args, log: &Path, started: std::time::Instant) -> ExitCode {
    use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
    use oa_regional_session::spare_rebuild::{rebuild, Mode};
    let variant = args.variants.first().copied().unwrap_or(LoadVariant::Conus);
    let mode = if args.live {
        Mode::Live
    } else {
        Mode::Finished
    };
    let evidence = oa_regional_session::input_log_file::evidence_path(log);
    let built = new_runtime(centre_for(variant), profile_for(args.render), false)
        .and_then(|runtime| rebuild(runtime, log, &evidence, mode, args.lines.as_deref()));
    match built {
        Ok(rebuilt) => {
            println!("{}", rebuilt.text());
            println!(
                "rebuild_wall_s\t{}\t(process start to the digests matching)",
                scale_recovery::seconds_text(
                    u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX)
                )
            );
            println!("result\tmatch: every record's evidence equals the live session's");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            eprintln!("spare rebuild MISMATCH: {reason}");
            ExitCode::from(1)
        }
    }
}

/// `--state-at CUTOFF`: what the session's state costs there; exit 1 when it is not read back.
fn state_cost(load: LoadSpec, render: bool, cutoffs: u32) -> ExitCode {
    let config = RunConfig {
        load,
        seconds: cutoffs,
        warmup_s: 0,
        render,
        msaw: false,
        ca_reference: false,
    };
    match scale_state::state_at(&config, cutoffs) {
        Ok(cost) => {
            println!("{}", cost.text());
            ExitCode::from(u8::from(!cost.same))
        }
        Err(reason) => {
            eprintln!("run failed: {reason}");
            ExitCode::from(1)
        }
    }
}

/// `--recovery DIR`: the logged live run, then the replay of its log from the file, on a new runtime.
fn recovery(args: &Args, dir: &Path) -> ExitCode {
    let variant = args.variants.first().copied().unwrap_or(LoadVariant::Conus);
    let config = RunConfig {
        load: LoadSpec {
            seed: args.seed,
            aircraft: args.aircraft,
            variant,
        },
        seconds: args.seconds,
        warmup_s: args.warmup_s,
        render: args.render,
        msaw: false,
        ca_reference: false,
    };
    let made =
        oa_sealed::refuse(dir).and_then(|()| std::fs::create_dir(dir).map_err(|e| e.to_string()));
    if let Err(reason) = made {
        eprintln!("run failed: recovery directory: {reason}");
        return ExitCode::from(1);
    }
    // A child process needs `Command::new`, which the sealed-path guard allows only under a
    // pinned `seal-allow` comment; the replay runs here, on a new runtime, from the file on disk.
    // `--recovery-replay LOG` replays a kept log in a fresh process.
    let mut spawn = |log: &Path| -> scale_recovery::Replayed {
        let before = std::time::Instant::now();
        let child = scale_recovery::replay_child_with(variant, args.render, log);
        let wall = u64::try_from(before.elapsed().as_nanos()).unwrap_or(u64::MAX);
        Ok((child, wall))
    };
    match scale_recovery::measure(&config, dir, false, &mut spawn) {
        Ok(report) => {
            println!("{}", report.text());
            if report.matches() && !args.keep {
                for file in log_files(&dir.join("session.oalog")) {
                    let _ = std::fs::remove_file(file);
                }
                let _ = std::fs::remove_dir(dir);
            } else {
                eprintln!("the log and its evidence are kept in {}", dir.display());
                // The kept directory is a run directory `regional-bundle export` takes (OA-REG-091).
                if let Err(reason) = bundle::write_run_files(dir, variant, args.render) {
                    eprintln!("run failed: {reason}");
                    return ExitCode::from(1);
                }
            }
            ExitCode::from(report.exit_code())
        }
        Err(message) => {
            eprintln!("run failed: {message}");
            ExitCode::from(1)
        }
    }
}

/// `--input-response DIR`: the load with a command in each frame interval, and the time from each
/// command to its pixels.
fn input_response(args: &Args, dir: &Path) -> ExitCode {
    let variant = args.variants.first().copied().unwrap_or(LoadVariant::Conus);
    let (Some(warn), Some(ahead)) = (args.hold_warn_s, args.hold_ahead_s) else {
        eprintln!("--input-response needs --hold-efc-warn-s and --hold-max-efc-ahead-s: the hold limits come from the caller, there are no defaults");
        return ExitCode::from(2);
    };
    // With --stages the report adds the stage times of each input's redraw.
    stage_clock::set_enabled(args.stages);
    let to_ns = |seconds: i64| seconds.checked_mul(1_000_000_000).unwrap_or(i64::MAX);
    let config = ResponseConfig {
        run: RunConfig {
            load: LoadSpec {
                seed: args.seed,
                aircraft: args.aircraft,
                variant,
            },
            seconds: args.seconds,
            warmup_s: args.warmup_s,
            render: true,
            msaw: false,
            ca_reference: false,
        },
        period_ms: args.period_ms,
        holds: oa_hold::Config {
            efc_warn_ns: to_ns(warn),
            max_efc_ahead_ns: to_ns(ahead),
        },
        native: args.clip.size,
        digests_after: args.digests_after,
    };
    let made =
        oa_sealed::refuse(dir).and_then(|()| std::fs::create_dir(dir).map_err(|e| e.to_string()));
    if let Err(reason) = made {
        eprintln!("run failed: input-response directory: {reason}");
        return ExitCode::from(1);
    }
    let result = scale_response::measure(&config, dir);
    if !args.keep {
        let log = log_files(&dir.join("session.oalog"));
        for file in log
            .into_iter()
            .chain([dir.join(scale_response::AUDIT_FILE)])
        {
            let _ = std::fs::remove_file(file);
        }
        let _ = std::fs::remove_dir(dir);
    }
    match result {
        Ok(report) => {
            println!("{}", report.text());
            ExitCode::from(report.exit_code())
        }
        Err(message) => {
            eprintln!("run failed: {message}");
            ExitCode::from(1)
        }
    }
}

/// Where the wall time of a run went, on one line for the error stream: from `main` to the start of
/// the run, the setup, the frame loop (the steps themselves and the rest, which is the load
/// generator and the sampling between steps), and from the end of the loop to now. The process's
/// own start and exit are outside it: an outer timer's wall less `main total` is that.
fn phase_line(
    result: &oa_regional_session::scale_run::RunResult,
    to_run_s: f64,
    run_returned: f64,
    started: std::time::Instant,
) -> String {
    let loop_s = result.wall_s - result.setup_s;
    let steps_s = result.frames.iter().map(|f| f.step_ns as f64).sum::<f64>() / 1.0e9;
    format!(
        "phases s: main to run {:.3}, setup {:.3}, frames {:.3} (steps {:.3}, between steps {:.3}), after last frame {:.3}, main total {:.3}",
        to_run_s,
        result.setup_s,
        loop_s,
        steps_s,
        loop_s - steps_s,
        started.elapsed().as_secs_f64() - run_returned,
        started.elapsed().as_secs_f64()
    )
}

/// The drill of the raw picture on the synthetic load (`--inject-tracker-failure` without `--clip`).
fn run_drill(args: &Args, drill: &oa_regional_session::scale_drill::Drill) -> ExitCode {
    let variant = args.variants.first().copied().unwrap_or(LoadVariant::Conus);
    let config = RunConfig {
        load: LoadSpec {
            seed: args.seed,
            aircraft: args.aircraft,
            variant,
        },
        seconds: args.seconds,
        warmup_s: args.warmup_s,
        render: args.render,
        msaw: args.msaw,
        ca_reference: false,
    };
    match oa_regional_session::scale_drill::run_synthetic(&config, drill) {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(text) => {
            eprint!("{text}");
            ExitCode::from(1)
        }
    }
}

/// `--whole-nas --clip FILE`: the recorded clip through every net that runs without flight plans
/// with the scope drawn on every update (OA-REG-097). With `--gate`, exit 1 when it fails.
fn whole_nas(args: &Args) -> ExitCode {
    use oa_regional_measure::whole_nas::{
        failures, report, run_whole_nas_days_with_plans, write_memory_tsv, write_updates_csv,
        Limits, WholeNasConfig, FRAME_SIZE,
    };
    let Some(clip) = &args.clip.clip else {
        eprintln!("regional-scale-load: --whole-nas needs --clip FILE");
        return ExitCode::from(2);
    };
    if let Some(dir) = &args.commands {
        if !dir.is_dir() {
            eprintln!("regional-scale-load: --commands needs an existing directory");
            return ExitCode::from(2);
        }
    }
    if let Some(dir) = &args.record {
        if !dir.is_dir() {
            eprintln!("regional-scale-load: --record needs an existing directory");
            return ExitCode::from(2);
        }
    }
    let config = WholeNasConfig {
        real: args.snapshot.as_ref().map(|snapshot| RealAdaptation {
            cut: args.cut_to_center,
            ..RealAdaptation::new(snapshot.clone(), args.center.unwrap_or_default())
        }),
        pace: args.pace,
        record: args.record.clone(),
        commands: args.commands.as_ref().map(|dir| CommandConfig {
            dir: dir.clone(),
            seed: args.command_seed,
            every_s: oa_regional_measure::whole_nas_commands::EVERY_S,
            group_commit: true,
        }),
        safety_digest: args.safety_digest,
        grade_files: args.grade_files,
        open_alerts: args.open_alerts,
        memory_series: args.memory_series,
        source_interval_ms: args.source_interval_ms,
        hour_updates: oa_regional_measure::whole_nas_pace::HOUR_UPDATES,
        from_s: args.clip.from_s,
        to_s: args.clip.to_s,
        size: args.clip.size.unwrap_or(FRAME_SIZE),
        progress: args.progress,
        msaw_inputs: args.msaw_inputs.clone(),
        memory: args.memory,
        keep_background_cache: args.keep_background_cache,
        frames: match &args.frames_dir {
            Some(dir) => match FramesConfig::new(
                dir,
                args.frames_every,
                args.frames_view.unwrap_or_default(),
            ) {
                Ok(frames) => Some(frames),
                Err(message) => {
                    eprintln!("{message}");
                    return ExitCode::from(2);
                }
            },
            None => None,
        },
    };
    let mut clips = vec![clip.clone()];
    clips.extend(args.clip.then.iter().cloned());
    let run =
        match run_whole_nas_days_with_plans(&config, &clips, &args.clip.sfdps, args.receive_window)
        {
            Ok(run) => run,
            Err(message) => {
                eprintln!("run failed: {message}");
                return ExitCode::from(1);
            }
        };
    if let Some(dir) = &args.clip.out {
        // A run with a record directory has appended updates.csv as it went.
        if args.record.is_none() {
            if let Err(message) = write_updates_csv(dir, &run.updates) {
                eprintln!("run failed: {message}");
                return ExitCode::from(1);
            }
        }
        if let Some(table) = &run.memory_tsv {
            if let Err(message) = write_memory_tsv(dir, table) {
                eprintln!("run failed: {message}");
                return ExitCode::from(1);
            }
        }
    }
    let limits = Limits::default();
    println!("{}", report(&run, &limits));
    if args.daily {
        // The daily report mode: nets with nothing to evaluate are written NOT RUN with their
        // reason and the run completes; only a missed deadline or an undrawn scope fails it.
        let text = oa_regional_measure::whole_nas_pace::not_run_text(&run);
        println!("{text}");
        if let Some(dir) = &args.record {
            if let Err(message) = std::fs::write(dir.join("not-run.txt"), &text) {
                eprintln!("run failed: {message}");
                return ExitCode::from(1);
            }
        }
        return ExitCode::from(u8::from(oa_regional_measure::whole_nas_pace::daily_failed(
            &run,
        )));
    }
    ExitCode::from(u8::from(args.gate && !failures(&run, &limits).is_empty()))
}

/// The modes about the input log, each of which runs alone: the replay child, the spare node, the
/// standby, the recovery measurement and the input-response measurement.
fn recovery_modes(args: &Args, started: std::time::Instant) -> Option<ExitCode> {
    if let Some(log) = &args.recovery_replay {
        let variant = args.variants.first().copied().unwrap_or(LoadVariant::Conus);
        return Some(replay_child(variant, args.render, log));
    }
    if let Some(log) = &args.spare_rebuild {
        return Some(spare_rebuild(args, log, started));
    }
    let load = LoadSpec {
        seed: args.seed,
        aircraft: args.aircraft,
        variant: args.variants.first().copied().unwrap_or(LoadVariant::Conus),
    };
    if let Some(cutoffs) = args.state_at {
        return Some(state_cost(load, args.render, cutoffs));
    }
    if let Some(code) = args.serving.run(load, args.seconds, args.render) {
        return Some(code);
    }
    if let Some(dir) = &args.recovery {
        return Some(recovery(args, dir));
    }
    args.input_response
        .as_ref()
        .map(|dir| input_response(args, dir))
}

/// The bytes of the conflict-alert preset a clip run was asked for, `synthetic` being the one of the
/// nuisance measurement, made here and not read. One that cannot be read is said, with the exit code.
fn ca_preset_bytes(path: Option<&Path>) -> Result<Option<Vec<u8>>, ExitCode> {
    match path {
        None => Ok(None),
        Some(path) if path.as_os_str() == "synthetic" => Ok(Some(
            oa_regional_measure::scale_nuisance::synthetic_preset_text().into_bytes(),
        )),
        Some(path) => oa_regional_session::cli::read_guarded(path, oa_ca::CA_PRESET_MAX_BYTES)
            .map(Some)
            .map_err(|text| {
                eprintln!("regional-scale-load: {text}");
                ExitCode::from(2)
            }),
    }
}

fn main() -> ExitCode {
    // The allocator setting comes before anything of size is allocated (OA-REG-064).
    oa_malloc_tune::fix_large_block_threshold();
    let process_started = std::time::Instant::now();
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    args.serving.settle_states();
    // seal-allow: a /proc file naming the host CPU for the measurement record; never an input
    let cpu = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|text| oa_regional_session::scale_run::cpu_name(&text))
        .unwrap_or_default();
    let cores = std::thread::available_parallelism().map_or(0, usize::from);
    if args.scalar_sha256 {
        oa_sha256_ni::force_scalar();
    }
    println!("machine: {cpu}, {cores} logical cores, single-threaded run");
    println!("sha256 rounds\t{}", oa_sha256_ni::path().name());
    oa_regional_session::scale_run::set_terrain_dir(args.terrain.clone());
    if args.check_redraws {
        oa_regional_session::scale_run::set_check_redraws(true);
        println!("redraw check\ton: every redraw is compared with the whole draw");
    }
    if let Some(code) = recovery_modes(&args, process_started) {
        return code;
    }
    if args.whole_nas {
        return whole_nas(&args);
    }
    stage_clock::set_enabled(args.stages);
    if !args.clip.then.is_empty() {
        eprintln!("regional-scale-load: --then needs --whole-nas");
        return ExitCode::from(2);
    }
    if let Some(clip) = &args.clip.clip {
        let mci = match &args.clip.mci_config {
            Some(path) => match oa_regional_session::cli::read_guarded(
                path,
                oa_regional_session::mci_session::MAX_CONFIG_BYTES,
            )
            .and_then(|bytes| oa_regional_session::mci_session::parse_config(&bytes))
            {
                Ok(config) => Some(config),
                Err(text) => {
                    eprintln!("regional-scale-load: {text}");
                    return ExitCode::from(2);
                }
            },
            None => None,
        };
        let ca_preset = match ca_preset_bytes(args.clip.ca_preset.as_deref()) {
            Ok(preset) => preset,
            Err(code) => return code,
        };
        let config = ClipConfig {
            alert_dump: args.clip.alert_dump.clone(),
            alert_rates: args.clip.alert_rates,
            ca_preset,
            from_s: args.clip.from_s,
            to_s: args.clip.to_s,
            warmup_s: args.warmup_s,
            render: args.render,
            msaw: args.msaw,
            chicago: args.clip.chicago,
            range_nm: args.clip.range_nm,
            size: args.clip.size,
            snaps: args.clip.snaps.clone(),
            out: args.clip.out.clone(),
            drill: args.clip.drill,
            progress: args.progress,
            memory: args.memory,
            heap: args.heap,
            stages: args.stages,
            mci,
            tag_audit: args.clip.tag_audit,
            report_display: args.clip.report_display,
        };
        return match run_clip_report(&config, clip, &args.clip.sfdps) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("run failed: {message}");
                ExitCode::from(1)
            }
        };
    }
    if let Some(drill) = &args.clip.drill {
        return run_drill(&args, drill);
    }
    for variant in args.variants {
        let to_run_s = process_started.elapsed().as_secs_f64();
        let config = RunConfig {
            load: LoadSpec {
                seed: args.seed,
                aircraft: args.aircraft,
                variant,
            },
            seconds: args.seconds,
            warmup_s: args.warmup_s,
            render: args.render,
            msaw: args.msaw,
            ca_reference: args.ca_reference,
        };
        let progress = args.progress;
        let show = |sample: &oa_regional_session::scale_run::FrameSample| {
            if progress {
                eprintln!(
                    "second {} tracks {} step {:.0} ms rss {} MiB",
                    sample.second,
                    sample.tracks,
                    sample.step_ns as f64 / 1.0e6,
                    sample.peak_rss_kib / 1024
                );
            }
        };
        let result = if args.default_profile {
            run_default_profile(&config, args.memory, show)
        } else if args.memory {
            run_with_report(&config, show).map(|(result, memory)| (result, Some(memory)))
        } else {
            run(&config, show).map(|result| (result, None))
        };
        match result {
            Ok((result, memory)) => {
                let run_returned = process_started.elapsed().as_secs_f64();
                println!("{}", report(&result));
                if args.stages {
                    println!("{}", stage_table(&result));
                }
                if args.phases {
                    eprintln!(
                        "{}",
                        phase_line(&result, to_run_s, run_returned, process_started)
                    );
                }
                if let Some(memory) = memory {
                    println!("{}", memory.to_tsv());
                }
            }
            Err(message) => {
                eprintln!("run failed: {message}");
                return ExitCode::from(1);
            }
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn parse(flags: &[&str]) -> Result<Args, String> {
        parse_args(flags.iter().map(|f| f.to_string()))
    }

    // REQ: OA-REG-061
    #[test]
    fn a_flag_neither_the_run_nor_the_clip_takes_is_refused_with_the_usage() {
        assert_eq!(parse(&["--no-such-flag"]).err(), Some(USAGE.to_string()));
        assert_eq!(parse(&["--seconds"]).err(), Some(USAGE.to_string()));
    }

    // REQ: OA-REG-080
    #[test]
    fn the_input_response_flags_reach_the_arguments_and_the_period_defaults_to_one_second() {
        let args = parse(&[
            "--input-response",
            "d",
            "--hold-efc-warn-s",
            "60",
            "--hold-max-efc-ahead-s",
            "3600",
            "--period-ms",
            "250",
        ])
        .unwrap();
        assert_eq!(
            args.input_response.as_deref(),
            Some(std::path::Path::new("d"))
        );
        assert_eq!(
            (args.hold_warn_s, args.hold_ahead_s, args.period_ms),
            (Some(60), Some(3600), 250)
        );
        let none = parse(&[]).unwrap();
        assert!(none.input_response.is_none());
        // The digests are taken after the frame is shown, as the console takes them, unless asked.
        assert!(none.digests_after);
        assert!(parse(&["--digests-after"]).unwrap().digests_after);
        assert!(!parse(&["--digests-at-once"]).unwrap().digests_after);
        // `both` is the two variants, a name is one.
        assert_eq!(
            parse(&["--variant", "both"]).unwrap().variants,
            vec![LoadVariant::Conus, LoadVariant::Dense]
        );
        assert_eq!(
            parse(&["--variant", "dense"]).unwrap().variants,
            vec![LoadVariant::Dense]
        );
        assert_eq!(none.period_ms, 1000);
        assert_eq!(parse(&["--period-ms"]).err(), Some(USAGE.to_string()));
    }

    // REQ: OA-REG-061
    #[test]
    fn a_clip_flag_reaches_the_clip_arguments_and_a_run_flag_does_not() {
        let args = parse(&["--clip", "a.clip", "--render", "--seconds", "7"]).unwrap();
        assert_eq!(
            args.clip.clip.as_deref(),
            Some(std::path::Path::new("a.clip"))
        );
        assert!(args.render);
        assert_eq!(args.seconds, 7);
        assert!(parse(&[]).unwrap().clip.clip.is_none());
    }

    // REQ: OA-REG-097
    #[test]
    fn a_center_is_one_of_the_twenty_and_needs_its_snapshot() {
        let args = parse(&["--whole-nas", "--snapshot", "s", "--center", "ZAU"]).unwrap();
        assert_eq!(args.center.map(|c| c.id), Some("ZAU"));
        let alone = parse(&["--whole-nas", "--center", "ZAU"]).err().unwrap();
        assert!(alone.contains("--center needs --snapshot"));
        assert!(!args.cut_to_center);
        let cut = [
            "--whole-nas",
            "--snapshot",
            "s",
            "--center",
            "ZAU",
            "--cut-to-center",
        ];
        assert!(parse(&cut).unwrap().cut_to_center);
        let none = parse(&["--whole-nas", "--cut-to-center"]).err().unwrap();
        assert!(none.contains("--cut-to-center needs --center"));
        let unknown = parse(&["--whole-nas", "--snapshot", "s", "--center", "ZZZ"]);
        assert!(unknown.err().unwrap().contains("ZZZ"));
    }

    // Derivation: `--then` adds the clips of the days after `--clip`, in the order given, and
    // there are none without it.
    // REQ: OA-REG-097
    #[test]
    fn then_adds_the_later_days_in_order_and_there_are_none_without_it() {
        let args = parse(&["--whole-nas", "--clip", "a", "--then", "b", "--then", "c"]).unwrap();
        let then: Vec<&std::path::Path> = args.clip.then.iter().map(|p| p.as_path()).collect();
        assert_eq!(then, [std::path::Path::new("b"), std::path::Path::new("c")]);
        assert!(parse(&["--whole-nas", "--clip", "a"])
            .unwrap()
            .clip
            .then
            .is_empty());
        assert!(parse(&["--then"]).is_err());
    }

    // REQ: OA-REG-097
    #[test]
    fn the_whole_nas_flags_reach_the_arguments_and_are_off_without_them() {
        let args = parse(&[
            "--whole-nas",
            "--gate",
            "--clip",
            "a.clip",
            "--size",
            "800x600",
        ])
        .unwrap();
        assert!(args.whole_nas && args.gate);
        assert_eq!(args.clip.size, Some((800, 600)));
        let none = parse(&["--clip", "a.clip"]).unwrap();
        assert!(!none.whole_nas && !none.gate);
    }

    // REQ: OA-REG-097
    #[test]
    fn the_frame_options_are_taken_with_the_whole_nas_run_and_refused_when_they_cannot_work() {
        let dir = std::env::temp_dir();
        let dir = dir.to_str().unwrap();
        let base = ["--whole-nas", "--clip", "a.clip"];
        let with = |extra: &[&str]| parse(&[&base[..], extra].concat());
        let args = with(&["--frames-dir", dir, "--frames-every", "5"]).unwrap();
        assert_eq!(args.frames_dir.as_deref(), Some(std::path::Path::new(dir)));
        assert_eq!(args.frames_every, Some(5));
        let args = with(&["--frames-dir", dir]).unwrap();
        assert_eq!(args.frames_every, None);
        let zero = with(&["--frames-dir", dir, "--frames-every", "0"]);
        assert!(zero.err().unwrap().contains("--frames-every 0"));
        let missing = with(&["--frames-dir", "/no/such/frames/dir"])
            .err()
            .unwrap();
        assert!(missing.contains("create it first (mkdir -p /no/such/frames/dir)"));
        let alone = with(&["--frames-every", "3"]).err().unwrap();
        assert!(alone.contains("--frames-every needs --frames-dir"));
        let without = parse(&["--clip", "a.clip", "--frames-dir", dir])
            .err()
            .unwrap();
        assert!(without.contains("--frames-dir needs --whole-nas"));
        assert!(parse(&["--whole-nas", "--frames-every"]).is_err());
        let post = with(&["--frames-dir", dir, "--frames-view", "post"]).unwrap();
        assert_eq!(post.frames_view, Some(FramesView::Post));
        assert_eq!(args.frames_view, None);
        let unknown = with(&["--frames-dir", dir, "--frames-view", "wide"])
            .err()
            .unwrap();
        assert!(unknown.contains("--frames-view wide is not a view"));
        let alone = with(&["--frames-view", "post"]).err().unwrap();
        assert!(alone.contains("--frames-view needs --frames-dir"));
    }
}
