//! Drives the real regional runtime with a [`ScaleLoad`] and measures each frame (CAP gate J1c).
//! Shell (B1, B3, B7).
//!
//! Every second of simulated traffic is one receipt cutoff through [`regional_step`]: the same
//! flight table, tracker, conflict alert, optional MSAW and optional scope raster a session runs.
//! Wall-clock time and resident memory are measurements only: they are read after a frame is
//! computed, printed, and never enter a frame, a hash or a decision (RULESET B6).

use crate::cli::synthetic_model;
use crate::runtime::{
    regional_enable_synthetic_msaw, regional_new_with_profile, regional_step, RegionalFrame,
    RegionalRunProfile, RegionalRuntime,
};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad, CLUSTER_LAT_E7, CLUSTER_LON_E7};
use crate::scale_memory::{MemoryReport, MemorySampler};
use crate::session::ReceiptBatch;
use crate::stage_clock::{self, STAGE_COUNT};
use crate::surveillance::SurveillanceConfig;
use std::path::PathBuf;
use std::time::Instant;

const SECOND_NS: i64 = 1_000_000_000;

/// What to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunConfig {
    pub load: LoadSpec,
    /// Simulated seconds, counted after the warm-up.
    pub seconds: u32,
    /// Seconds before the measured window, so every aircraft has reported and been confirmed.
    pub warmup_s: u32,
    /// Draw the scope raster (display-list cost) and not only the analysis products.
    pub render: bool,
    /// Attach the synthetic-terrain MSAW service.
    pub msaw: bool,
    /// Also time a standalone conflict-alert cycle on each frame's tracks (a reference for the
    /// share of the frame that is CA, outside the measured frame time).
    pub ca_reference: bool,
}

/// Every capacity counter a frame carries. A counter named `*_lost` or `*_over*` is a loss: it
/// must be zero, or the report shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// Tracker: measurements refused because no track slot was free.
    pub tracker_capacity_refused: u64,
    pub tracker_numerical_refused: u64,
    pub tracker_rows_unrepresentable: u64,
    pub tracker_nan_covariance: u64,
    pub tracker_late_window: u64,
    /// Tracker: output rows computed in this frame (cumulative difference).
    pub tracker_rows_computed: u64,
    /// CA: rows past its track capacity, tracks the grid did not reach, pairs dropped at the
    /// candidate table, and the evaluation shortfall.
    pub ca_rows_over_capacity: u64,
    pub ca_tracks_unscanned: u64,
    pub ca_candidates: u64,
    pub ca_candidates_dropped: u64,
    pub ca_not_evaluated: u64,
    /// The pairs looked ahead for at later places, the walks of them that went on in steps, their work, and
    /// the pairs left out once that was done.
    pub ca_ahead_pairs: u64,
    pub ca_ahead_stepped: u64,
    pub ca_ahead_work: u64,
    pub ca_not_looked_ahead: u64,
    pub ca_grid_work: u64,
    pub ca_work_short: u64,
    pub ca_input_short: u64,
    /// Alerts open after the frame and refused for the open table (MSAW) or the log (CA).
    pub ca_open: u64,
    pub msaw_rows_over_capacity: u64,
    pub msaw_open_table_refused: u64,
    pub msaw_over_budget: u64,
    /// MSAW: rows it evaluated, and rows at a point its terrain source does not cover.
    pub msaw_evaluated: u64,
    pub msaw_no_coverage: u64,
    pub tracks_not_shown: u64,
    pub live_without_row: u64,
    pub baro_table_full: u64,
    pub measurement_rejections: u64,
    pub display_off_screen: u64,
    pub display_refused: u64,
    pub warnings: u64,
}

/// One frame's measurements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSample {
    pub second: u32,
    pub events: u32,
    /// Wall-clock nanoseconds of the whole [`regional_step`].
    pub step_ns: u64,
    /// Nanoseconds of that step this thread was on a CPU, and nanoseconds it waited in the run
    /// queue (`/proc/thread-self/schedstat`): on a loaded machine the wall time is the sum of these
    /// and sleeping, and only the on-CPU part is the computation. 0 where `/proc` is unreadable.
    pub cpu_ns: u64,
    pub wait_ns: u64,
    /// On-CPU nanoseconds of a standalone CA cycle on the same tracks; 0 when not asked for.
    pub ca_reference_ns: u64,
    /// The most grid work one track's search spent in the frame's conflict-alert cycle.
    pub ca_track_work_max: u64,
    /// Nanoseconds of the step in each stage of [`crate::stage_clock::Stage`], in its order; all
    /// zero when the stage clock is off.
    pub stage_ns: [u64; STAGE_COUNT],
    /// What each declutter pass of the step did with the taken-place flags; all zero when the
    /// stage clock is off.
    pub pass_counts: [stage_clock::PassCounts; stage_clock::PASS_SLOTS],
    /// The tracker's shadow-scan checks this step: passed over by the reach bound, and full.
    pub shadow: stage_clock::ShadowCounts,
    /// Peak resident memory of the process so far, KiB (`VmHWM`).
    pub peak_rss_kib: u64,
    pub tracks: u32,
    pub tentative: u32,
    pub displayed: u32,
    pub counters: Counters,
}

/// A finished run.
#[derive(Clone, Debug)]
pub struct RunResult {
    pub config: RunConfig,
    pub profile_tracks: usize,
    /// Every frame, warm-up included (`warmup_s + seconds` entries).
    pub frames: Vec<FrameSample>,
    /// Wall-clock seconds the whole run took and the setup alone took.
    pub wall_s: f64,
    pub setup_s: f64,
    /// One-minute load average (all processes of the machine) at the start and the end.
    pub load_start: String,
    pub load_end: String,
    /// The first warning text of the last frame, for the report.
    pub last_warning: String,
}

/// The processor's name from the text of `/proc/cpuinfo`: the `model name` line where there is one,
/// and on ARM, whose kernel writes none, the implementer and part codes.
pub fn cpu_name(cpuinfo: &str) -> Option<String> {
    let field = |key: &str| {
        cpuinfo.lines().find_map(|l| {
            let (name, value) = l.split_once(':')?;
            (name.trim_end() == key).then(|| value.trim().to_owned())
        })
    };
    field("model name").or_else(|| {
        let (maker, part) = (field("CPU implementer")?, field("CPU part")?);
        Some(format!("ARM implementer {maker} part {part}"))
    })
}

/// On-CPU and run-queue-wait nanoseconds of the calling thread so far, `(0, 0)` where unreadable.
pub fn thread_times_ns() -> (u64, u64) {
    // seal-allow: a /proc file of this thread's CPU time for the measurement; never an input
    let Ok(text) = std::fs::read_to_string("/proc/thread-self/schedstat") else {
        return (0, 0);
    };
    let mut fields = text
        .split_whitespace()
        .map(|f| f.parse::<u64>().unwrap_or(0));
    (fields.next().unwrap_or(0), fields.next().unwrap_or(0))
}

/// The one-minute load average as `/proc/loadavg` prints it (digits and a point), `?` where
/// unreadable. Text, so no float is read from outside the program.
pub fn load_average() -> String {
    // seal-allow: a /proc file of the host load for the measurement record; never an input
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|t| t.split_whitespace().next().map(str::to_string))
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        .unwrap_or_else(|| "?".to_string())
}

/// Peak resident memory of this process in KiB, 0 where `/proc` is unreadable.
pub fn peak_rss_kib() -> u64 {
    // seal-allow: a /proc file of this process's peak memory for the measurement; never an input
    let Ok(text) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    text.lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

/// The scope view each load variant is run under: the continental US, or 150 NM of the terminal
/// cluster.
pub fn centre_for(variant: LoadVariant) -> SurveillanceConfig {
    match variant {
        LoadVariant::Conus => SurveillanceConfig {
            centre_lat_e7: 390_000_000,
            centre_lon_e7: -960_000_000,
            range_nm: 1_600.0,
        },
        LoadVariant::Dense => SurveillanceConfig {
            centre_lat_e7: CLUSTER_LAT_E7,
            centre_lon_e7: CLUSTER_LON_E7,
            range_nm: 150.0,
        },
    }
}

/// Pairs a cycle evaluated: the candidates it found less those it did not evaluate.
fn evaluated_of(c: &Counters) -> u64 {
    c.ca_candidates.saturating_sub(c.ca_not_evaluated)
}

pub fn counters_of(frame: &RegionalFrame, previous_rows: &mut u64) -> Counters {
    let s = &frame.surveillance;
    let ca = &s.ca_stats;
    let tracker = &s.tracker_stats;
    let rows_now = tracker.rows_computed;
    let rows = rows_now.saturating_sub(*previous_rows);
    *previous_rows = rows_now;
    let (msaw_over, msaw_refused, msaw_unscanned, msaw_evaluated, msaw_no_coverage) =
        s.msaw.as_ref().map_or((0, 0, 0, 0, 0), |m| {
            let stats = m.stats;
            (
                stats.map_or(0, |c| c.rows_over_capacity),
                m.open_table_refused,
                stats.map_or(0, |c| c.over_budget),
                stats.map_or(0, |c| c.evaluated),
                stats.map_or(0, |c| c.no_coverage),
            )
        });
    let traffic = s.traffic_stats.unwrap_or_default();
    Counters {
        tracker_capacity_refused: tracker.capacity_refused,
        tracker_numerical_refused: tracker.numerical_refused,
        tracker_rows_unrepresentable: tracker.rows_unrepresentable,
        tracker_nan_covariance: tracker.nan_covariance,
        tracker_late_window: tracker.late_window,
        tracker_rows_computed: rows,
        ca_rows_over_capacity: ca.rows_over_capacity,
        ca_tracks_unscanned: ca.tracks_unscanned,
        ca_candidates: ca.candidates,
        ca_candidates_dropped: ca.candidates_dropped,
        ca_not_evaluated: ca.not_evaluated,
        ca_ahead_pairs: ca.ahead_pairs,
        ca_ahead_stepped: ca.ahead_stepped,
        ca_ahead_work: ca.ahead_work,
        ca_not_looked_ahead: ca.not_looked_ahead,
        ca_grid_work: ca.grid_work,
        ca_work_short: s.ca_work_short,
        ca_input_short: s.ca_input_short,
        ca_open: s.ca_open.len() as u64,
        msaw_rows_over_capacity: msaw_over,
        msaw_open_table_refused: msaw_refused,
        msaw_over_budget: msaw_unscanned,
        msaw_evaluated,
        msaw_no_coverage,
        tracks_not_shown: u64::from(s.track_loss.tracks_not_shown),
        live_without_row: u64::from(s.track_loss.live_without_row),
        baro_table_full: s.baro_table_full,
        measurement_rejections: s.measurement_rejections,
        display_off_screen: u64::from(traffic.off_screen),
        display_refused: u64::from(traffic.refused),
        warnings: s.warnings.len() as u64,
    }
}

/// The profile a run uses: the 12,288-track analysis profile, drawn or not.
pub fn profile_for(render: bool) -> RegionalRunProfile {
    if render {
        RegionalRunProfile::scale_tracks_rendered()
    } else {
        RegionalRunProfile::scale_tracks()
    }
}

/// A standalone conflict alert with the session's own settings, fed each frame's tracks.
struct CaReference {
    ca: oa_ca::CaState,
    alerts: oa_ca::AlertLog,
    events: oa_ca::EventLog,
    states: oa_safety::net::StateTable,
}

impl CaReference {
    fn new(profile: RegionalRunProfile) -> Result<Self, String> {
        let surveillance = profile.surveillance;
        let config = crate::surveillance::regional_ca_config(surveillance, None);
        Ok(Self {
            ca: oa_ca::ca_new(&config).map_err(|e| format!("{e:?}"))?,
            alerts: oa_ca::alert_log_new(surveillance.max_open_alerts)
                .map_err(|e| format!("{e:?}"))?,
            events: oa_ca::event_log_new(surveillance.max_tracks).map_err(|e| format!("{e:?}"))?,
            states: oa_safety::net::state_table_new(10 * SECOND_NS, 0)
                .map_err(|e| format!("{e:?}"))?,
        })
    }

    /// On-CPU nanoseconds one conflict-alert cycle takes on this frame's tracks.
    fn time_cycle(&mut self, frame: &RegionalFrame) -> u64 {
        let rows: Vec<oa_ca::CaTrack> = frame
            .surveillance
            .tracks
            .iter()
            .map(|t| oa_ca::CaTrack {
                lat_deg: f64::from(t.lat_e7) / 1.0e7,
                lon_deg: f64::from(t.lon_e7) / 1.0e7,
                addr: t.address,
                vel_east_mps: t.east_mmps as f32 / 1000.0,
                vel_north_mps: t.north_mmps as f32 / 1000.0,
                r95_m: t.r95_mm as f32 / 1000.0,
                alt_ft: t.altitude_ft as f32,
                vrate_fpm: t.vertical_rate_fpm as f32,
                flags: 0,
                ground: oa_ca::AIRBORNE,
                ..oa_ca::CaTrack::BARE
            })
            .collect();
        oa_ca::alert_log_clear(&mut self.alerts);
        oa_ca::event_log_clear(&mut self.events);
        let (cpu_before, _) = thread_times_ns();
        oa_ca::ca_cycle(
            &mut self.ca,
            frame.surveillance.time_ns,
            &rows,
            &mut self.alerts,
            &mut self.events,
            &mut self.states,
        );
        thread_times_ns().0.saturating_sub(cpu_before)
    }
}

/// Runs the load through the real runtime and measures every frame. `sink` sees each sample as
/// it is taken (the tool prints progress from it).
pub fn run(config: &RunConfig, sink: impl FnMut(&FrameSample)) -> Result<RunResult, String> {
    run_profile(config, profile_for(config.render), sink, None, &mut |_| {})
}

/// As [`run`], on the profile a session starts with by default (the load's tracks are refused
/// above its track table): the measurement of what the default reserves and carries.
pub fn run_default_profile(
    config: &RunConfig,
    memory: bool,
    sink: impl FnMut(&FrameSample),
) -> Result<(RunResult, Option<MemoryReport>), String> {
    let mut sampler = memory.then(MemorySampler::new);
    let result = run_profile(
        config,
        crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE,
        sink,
        sampler.as_mut(),
        &mut |_| {},
    )?;
    Ok((result, sampler.map(MemorySampler::finish)))
}

/// As [`run`], reading the size of every structure after each frame (the per-structure memory
/// report). The frames it computes are the frames [`run`] computes.
pub fn run_with_report(
    config: &RunConfig,
    sink: impl FnMut(&FrameSample),
) -> Result<(RunResult, MemoryReport), String> {
    let (result, report) = run_observed(config, true, sink, |_| {})?;
    let report = report.ok_or("memory report missing")?;
    Ok((result, report))
}

/// As [`run`], with the memory report on or off and `observe` shown every frame as it is computed
/// (a test compares the frames of a run with the report on and off).
pub fn run_observed(
    config: &RunConfig,
    memory: bool,
    sink: impl FnMut(&FrameSample),
    mut observe: impl FnMut(&RegionalFrame),
) -> Result<(RunResult, Option<MemoryReport>), String> {
    let mut sampler = memory.then(MemorySampler::new);
    let result = run_profile(
        config,
        profile_for(config.render),
        sink,
        sampler.as_mut(),
        &mut observe,
    )?;
    Ok((result, sampler.map(MemorySampler::finish)))
}

/// As [`run`], on a profile whose track table holds `max_tracks`: the way to run a load past a
/// capacity without 10,000 aircraft. Every other capacity is the 12,288-track profile's.
pub fn run_with_capacity(config: &RunConfig, max_tracks: usize) -> Result<RunResult, String> {
    let mut profile = profile_for(config.render);
    profile.surveillance.max_tracks = max_tracks;
    run_profile(config, profile, |_| {}, None, &mut |_| {})
}

thread_local! {
    static CHECK_REDRAWS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Makes every runtime this thread makes compare each redraw with a draw of the whole list, and
/// fail the frame on a difference (the `--check-redraws` option and the tests that hold a redraw
/// to the whole draw). It allocates a frame per runtime and slows the run; it changes no frame.
pub fn set_check_redraws(on: bool) {
    CHECK_REDRAWS.with(|flag| flag.set(on));
}

thread_local! {
    static TERRAIN: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Has the terrain warning of every runtime this thread makes read the 3DEP tiles of `dir` in place of
/// the flat synthetic terrain (the `--terrain` option); none gives the flat one back.
pub fn set_terrain_dir(dir: Option<PathBuf>) {
    TERRAIN.with(|held| held.replace(dir));
}

/// The terrain warning of a runtime of the load: over the flat terrain, or the tiles this thread was given.
fn enable_msaw(runtime: &mut RegionalRuntime, sizes: (usize, usize)) -> Result<(), String> {
    let Some(dir) = TERRAIN.with(|held| held.borrow().clone()) else {
        return regional_enable_synthetic_msaw(runtime);
    };
    let prep = crate::msaw_bridge::regional_enable_msaw_over_terrain(runtime, &dir, sizes)?;
    eprintln!(
        "terrain: {} tiles listed, {} read, {} refused",
        prep.listed, prep.loaded, prep.refused
    );
    Ok(())
}

/// A runtime of the scale test's synthetic adaptation under `view`, with the synthetic terrain
/// warning attached when asked.
pub fn new_runtime(
    view: SurveillanceConfig,
    profile: RegionalRunProfile,
    msaw: bool,
) -> Result<RegionalRuntime, String> {
    let model = synthetic_model()?;
    let sizes = (
        profile.surveillance.max_tracks,
        profile.surveillance.max_frames,
    );
    let snapshot = oa_airspace::core::snapshot::encode(&model)
        .map_err(|error| format!("snapshot encode: {error:?}"))?;
    let mut runtime =
        regional_new_with_profile(model, oa_sha256::sha256(&snapshot), *b"ZAU1", view, profile)?;
    if CHECK_REDRAWS.with(std::cell::Cell::get) {
        crate::runtime::regional_check_redraws(&mut runtime, true)?;
    }
    if msaw {
        enable_msaw(&mut runtime, sizes)?;
    }
    Ok(runtime)
}

/// The bytes of the scale test's synthetic adaptation: the snapshot a facility bundle carries
/// (OA-REG-091) and whose SHA-256 the input log of the load is bound to.
pub fn synthetic_snapshot() -> Result<Vec<u8>, String> {
    oa_airspace::core::snapshot::encode(&synthetic_model()?)
        .map_err(|error| format!("snapshot encode: {error:?}"))
}

/// A runtime built from the snapshot bytes alone, as a cold replay builds it: the adaptation is
/// the bytes it is given and its SHA-256 is theirs, with no model held in the process.
pub fn runtime_from_snapshot(
    snapshot: &[u8],
    view: SurveillanceConfig,
    profile: RegionalRunProfile,
) -> Result<RegionalRuntime, String> {
    let model = oa_airspace::core::snapshot::decode(snapshot)
        .map_err(|error| format!("adaptation snapshot: {error:?}"))?;
    regional_new_with_profile(model, oa_sha256::sha256(snapshot), *b"ZAU1", view, profile)
}

/// As [`new_runtime`], with conflict alert on the preset text `preset` (facility ZAU) instead of
/// the development settings.
pub fn new_runtime_with_ca_preset(
    view: SurveillanceConfig,
    profile: RegionalRunProfile,
    msaw: bool,
    preset: &[u8],
) -> Result<RegionalRuntime, String> {
    let model = synthetic_model()?;
    let sizes = (
        profile.surveillance.max_tracks,
        profile.surveillance.max_frames,
    );
    let snapshot = oa_airspace::core::snapshot::encode(&model)
        .map_err(|error| format!("snapshot encode: {error:?}"))?;
    let mut runtime = crate::runtime::regional_new_with_ca_preset_and_profile(
        model,
        oa_sha256::sha256(&snapshot),
        *b"ZAU1",
        view,
        profile,
        preset,
    )?;
    if msaw {
        enable_msaw(&mut runtime, sizes)?;
    }
    Ok(runtime)
}

pub(crate) fn start(
    config: &RunConfig,
    profile: RegionalRunProfile,
) -> Result<(ScaleLoad, RegionalRuntime), String> {
    let load = ScaleLoad::new(config.load);
    let runtime = new_runtime(centre_for(config.load.variant), profile, config.msaw)?;
    Ok((load, runtime))
}

/// One receipt cutoff through the runtime, measured: the frame and its sample. `previous_rows` is
/// the tracker's cumulative row count after the previous frame (updated here). The conflict-alert
/// reference time is left at zero for the caller to fill.
pub fn measure_step(
    runtime: &mut RegionalRuntime,
    batch: &ReceiptBatch,
    second: u32,
    previous_rows: &mut u64,
) -> Result<(FrameSample, RegionalFrame), String> {
    measure_step_with(
        runtime,
        batch,
        second,
        previous_rows,
        crate::runtime::regional_step_second,
    )
}

/// [`measure_step`] with the cutoff taken by `take`, which a run with an input log uses to put
/// the step through the log. The time of `take` is the step's time.
pub fn measure_step_with(
    runtime: &mut RegionalRuntime,
    batch: &ReceiptBatch,
    second: u32,
    previous_rows: &mut u64,
    take: impl FnOnce(&mut RegionalRuntime, &ReceiptBatch) -> Result<RegionalFrame, String>,
) -> Result<(FrameSample, RegionalFrame), String> {
    let events = u32::try_from(batch.events.len()).unwrap_or(u32::MAX);
    let (cpu_before, wait_before) = thread_times_ns();
    stage_clock::begin_step();
    let before = Instant::now();
    let frame = take(runtime, batch)?;
    let step_ns = u64::try_from(before.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let stage_ns = stage_clock::take();
    let pass_counts = stage_clock::take_passes();
    let shadow = stage_clock::take_shadow();
    let (cpu_after, wait_after) = thread_times_ns();
    let sample = FrameSample {
        second,
        events,
        step_ns,
        cpu_ns: cpu_after.saturating_sub(cpu_before),
        wait_ns: wait_after.saturating_sub(wait_before),
        ca_reference_ns: 0,
        ca_track_work_max: crate::runtime::regional_ca_track_work_max(runtime),
        stage_ns,
        pass_counts,
        shadow,
        peak_rss_kib: peak_rss_kib(),
        tracks: u32::try_from(frame.surveillance.tracks.len()).unwrap_or(u32::MAX),
        tentative: frame.surveillance.tentative_tracks,
        displayed: frame.surveillance.displayed,
        counters: counters_of(&frame, previous_rows),
    };
    Ok((sample, frame))
}

/// What a feed gap did to a loaded session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GapOutcome {
    pub tracks_before: usize,
    /// The refusal text when the gap's frame was refused, else `None`.
    pub refusal: Option<String>,
    /// Tracks in the frame after the gap (0 when refused).
    pub tracks_after: usize,
    pub step_ns: u64,
}

/// Runs `config.warmup_s` seconds, then one receipt cutoff `gap_s` seconds after the last,
/// and reports whether the session took it. A refusal is the
/// loud kind: the step returns its error and the runtime is left as it was.
pub fn gap_probe(
    config: &RunConfig,
    profile: RegionalRunProfile,
    gap_s: u32,
) -> Result<GapOutcome, String> {
    let (load, mut runtime) = start(config, profile)?;
    let mut tracks_before = 0;
    for second in 1..=config.warmup_s {
        let frame = regional_step(&mut runtime, &load.batch(second)?)?;
        tracks_before = frame.surveillance.tracks.len();
    }
    let batch = load.batch(config.warmup_s + gap_s)?;
    let before = Instant::now();
    let result = regional_step(&mut runtime, &batch);
    let step_ns = u64::try_from(before.elapsed().as_nanos()).unwrap_or(u64::MAX);
    Ok(match result {
        Ok(frame) => GapOutcome {
            tracks_before,
            refusal: None,
            tracks_after: frame.surveillance.tracks.len(),
            step_ns,
        },
        Err(text) => GapOutcome {
            tracks_before,
            refusal: Some(text),
            tracks_after: 0,
            step_ns,
        },
    })
}

fn run_profile(
    config: &RunConfig,
    profile: RegionalRunProfile,
    mut sink: impl FnMut(&FrameSample),
    mut memory: Option<&mut MemorySampler>,
    observe: &mut dyn FnMut(&RegionalFrame),
) -> Result<RunResult, String> {
    let load_start = load_average();
    let started = Instant::now();
    let (load, mut runtime) = start(config, profile)?;
    let setup_s = started.elapsed().as_secs_f64();
    if let Some(sampler) = memory.as_deref_mut() {
        sampler.stage("after the runtime is built");
    }
    let total = config.warmup_s + config.seconds;
    let mut frames = Vec::with_capacity(total as usize);
    let mut reference = if config.ca_reference {
        Some(CaReference::new(profile)?)
    } else {
        None
    };
    let mut previous_rows = 0;
    let mut last_warning = String::new();
    let mut scratch = crate::scale_load::LoadScratch::default();
    for second in 1..=total {
        let batch = load.batch_with(second, &mut scratch)?;
        let (mut sample, frame) = measure_step(&mut runtime, &batch, second, &mut previous_rows)?;
        sample.ca_reference_ns = reference.as_mut().map_or(0, |r| r.time_cycle(&frame));
        if let Some(text) = frame.surveillance.warnings.first() {
            last_warning.clone_from(text);
        }
        if let Some(sampler) = memory.as_deref_mut() {
            sampler.sample(&runtime, &frame);
        }
        if let Some(sampler) = memory.as_deref_mut() {
            if second == 1 {
                sampler.stage("after the first frame");
            }
            if second == config.warmup_s {
                sampler.stage("end of warm-up");
            }
        }
        observe(&frame);
        sink(&sample);
        frames.push(sample);
        // The frame's rows go back to the runtime, as the session's own reader does.
        crate::runtime::regional_reclaim(&mut runtime, frame);
        load.recycle(&mut scratch, batch);
    }
    if let Some(sampler) = memory {
        sampler.clone_probe(&runtime)?;
    }
    Ok(RunResult {
        config: *config,
        profile_tracks: profile.surveillance.max_tracks,
        frames,
        wall_s: started.elapsed().as_secs_f64(),
        setup_s,
        load_start,
        load_end: load_average(),
        last_warning,
    })
}

/// Nearest-rank percentile of `values` (sorted in place), `p` in 0..=100. Zero for no values.
pub fn percentile(values: &mut [u64], p: u32) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    let rank = (values.len() * p as usize).div_ceil(100).max(1);
    values.get(rank - 1).copied().unwrap_or(0)
}

/// The measured window of a result: the frames after the warm-up.
pub fn measured(result: &RunResult) -> &[FrameSample] {
    result
        .frames
        .get(result.config.warmup_s as usize..)
        .unwrap_or(&[])
}

/// The distribution of one per-frame value over the measured window: `(min, p50, p99, max)`.
pub fn spread(result: &RunResult, pick: impl Fn(&FrameSample) -> u64) -> (u64, u64, u64, u64) {
    let mut values: Vec<u64> = measured(result).iter().map(pick).collect();
    let min = values.iter().copied().min().unwrap_or(0);
    let max = values.iter().copied().max().unwrap_or(0);
    (
        min,
        percentile(&mut values, 50),
        percentile(&mut values, 99),
        max,
    )
}

/// The conflict-alert cost lines of the report: the cost of an evaluated pair, from the frames that
/// ran with the stage clock on (the busiest frame by pairs evaluated, and the whole window), and the
/// busiest track's grid work.
fn ca_cost_lines(out: &mut String, result: &RunResult) {
    let ca_at = crate::stage_clock::stage_index(crate::stage_clock::Stage::ConflictAlert);
    let timed: Vec<&FrameSample> = result
        .frames
        .iter()
        .filter(|f| f.stage_ns.get(ca_at).copied().unwrap_or(0) != 0)
        .collect();
    if let Some(busiest) = timed.iter().max_by_key(|f| evaluated_of(&f.counters)) {
        let ns = busiest.stage_ns.get(ca_at).copied().unwrap_or(0);
        let evaluated = evaluated_of(&busiest.counters).max(1);
        let (all_ns, all_pairs) = timed.iter().fold((0u64, 0u64), |(n, p), f| {
            (
                n.saturating_add(f.stage_ns.get(ca_at).copied().unwrap_or(0)),
                p.saturating_add(evaluated_of(&f.counters)),
            )
        });
        line(
            out,
            "CA busiest frame (most pairs evaluated)",
            format!(
                "second {}  candidates {}  evaluated {}  CA stage {} ms  {} ns per evaluated pair",
                busiest.second,
                busiest.counters.ca_candidates,
                evaluated_of(&busiest.counters),
                ns / 1_000_000,
                ns / evaluated
            ),
        );
        line(
            out,
            "CA stage ns per evaluated pair, whole window",
            format!("{}", all_ns / all_pairs.max(1)),
        );
    }
    line(
        out,
        "CA busiest track's grid work",
        four(spread(result, |f| f.ca_track_work_max)),
    );
}

/// One row of the table: a label and the formatted value.
fn line(out: &mut String, label: &str, value: String) {
    out.push_str(&format!("  {label:<34}{value}\n"));
}

fn ms(ns: u64) -> String {
    format!("{:.1}", ns as f64 / 1.0e6)
}

fn four(values: (u64, u64, u64, u64)) -> String {
    format!(
        "min {}  p50 {}  p99 {}  max {}",
        values.0, values.1, values.2, values.3
    )
}

/// A table row of one counter: its label, whether a nonzero value is a loss, and where to read it.
type CounterRow = (&'static str, bool, fn(&Counters) -> u64);

/// The measurement table of one run: frame time, memory, track count and every capacity counter
/// over the measured window. A counter that is a loss is marked `LOSS` when it is not zero.
pub fn report(result: &RunResult) -> String {
    let mut out = report_header(result);
    out.push_str(&report_body(result));
    out
}

/// The first line of [`report`]: the synthetic load, its length and whether the scope is drawn.
pub fn report_header(result: &RunResult) -> String {
    let cfg = &result.config;
    format!(
        "== {} variant: {} aircraft, seed {}, {} s measured after {} s warm-up, {} ==\n",
        cfg.load.variant.name(),
        cfg.load.aircraft,
        cfg.load.seed,
        cfg.seconds,
        cfg.warmup_s,
        if cfg.render {
            "scope drawn"
        } else {
            "analysis only"
        },
    )
}

/// The table of [`report`] without its header line.
pub fn report_body(result: &RunResult) -> String {
    let cfg = &result.config;
    let mut out = String::new();
    let (_, p50, p99, max) = spread(result, |f| f.step_ns);
    line(
        &mut out,
        "frame compute ms",
        format!("p50 {}  p99 {}  max {}", ms(p50), ms(p99), ms(max)),
    );
    let (_, _, _, rss) = spread(result, |f| f.peak_rss_kib);
    if cfg.ca_reference {
        let (_, p50, p99, max) = spread(result, |f| f.ca_reference_ns);
        line(
            &mut out,
            "CA cycle alone (reference) ms",
            format!("p50 {}  p99 {}  max {}", ms(p50), ms(p99), ms(max)),
        );
    }
    let (_, cpu50, cpu99, cpumax) = spread(result, |f| f.cpu_ns);
    line(
        &mut out,
        "frame on-CPU ms",
        format!("p50 {}  p99 {}  max {}", ms(cpu50), ms(cpu99), ms(cpumax)),
    );
    let (_, w50, w99, wmax) = spread(result, |f| f.wait_ns);
    line(
        &mut out,
        "frame run-queue wait ms",
        format!("p50 {}  p99 {}  max {}", ms(w50), ms(w99), ms(wmax)),
    );
    line(&mut out, "peak RSS MiB", format!("{}", rss / 1024));
    line(
        &mut out,
        "profile track capacity",
        result.profile_tracks.to_string(),
    );
    line(
        &mut out,
        "tracks",
        four(spread(result, |f| u64::from(f.tracks))),
    );
    line(
        &mut out,
        "tentative tracks",
        four(spread(result, |f| u64::from(f.tentative))),
    );
    line(
        &mut out,
        "reports per frame",
        four(spread(result, |f| u64::from(f.events))),
    );
    line(
        &mut out,
        "displayed on the scope",
        four(spread(result, |f| u64::from(f.displayed))),
    );
    let picks: [CounterRow; 29] = [
        ("tracker capacity_refused", true, |c| {
            c.tracker_capacity_refused
        }),
        ("tracker numerical_refused", true, |c| {
            c.tracker_numerical_refused
        }),
        ("tracker rows_unrepresentable", true, |c| {
            c.tracker_rows_unrepresentable
        }),
        ("tracker nan_covariance", true, |c| c.tracker_nan_covariance),
        ("tracker late_window", true, |c| c.tracker_late_window),
        ("tracker rows computed / frame", false, |c| {
            c.tracker_rows_computed
        }),
        ("CA rows_over_capacity", true, |c| c.ca_rows_over_capacity),
        ("CA tracks_unscanned", true, |c| c.ca_tracks_unscanned),
        ("CA candidates / frame", false, |c| c.ca_candidates),
        ("CA pairs evaluated / frame", false, |c| evaluated_of(c)),
        ("CA candidates_dropped", true, |c| c.ca_candidates_dropped),
        ("CA not_evaluated", true, |c| c.ca_not_evaluated),
        ("CA pairs ahead / frame", false, |c| c.ca_ahead_pairs),
        ("CA ahead stepped / frame", false, |c| c.ca_ahead_stepped),
        ("CA ahead work / frame", false, |c| c.ca_ahead_work),
        ("CA not_looked_ahead", true, |c| c.ca_not_looked_ahead),
        ("CA grid_work / frame", false, |c| c.ca_grid_work),
        ("CA work_short", true, |c| c.ca_work_short),
        ("CA input_short", true, |c| c.ca_input_short),
        ("CA alerts open", false, |c| c.ca_open),
        ("MSAW rows_over_capacity", true, |c| {
            c.msaw_rows_over_capacity
        }),
        ("MSAW open_table_refused", true, |c| {
            c.msaw_open_table_refused
        }),
        ("MSAW over_budget", true, |c| c.msaw_over_budget),
        ("MSAW rows evaluated / frame", false, |c| c.msaw_evaluated),
        ("MSAW rows with no terrain coverage", false, |c| {
            c.msaw_no_coverage
        }),
        ("tracks_not_shown", true, |c| c.tracks_not_shown),
        ("live_without_row", true, |c| c.live_without_row),
        ("baro_table_full (cumulative)", true, |c| c.baro_table_full),
        ("measurement_rejections (cumulative)", true, |c| {
            c.measurement_rejections
        }),
    ];
    for (label, is_loss, pick) in picks {
        let values = spread(result, |f| pick(&f.counters));
        let flag = if is_loss && values.3 != 0 {
            "  <-- LOSS"
        } else {
            ""
        };
        line(&mut out, label, format!("{}{flag}", four(values)));
    }
    ca_cost_lines(&mut out, result);
    let off = spread(result, |f| f.counters.display_off_screen);
    let refused = spread(result, |f| f.counters.display_refused);
    line(
        &mut out,
        "display off_screen / refused",
        format!("max {} / max {}", off.3, refused.3),
    );
    line(
        &mut out,
        "warnings per frame",
        four(spread(result, |f| f.counters.warnings)),
    );
    if !result.last_warning.is_empty() {
        line(&mut out, "last warning", result.last_warning.clone());
    }
    line(
        &mut out,
        "wall s (setup / total)",
        format!("{:.1} / {:.1}", result.setup_s, result.wall_s),
    );
    out
}
