//! The whole-NAS measurement (OA-REG-097, tracker row w2-39). Shell (B1, B3, B7).
//!
//! `regional-scale-load --whole-nas --clip FILE` streams one recorded ADS-B clip through the real
//! regional runtime with every safety net that can run without flight plans switched on and the
//! scope drawn on every one-second update over the whole continental US at 1920 x 1080: conflict
//! alert, terrain warning, the conflict probe, the parallel-final monitor, the Mode C intruder
//! alert, route conformance and the level bust alert. It records, for each update, the wall time
//! of the feed (reading and normalizing that second's reports) and of the step, the time in each
//! stage of the step, and the peak memory, and it counts what each net evaluated, so that a net
//! that silently does nothing is seen. `--gate` turns the result into an exit status.
//!
//! Adaptation. This mode runs on the repository's synthetic adaptation and the built-in settings
//! only, so a run can be made in public CI: terrain is the flat synthetic terrain, the final
//! monitor's runways are four fictional airports placed under busy approach areas, and the Mode C
//! limits and the route limits are made-up measurement values. The report names which nets ran
//! on which. Nothing here reads FAA-derived adaptation (CIFP, the minimum-altitude chart, NASR).
//!
//! Flight plans do not exist in this phase. The conflict probe then runs its cycle over no flights
//! and probes no pair, route conformance counts every track as having no flight, the Mode C
//! alert has no controlled track to pair, and the level bust alert has no assigned altitude to
//! hold a track to. The report says so for each; the gate requires the probe to have run its
//! cycles and the other nets that can look at a track to have looked at some, and does not
//! require the level bust alert, which cannot look at any without a plan.
//!
//! Timings are measurements only: they are read after a frame is computed and never enter a
//! frame, a hash or a decision (RULESET B6).

use crate::input::NormalizedEvent;
use crate::memory_series::Series;
use crate::recordings_reader::RecordingSource;
use crate::recordings_stream::{
    stream_normalized_events_days_marked, NormalizedStreamSummary, StreamInput,
};
use crate::runtime::{
    regional_enable_mci, regional_enable_route_conform, regional_enable_synthetic_msaw,
    regional_level_bust_alerts_raised, regional_level_bust_on_ground, regional_level_bust_tracks,
    regional_mci_totals, regional_msaw_floor_stats, regional_msaw_refused_tiles,
    regional_new_with_final_monitor_for_facility, regional_release_scope_background,
    regional_route_conform_last, regional_route_conform_totals, RegionalFrame, RegionalRuntime,
};
use crate::scale_clip::Ticker;
use crate::scale_load::LoadVariant;
use crate::scale_memory::{Bytes, MemorySampler, Rows};
use crate::scale_run::{
    centre_for, measure_step, measure_step_with, peak_rss_kib, percentile, profile_for,
};
use crate::session::ReceiptBatch;
use crate::stage_clock::{self, STAGE_COUNT, STAGE_NAMES};
use crate::surveillance::SurveillanceConfig;
use crate::update_summary::UpdateSummary;
use crate::whole_nas_commands::{chain_safety, CommandConfig, Commands, CommandsRun};
use crate::whole_nas_frames::{FrameRow, FrameWriter, FramesConfig, FramesReport};
use crate::whole_nas_pace::{
    final_text, hour_line, load_model, margins_rows, parallel_pairs, refused_pair,
    sample_margin_ns, Pacer, RealAdaptation, HOUR_HEADER, HOUR_UPDATES, MARGINS_HEADER,
};
use crate::whole_nas_record::DayRecorder;
use crate::whole_nas_writer::RecordWriter;
use oa_regional_session::probe_cycle::{AlertStatus, ProbeTarget};

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

const SECOND_NS: i64 = 1_000_000_000;
/// Distinct warning texts kept for the report, and the characters of one kept as its key.
const MAX_WARNING_KINDS: usize = 24;
const WARNING_KEY_CHARS: usize = 160;
/// The centre code the clip is normalized and run under, as the other clip runs do.
const CENTRE: [u8; 4] = *b"ZAU1";
/// The centre code of a run on a real adaptation snapshot (the Jacksonville Center view).
const REAL_CENTRE: [u8; 4] = *b"ZJX1";
/// The scope's size in pixels.
pub const FRAME_SIZE: (u32, u32) = (1920, 1080);
/// The 99th percentile of an update may be at most this: half of the one-second update, the
/// margin the row asks for. Nanoseconds.
pub const P99_LIMIT_NS: u64 = 500_000_000;
/// No update may take longer than this, the whole second. Nanoseconds.
pub const MAX_LIMIT_NS: u64 = 1_000_000_000;

/// The Mode C intruder alert's limits: made up for a measurement, not FAA values.
const MCI_CONFIG: &[u8] = b"look_ahead_s 60\nbase_ft 1000\nhorizontal_m 5000\nvertical_ft 1000\n";

/// The route conformance's values: made up for a measurement, not FAA values. With a work cap of
/// 256 the round-robin period at the profile's 12,288 tracks is 48 s, inside the 60 s gap.
const ROUTE_SETUP: crate::route_conform::RouteConformSetup =
    crate::route_conform::RouteConformSetup {
        limit_mm: 5_000_000,
        raise_after: 3,
        clear_after: 3,
        gap_s: 60,
        work_cap: 256,
    };

/// The landing thresholds of the four fictional airports of the synthetic final-monitor
/// adaptation, `(airport, end, lat_e7, lon_e7)`. Each is a pair of parallel runways 3,000 m long
/// and 2,400 m apart, placed under the approach area of a busy hub so that recorded traffic
/// reaches the monitor. They are not any airport's runways and carry no facility claim.
const SYNTHETIC_THRESHOLDS: [(&str, &str, i32, i32); 16] = [
    ("SYN1", "27L", 419_678_081, -878_866_537),
    ("SYN1", "27R", 419_893_919, -878_866_537),
    ("SYN1", "09R", 419_678_081, -879_229_463),
    ("SYN1", "09L", 419_893_919, -879_229_463),
    ("SYN2", "27L", 336_259_081, -844_118_973),
    ("SYN2", "27R", 336_474_919, -844_118_973),
    ("SYN2", "09R", 336_259_081, -844_443_027),
    ("SYN2", "09L", 336_474_919, -844_443_027),
    ("SYN3", "27L", 398_453_081, -1_046_561_273),
    ("SYN3", "27R", 398_668_919, -1_046_561_273),
    ("SYN3", "09R", 398_453_081, -1_046_912_727),
    ("SYN3", "09L", 398_668_919, -1_046_912_727),
    ("SYN4", "36L", 328_863_102, -970_531_532),
    ("SYN4", "36R", 328_863_102, -970_274_468),
    ("SYN4", "18R", 329_132_898, -970_531_532),
    ("SYN4", "18L", 329_132_898, -970_274_468),
];

/// The synthetic final-monitor adaptation: both directions of each fictional airport's parallels,
/// eight pairs (the most a facility names), with the values the session tests use.
pub fn synthetic_final_adaptation() -> String {
    let mut text = String::from("OAFM-1\nfacility=ZAU\n");
    for (airport, first, second) in [
        ("SYN1", "27L", "27R"),
        ("SYN1", "09L", "09R"),
        ("SYN2", "27L", "27R"),
        ("SYN2", "09L", "09R"),
        ("SYN3", "27L", "27R"),
        ("SYN3", "09L", "09R"),
        ("SYN4", "36L", "36R"),
        ("SYN4", "18L", "18R"),
    ] {
        text.push_str(&format!(
            "pair={airport},{first},{second},ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=16000\n"
        ));
    }
    text
}

/// An adapted model that holds the synthetic landing thresholds and nothing else.
pub fn synthetic_runway_model() -> oa_airspace::model::Model {
    use oa_airspace::model::{self, Meta};
    let mut model = model::empty_model(Meta {
        nasr_effective: 20_261_101,
        cifp_cycle: 2611,
        artcc: "ZAU".to_owned(),
        buffer_m: 0,
        nasr_sha256: [0; 32],
        cifp_sha256: [0; 32],
    });
    // The model keeps its points sorted by identifier, then scope.
    let mut sorted = SYNTHETIC_THRESHOLDS.to_vec();
    sorted.sort_by_key(|(airport, end, _, _)| (*end, *airport));
    for (airport, end, lat, lon) in sorted {
        let mut intern = |text: &str| {
            let raw = model.strings.offsets.len().saturating_sub(1);
            let index = model::StrIx::new(u32::try_from(raw).unwrap_or(0));
            model.strings.text.push_str(text);
            model
                .strings
                .offsets
                .push(u32::try_from(model.strings.text.len()).unwrap_or(0));
            index
        };
        let ident = intern(end);
        let scope = intern(airport);
        model.points.kind.push(model::point_kind::THRESHOLD);
        model.points.lat.push(lat);
        model.points.lon.push(lon);
        model.points.elev_ft.push(model::ELEV_NONE);
        model.points.ident.push(ident);
        model.points.alt_ident.push(model::StrIx::NONE);
        model.points.region.push(model::StrIx::NONE);
        model.points.scope.push(scope);
        model.points.name.push(model::StrIx::NONE);
        model::bit_push(&mut model.points.src_nasr, false);
        model::bit_push(&mut model.points.src_cifp, false);
        model::bit_push(&mut model.points.in_area, true);
        model::bit_push(&mut model.points.cls_b, false);
        model::bit_push(&mut model.points.cls_c, false);
        model::bit_push(&mut model.points.cls_d, false);
        model::bit_push(&mut model.points.cls_e, false);
    }
    model
}

/// The runtime of the whole-NAS run: the continental-US view, the scope drawn at `size`, and every
/// net that runs without flight plans on its synthetic or built-in settings.
///
/// With `msaw` (an `OA-MSAW-INPUTS` manifest and the first cutoff of the clip in milliseconds,
/// which admits the manifest's METAR rows, for a local run) the terrain warning runs on the data
/// the manifest names in place of the synthetic terrain; every other net stays synthetic. The
/// second value is what that data held.
pub fn whole_nas_runtime(
    size: (u32, u32),
    msaw: Option<(&Path, i64)>,
    keep_background_cache: bool,
    real: Option<&RealAdaptation>,
) -> Result<(RegionalRuntime, Option<LocalMsaw>), String> {
    whole_nas_runtime_with_pairs(size, msaw, keep_background_cache, real)
        .map(|(runtime, local, _)| (runtime, local))
}

/// [`whole_nas_runtime`] and the number of parallel pairs its final monitor runs on.
pub fn whole_nas_runtime_with_pairs(
    size: (u32, u32),
    msaw: Option<(&Path, i64)>,
    keep_background_cache: bool,
    real: Option<&RealAdaptation>,
) -> Result<(RegionalRuntime, Option<LocalMsaw>, usize), String> {
    let mut profile = profile_for(true);
    // Flight plans reach the route store (OA-FLT-073): its pool is the one sized for a day of
    // current plans, the routes of a flight replaced by key.
    profile.max_route_revisions = oa_regional_session::route::MAX_CURRENT_ROUTE_PLANS;
    profile.reclaim_current_route_by_key = true;
    profile.surveillance.frame_width = size.0;
    profile.surveillance.frame_height = size.1;
    let (facility, centre_code) = if real.is_some() {
        ("ZJX", REAL_CENTRE)
    } else {
        ("ZAU", CENTRE)
    };
    let (model, snapshot_sha256, view, mut pairs) = match real {
        // A real adaptation: the snapshot's own model and hash, the scope view the run names,
        // and the parallel pairs its landing thresholds hold (row w2-66).
        Some(real) => {
            let (model, sha) = load_model(&real.snapshot)?;
            let pairs = parallel_pairs(&model);
            let (lat, lon, range) = real.view;
            let view = SurveillanceConfig {
                centre_lat_e7: lat,
                centre_lon_e7: lon,
                range_nm: f64::from(range),
            };
            (model, sha, view, pairs)
        }
        None => {
            let model = synthetic_runway_model();
            let snapshot = oa_airspace::core::snapshot::encode(&model)
                .map_err(|error| format!("snapshot encode: {error:?}"))?;
            (
                model,
                oa_sha256::sha256(&snapshot),
                centre_for(LoadVariant::Conus),
                Vec::new(),
            )
        }
    };
    // A real pair the monitor refuses (runways too close to be a parallel pair) is dropped and
    // named on the error stream; the rest start the monitor.
    let (mut runtime, pairs_used) = loop {
        let text = if real.is_some() {
            final_text(&pairs)
        } else {
            synthetic_final_adaptation()
        };
        let model = model.clone();
        match regional_new_with_final_monitor_for_facility(
            facility,
            model,
            snapshot_sha256,
            centre_code,
            view,
            profile,
            text.as_bytes(),
        ) {
            Ok(runtime) => {
                let used = if real.is_some() {
                    pairs.len().min(crate::whole_nas_pace::MAX_PAIRS)
                } else {
                    0
                };
                break (runtime, used);
            }
            Err(refusal) => {
                let dropped = real.is_some().then(|| refused_pair(&refusal)).flatten();
                match dropped.and_then(|pair| pairs.iter().position(|p| *p == pair)) {
                    Some(at) => {
                        eprintln!("whole-NAS: {refusal}; the pair is left out");
                        pairs.remove(at);
                    }
                    None => return Err(refusal),
                }
            }
        }
    };
    let local = match msaw {
        Some((manifest, cutoff_ms)) => {
            let (data, _) = crate::msaw_bridge::load_msaw_manifest(manifest, cutoff_ms)?;
            let held = LocalMsaw::of(&data.provenance);
            crate::runtime::regional_enable_msaw(&mut runtime, data)?;
            Some(held)
        }
        None => {
            regional_enable_synthetic_msaw(&mut runtime)?;
            None
        }
    };
    regional_enable_mci(&mut runtime, &crate::mci_session::parse_config(MCI_CONFIG)?)?;
    regional_enable_route_conform(&mut runtime, ROUTE_SETUP)?;
    oa_regional_session::runtime::regional_enable_association_tally(&mut runtime)?;
    // The scope's cached background is a second frame of pixels held to draw a little faster; the
    // run gives it up and draws every frame whole, to the same pixels.
    if !keep_background_cache {
        regional_release_scope_background(&mut runtime)?;
    }
    if std::env::var_os("OPENATCA_FAR_PLANS").is_some() {
        // A diagnosis of the plans far from their route keeps the route texts it needs.
        runtime.keep_nas_route_texts();
    }
    if let Some(real) = real {
        // The navaid variations of a route-reference snapshot sit beside it (OA-FLT-073).
        let mut beside = real.snapshot.as_os_str().to_owned();
        beside.push(".variations");
        let beside = PathBuf::from(beside);
        if beside.is_file() {
            // seal-allow: the route reference's own sidecar, bound to the snapshot by its SHA-256
            let text = std::fs::read_to_string(&beside)
                .map_err(|e| format!("{}: {e}", beside.display()))?;
            runtime.set_nas_route_variations(
                oa_airspace::shell::nas_route::variations_from_text(&snapshot_sha256, &text)
                    .map_err(|e| format!("{}: {e}", beside.display()))?,
            );
        }
    }
    Ok((runtime, local, pairs_used))
}

/// What the terrain warning's local manifest held, read from what loaded and not from what the
/// manifest asked for. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalMsaw {
    /// A terrain directory was named (its tiles are read at setup, see OA-REG-099).
    pub terrain: bool,
    /// Obstacle files loaded, their records, and the lines refused in them.
    pub obstacle_files: usize,
    pub obstacle_records: usize,
    pub obstacle_lines_refused: u64,
    /// The minimum-altitude chart loaded (its file name), if any.
    pub chart: Option<String>,
    /// The CIFP loaded (its file name), if any.
    pub cifp: Option<String>,
    /// METAR files read.
    pub metar_files: usize,
}

impl LocalMsaw {
    fn of(p: &crate::measure_access::RegionalProvenance) -> Self {
        Self {
            terrain: p.terrain_dir_present,
            obstacle_files: p.dof_currencies.len(),
            obstacle_records: p.dof_records,
            obstacle_lines_refused: p.dof_rejected_lines,
            chart: p.chart.as_ref().map(|c| c.name.clone()),
            cifp: p.cifp.as_ref().map(|c| c.name.clone()),
            metar_files: p.metar_source_files,
        }
    }

    /// What the run ran on, from what loaded.
    fn adaptation(&self) -> String {
        let mut parts = vec![if self.terrain {
            "terrain tiles".to_string()
        } else {
            "no terrain tiles".to_string()
        }];
        parts.push(if self.obstacle_files == 0 {
            "no obstacle file".to_string()
        } else {
            format!(
                "{} obstacle file(s), {} records, {} lines refused",
                self.obstacle_files, self.obstacle_records, self.obstacle_lines_refused
            )
        });
        parts.push(match &self.chart {
            Some(name) => format!("minimum-altitude chart {name}"),
            None => "no minimum-altitude chart".to_string(),
        });
        parts.push(match &self.cifp {
            Some(name) => format!("CIFP {name}"),
            None => "no CIFP".to_string(),
        });
        parts.push(format!("{} METAR file(s)", self.metar_files));
        format!("LOCAL manifest ({}), not for CI", parts.join("; "))
    }

    /// What the manifest did not give the net.
    fn missing(&self) -> String {
        let mut parts = Vec::new();
        if !self.terrain {
            parts.push("no terrain");
        }
        if self.obstacle_files == 0 {
            parts.push("no obstacles");
        }
        if self.chart.is_none() {
            parts.push("no minimum-altitude chart (MVA)");
        }
        if self.cifp.is_none() {
            parts.push("no airport areas (need CIFP)");
        }
        if self.obstacle_lines_refused > 0 {
            parts.push("obstacle lines refused");
        }
        if parts.is_empty() {
            "terrain only over the tiles the manifest names".to_string()
        } else {
            parts.join(", ")
        }
    }
}

/// What to run. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WholeNasConfig {
    /// The first and last (exclusive) second of the clip to run; seconds count from its first
    /// cutoff.
    pub from_s: i64,
    pub to_s: Option<i64>,
    pub size: (u32, u32),
    /// Print one progress line every ten updates to standard error.
    pub progress: bool,
    /// The terrain warning's input manifest of a local run; `None` is the synthetic terrain.
    pub msaw_inputs: Option<PathBuf>,
    /// Read every structure of the runtime after each update and report the largest use of each.
    pub memory: bool,
    /// Keep the scope's cached background (a second frame of pixels) as the console does.
    pub keep_background_cache: bool,
    /// Save the scope's frames as the options `--frames-dir` and `--frames-every` ask.
    pub frames: Option<FramesConfig>,
    /// Run on a real adaptation snapshot, not the synthetic one (row w2-66); `None` is synthetic.
    pub real: Option<RealAdaptation>,
    /// Wait for each update's second on the wall clock: a one-times replay (row w2-66).
    pub pace: bool,
    /// A run's record directory (it exists): `hourly.tsv`, `updates.csv` and, when paced,
    /// `margins.csv` are appended to as the run goes, each hour of updates and the rest at the
    /// end, so a stopped run loses at most an hour.
    pub record: Option<PathBuf>,
    /// Put the cutoffs through the session's input log and deliver a command every ten seconds
    /// (needs `pace` and `record`; row w2-66).
    pub commands: Option<CommandConfig>,
    /// Chain a digest of the tracks and alerts of every frame, whether or not commands run.
    pub safety_digest: bool,
    /// Write `tracks-HHHH.bin.gz` and `alerts.tsv` to `record` for the grader.
    pub grade_files: bool,
    /// With `grade_files`, also write `open-alerts.tsv`: the open conflict alerts of every update
    /// (row w5-01, OA-DIS-020). Off by default; it changes nothing the run does.
    pub open_alerts: bool,
    /// Write `memory-series.tsv` to `record`: the process and every itemised structure once a
    /// minute of updates.
    pub memory_series: bool,
    /// How often the surveillance source reports, in milliseconds, as the run declares it: the
    /// conflict probe predicts from a track no older than the larger of 5 s and twice this
    /// (OA-REG-073). The default is live ADS-B at 1 s.
    pub source_interval_ms: i64,
    /// Updates in one hourly record line and one hourly track file; a test makes it small to
    /// reach the hour's writes in a short run.
    pub hour_updates: usize,
}

impl Default for WholeNasConfig {
    fn default() -> Self {
        Self {
            from_s: 0,
            to_s: None,
            size: FRAME_SIZE,
            progress: false,
            msaw_inputs: None,
            memory: false,
            keep_background_cache: false,
            frames: None,
            real: None,
            pace: false,
            record: None,
            commands: None,
            safety_digest: false,
            grade_files: false,
            open_alerts: false,
            memory_series: false,
            source_interval_ms: oa_regional_session::route::LIVE_ADSB_INTERVAL_MS,
            hour_updates: HOUR_UPDATES,
        }
    }
}

/// What the nets did, summed over the updates. Every count is of evaluations the net made, so a
/// net that does nothing shows a zero. A7.2: cold struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetCounts {
    /// Conflict alert: tracks it was given, and pairs it evaluated.
    pub ca_tracks: u64,
    pub ca_pairs: u64,
    /// Of the pairs in conflict, those of two aircraft on code 1200 with no plan, which raise no
    /// alert (OA-CA-078).
    pub ca_untracked_pairs: u64,
    /// Terrain warning: rows it evaluated, and rows at a point its terrain does not cover.
    pub msaw_evaluated: u64,
    pub msaw_no_coverage: u64,
    /// Conflict probe: cycles run, and over them the active flights, the flights probed and the
    /// pairs probed.
    pub probe_cycles: u64,
    pub probe_flights: u64,
    pub probe_probed: u64,
    pub probe_pairs: u64,
    /// Conflict probe alerts: pairs predicted in loss (each pair once, though it is on both
    /// flights' rows), every alert row on the aircraft list (a pair is two), those against an
    /// airspace volume, and those of pairs left not evaluated.
    pub probe_conflicts: u64,
    pub probe_alerts: u64,
    pub probe_airspace_alerts: u64,
    pub probe_not_evaluated: u64,
    /// Final monitor: pair evaluations (a pair on an update), the tracks handed to the pairs, and
    /// the alerts they raised.
    pub final_pair_updates: u64,
    pub final_tracks: u64,
    pub final_alerts: u64,
    /// Tracks in a pair's final corridor left out because their own report puts them on the
    /// ground (OA-CA-079), summed over the pair-updates.
    pub final_on_ground: u64,
    /// Conflict probe: flights left out of a cycle because their aircraft reports on the ground.
    pub probe_on_ground: u64,
    /// Route conformance: tracks left out for the same reason.
    pub route_on_ground: u64,
    /// Route conformance: track-updates of a flight put to the route check (not all are judged: a flight with no route is not), and tracks decided with no flight.
    pub route_judged: u64,
    pub route_unassociated: u64,
    /// Level bust: tracks holding an altitude-conformance memory.
    pub level_bust_tracks: u64,
    /// Level bust: track-updates left out because the aircraft reports on the ground (OA-CA-079),
    /// and the alerts raised over the run (set once, when the run ends).
    pub level_bust_on_ground: u64,
    pub level_bust_alerts: u64,
    /// Scope: updates on which the scope was drawn, and the tracks shown on them.
    pub scope_frames: u64,
    pub scope_displayed: u64,
}

impl NetCounts {
    /// The counts of one update.
    fn of_update(
        frame: &RegionalFrame,
        runtime: &RegionalRuntime,
        sample: &crate::scale_run::FrameSample,
    ) -> Self {
        let s = &frame.surveillance;
        let mut counts = Self {
            ca_tracks: s.ca_stats.tracks,
            ca_pairs: s.ca_stats.evaluated,
            ca_untracked_pairs: s.ca_stats.untracked_pairs,
            msaw_evaluated: sample.counters.msaw_evaluated,
            msaw_no_coverage: sample.counters.msaw_no_coverage,
            level_bust_tracks: regional_level_bust_tracks(runtime) as u64,
            level_bust_on_ground: u64::from(regional_level_bust_on_ground(runtime)),
            scope_frames: u64::from(s.raster_rendered),
            scope_displayed: u64::from(s.displayed),
            ..Self::default()
        };
        if let Some(probe) = &frame.conflict_probe {
            counts.probe_cycles = 1;
            counts.probe_flights = u64::from(probe.active_flights);
            counts.probe_probed = u64::from(probe.probed_flights);
            counts.probe_pairs = u64::from(probe.pairs_probed);
            counts.probe_on_ground = u64::from(probe.on_ground);
            for alert in probe.aircraft.iter().flat_map(|row| &row.alerts) {
                counts.probe_alerts += 1;
                match (&alert.target, alert.status) {
                    (ProbeTarget::Aircraft(_), AlertStatus::Predicted) => {
                        counts.probe_conflicts += 1
                    }
                    (ProbeTarget::Airspace { .. }, _) => counts.probe_airspace_alerts += 1,
                    (_, AlertStatus::NotEvaluated) => counts.probe_not_evaluated += 1,
                    _ => {}
                }
            }
            // A pair in loss is on both flights' rows.
            counts.probe_conflicts /= 2;
        }
        counts.final_pair_updates = frame.final_monitor.pairs.len() as u64;
        counts.final_tracks = frame
            .final_monitor
            .pairs
            .iter()
            .map(|pair| u64::from(pair.tracks))
            .sum();
        counts.final_on_ground = frame
            .final_monitor
            .pairs
            .iter()
            .map(|pair| u64::from(pair.on_ground))
            .sum();
        counts.final_alerts = frame.final_monitor.alerts.len() as u64;
        if let Some(work) = regional_route_conform_last(runtime) {
            counts.route_judged = u64::from(work.judged);
            counts.route_unassociated = u64::from(work.unassociated);
            counts.route_on_ground = u64::from(work.on_ground);
        }
        counts
    }

    fn add(&mut self, other: &Self) {
        let fields = [
            (&mut self.ca_tracks, other.ca_tracks),
            (&mut self.ca_pairs, other.ca_pairs),
            (&mut self.ca_untracked_pairs, other.ca_untracked_pairs),
            (&mut self.msaw_evaluated, other.msaw_evaluated),
            (&mut self.msaw_no_coverage, other.msaw_no_coverage),
            (&mut self.probe_cycles, other.probe_cycles),
            (&mut self.probe_flights, other.probe_flights),
            (&mut self.probe_probed, other.probe_probed),
            (&mut self.probe_pairs, other.probe_pairs),
            (&mut self.probe_conflicts, other.probe_conflicts),
            (&mut self.probe_alerts, other.probe_alerts),
            (&mut self.probe_airspace_alerts, other.probe_airspace_alerts),
            (&mut self.probe_not_evaluated, other.probe_not_evaluated),
            (&mut self.final_pair_updates, other.final_pair_updates),
            (&mut self.final_tracks, other.final_tracks),
            (&mut self.final_alerts, other.final_alerts),
            (&mut self.final_on_ground, other.final_on_ground),
            (&mut self.probe_on_ground, other.probe_on_ground),
            (&mut self.route_on_ground, other.route_on_ground),
            (&mut self.level_bust_on_ground, other.level_bust_on_ground),
            (&mut self.level_bust_alerts, other.level_bust_alerts),
            (&mut self.route_judged, other.route_judged),
            (&mut self.route_unassociated, other.route_unassociated),
            (&mut self.level_bust_tracks, other.level_bust_tracks),
            (&mut self.scope_frames, other.scope_frames),
            (&mut self.scope_displayed, other.scope_displayed),
        ];
        for (total, add) in fields {
            *total = total.saturating_add(add);
        }
    }
}

/// One one-second update. A7.2: cold struct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdateSample {
    pub second: u32,
    pub events: u32,
    pub tracks: u32,
    /// Nanoseconds from the end of the update before to the start of this one's step: reading and
    /// normalizing this second's reports.
    pub feed_ns: u64,
    /// Nanoseconds of the step.
    pub step_ns: u64,
    /// A paced run: nanoseconds the step began after its second was due; 0 when not paced.
    pub late_ns: u64,
    /// Nanoseconds of the step in each stage of [`crate::stage_clock::Stage`].
    pub stage_ns: [u64; STAGE_COUNT],
    /// Peak resident memory of the process so far, KiB.
    pub peak_rss_kib: u64,
}

impl UpdateSample {
    /// The whole update: the feed and the step.
    pub fn update_ns(&self) -> u64 {
        self.feed_ns.saturating_add(self.step_ns)
    }

    /// The step's nanoseconds that are in no stage.
    pub fn outside_stages_ns(&self) -> u64 {
        let inside = self
            .stage_ns
            .iter()
            .fold(0u64, |sum, ns| sum.saturating_add(*ns));
        self.step_ns.saturating_sub(inside)
    }
}

/// A finished run. A7.2: cold struct.
pub struct WholeNasRun {
    /// The newest updates, at most [`HOUR_UPDATES`]: the records of the hours before went to the
    /// hourly files as they were made. Every update is in `stats`.
    pub updates: Vec<UpdateSample>,
    /// Every update of the run, summarised in a fixed size.
    pub stats: UpdateSummary,
    pub nets: NetCounts,
    /// The conflict probe's airspace alerts, by status, volume and flight.
    pub airspace: crate::whole_nas_airspace::AirspaceAlerts,
    /// Nanoseconds from the last event the stream delivered to the end of the stream, which reads
    /// the rest of its input: charged to no update.
    pub tail_drain_ns: u64,
    /// The Mode C intruder alert's totals.
    pub mci: crate::mci_session::MciTotals,
    pub summary: Option<NormalizedStreamSummary>,
    /// The scope warnings of the run, by text, with the updates each was shown on.
    pub warnings: std::collections::BTreeMap<String, u64>,
    /// The per-structure memory table of the run (`--memory`), tab separated.
    pub memory_tsv: Option<String>,
    /// A SHA-256 chained over the digest of every frame drawn, in order.
    pub frames_sha256: [u8; 32],
    /// What the terrain warning decided over the run.
    pub msaw: MsawEvidence,
    /// What the terrain warning's floor lookups did over the run (a local run only).
    pub floors: Option<crate::msaw_bridge::floors::FloorStats>,
    /// The terrain tiles refused at setup, as `name (reason)`.
    pub refused_tiles: Vec<String>,
    pub size: (u32, u32),
    /// What the terrain warning's local manifest held, or `None` when it ran on the synthetic
    /// terrain.
    pub local_msaw: Option<LocalMsaw>,
    pub wall_s: f64,
    pub setup_s: f64,
    /// Peak resident memory of the process at the end, KiB.
    pub peak_rss_kib: u64,
    /// What `--frames-dir` saved; `None` when it was not given.
    pub frames: Option<FramesReport>,
    /// The run waited for each update's second (a one-times replay).
    pub paced: bool,
    /// The adaptation snapshot the run used, or `None` for the synthetic adaptation.
    pub snapshot: Option<PathBuf>,
    /// Parallel pairs the final monitor ran on when `snapshot` is set.
    pub real_pairs: usize,
    /// The commands of the run and their timing; `None` when none were delivered.
    pub commands: Option<CommandsRun>,
    /// The chain of the tracks and alerts of every frame (zero when not asked for).
    pub safety_sha256: [u8; 32],
    /// Compressed bytes of the hourly track files (0 when not written).
    pub track_bytes: u64,
    /// What the SFDPS plans of the run carried and joined; `None` when no SFDPS was given.
    pub plans: Option<crate::whole_nas_plans::PlanCounts>,
    /// What became of the NAS route texts and what the route conformance decided on them.
    pub route_text: crate::whole_nas_plans::RouteTextReport,
    /// The flight driver's accounting at the end of the run (row w5-03).
    pub flights: Option<oa_regional_session::flight::FlightDriverReport>,
    /// Controlling units of another centre's copy of a flight, which the run drops with the copy
    /// (OA-FLT-073): counted, not applied.
    pub other_copy_owner_changes: u64,
}

/// The holder of the rows of what a whole-NAS run keeps beside the runtime, in the memory series.
const RUN_HOLDER: &str = "run";

struct Stepper<'a> {
    config: &'a WholeNasConfig,
    /// Built at the first cutoff of the clip, which admits the manifest's weather.
    runtime: Option<RegionalRuntime>,
    local: Option<LocalMsaw>,
    setup_s: f64,
    /// The updates not yet written to the hourly record; without a record directory, the newest hour.
    updates: Vec<UpdateSample>,
    stats: UpdateSummary,
    nets: NetCounts,
    airspace: crate::whole_nas_airspace::AirspaceAlerts,
    previous_rows: u64,
    warnings: std::collections::BTreeMap<String, u64>,
    sampler: Option<MemorySampler>,
    frames_sha256: [u8; 32],
    frames: Option<FrameWriter>,
    msaw: MsawEvidence,
    first_receipt_ns: Option<i64>,
    pacer: Pacer,
    /// Parallel pairs the final monitor runs on in a real-adaptation run; 0 otherwise.
    real_pairs: usize,
    commands: Option<Commands>,
    /// Makes every write of the run's records, so the step makes none (row w2-67).
    writer: RecordWriter,
    recorder: Option<DayRecorder>,
    series: Option<Series>,
    safety: [u8; 32],
    /// Updates already written to the hourly record.
    hourly_written: usize,
    /// When the update before finished its bookkeeping: the feed's time is counted from here.
    mark: Instant,
    started: Instant,
    /// The events of the cutoff just stepped, emptied: the ticker takes the room back for the
    /// next cutoff's events, instead of growing a new list each second.
    spare_events: Vec<NormalizedEvent>,
}

impl Stepper<'_> {
    /// Hands the writer one line for stderr; `label` names it to the test stall point.
    fn say(
        writer: &mut RecordWriter,
        config: &WholeNasConfig,
        label: &'static str,
        line: String,
    ) -> Result<(), String> {
        let dir = config.record.clone();
        writer.send(move || {
            if let Some(dir) = dir {
                oa_regional_session::step_io::stall_point(&dir, label);
            }
            eprintln!("{line}");
            Ok(())
        })
    }

    /// Appends the memory sample of update `second` to `memory-series.tsv`: the runtime's tables
    /// and what this run holds beside it, each by name.
    fn write_series(&mut self, second: u32) -> Result<(), String> {
        let (Some(series), Some(runtime)) = (self.series.as_mut(), self.runtime.as_ref()) else {
            return Ok(());
        };
        let mut rows = Rows::default();
        crate::measure_access::runtime_memory_rows(runtime, &mut rows);
        rows.vec(
            RUN_HOLDER,
            "per-update records not yet written (Stepper.updates)",
            &self.updates,
        );
        let held = self.stats.bytes();
        rows.counted(
            RUN_HOLDER,
            "per-update histograms (Stepper.stats, fixed)",
            Bytes {
                reserved: held,
                used: held,
            },
        );
        let kinds = self.warnings.len() as u64;
        rows.counted(
            RUN_HOLDER,
            "scope warning kinds (Stepper.warnings, entries)",
            Bytes {
                reserved: kinds,
                used: kinds,
            },
        );
        if let Some(commands) = &self.commands {
            commands.memory_rows(&mut rows);
        }
        if let Some(recorder) = &self.recorder {
            recorder.memory_rows(&mut rows);
        }
        series.write(second, &rows, &mut self.writer)
    }

    /// Appends the record of every full hour of updates not yet written, and with `last` the
    /// rest: a line of `hourly.tsv`, and the rows of `updates.csv` and (paced) `margins.csv`.
    /// Each file starts with its header, written with its first rows. The updates written leave
    /// `self.updates`, so it holds less than an hour; without a record directory it keeps the
    /// newest hour and drops the older ones, which `stats` already has.
    fn write_hourly(&mut self, last: bool) -> Result<(), String> {
        let config = self.config;
        let Some(dir) = config.record.as_deref() else {
            if self.updates.len() > 2 * HOUR_UPDATES {
                self.updates.drain(..self.updates.len() - HOUR_UPDATES);
            }
            if let Some(commands) = self.commands.as_mut() {
                commands.keep_newest();
            }
            return Ok(());
        };
        let mut hourly = String::new();
        let mut taken = 0usize;
        while let Some(chunk) = self.updates.get(taken..) {
            let hour = config.hour_updates.max(1);
            let n = if chunk.len() >= hour {
                hour
            } else if last && !chunk.is_empty() {
                chunk.len()
            } else {
                break;
            };
            hourly.push_str(&hour_line(
                u32::try_from(self.hourly_written + taken).unwrap_or(u32::MAX),
                chunk.get(..n).unwrap_or(chunk),
            ));
            taken += n;
        }
        if hourly.is_empty() {
            return Ok(());
        }
        let fresh = self.hourly_written == 0;
        let rows = self.updates.get(..taken).unwrap_or(&[]);
        let mut files = vec![
            ("hourly.tsv", HOUR_HEADER, hourly),
            ("updates.csv", UPDATES_HEADER, updates_rows(rows)),
        ];
        if config.pace {
            files.push(("margins.csv", MARGINS_HEADER, margins_rows(rows)));
        }
        for (name, header, body) in files {
            let text = if fresh {
                format!("{header}{body}")
            } else {
                body
            };
            append_later(&mut self.writer, dir.join(name), text)?;
        }
        if let Some(commands) = self.commands.as_mut() {
            let rows = commands.new_rows();
            if !rows.is_empty() {
                append_later(&mut self.writer, dir.join("commands.csv"), rows)?;
            }
            commands.drop_written();
            let head = if fresh { LOG_HEADER } else { "" };
            let (path, disk) = (dir.join("input-log.tsv"), commands.disk());
            let first = self.hourly_written;
            // The writer lists the chunks and sizes the audit chain, as it writes the line.
            self.writer.send(move || {
                let (files, window) = disk.window();
                append_record(
                    &path,
                    &format!(
                        "{head}{first}\t{}\t{files}\t{window}\t{}\n",
                        disk.log_bytes(),
                        disk.audit_bytes()
                    ),
                )
            })?;
        }
        self.updates.drain(..taken);
        self.hourly_written += taken;
        Ok(())
    }

    /// Builds the runtime for a clip whose first cutoff is `first_ns`: setup, outside every update.
    fn build(&mut self, first_ns: i64) -> Result<(), String> {
        let before = Instant::now();
        let msaw = self
            .config
            .msaw_inputs
            .as_deref()
            .map(|manifest| (manifest, first_ns / (SECOND_NS / 1_000)));
        let (mut runtime, local, pairs) = whole_nas_runtime_with_pairs(
            self.config.size,
            msaw,
            self.config.keep_background_cache,
            self.config.real.as_ref(),
        )?;
        oa_regional_session::runtime::regional_set_source_interval_ms(
            &mut runtime,
            self.config.source_interval_ms,
        )?;
        if self.config.memory {
            let mut sampler = MemorySampler::new();
            sampler.stage("after the runtime is built");
            self.sampler = Some(sampler);
        }
        if let (true, Some(dir)) = (self.config.grade_files, self.config.record.as_deref()) {
            self.recorder = Some(DayRecorder::start_with(
                dir,
                u32::try_from(self.config.hour_updates).unwrap_or(u32::MAX),
                self.config.open_alerts,
            )?);
        }
        if let (true, Some(dir)) = (self.config.memory_series, self.config.record.as_deref()) {
            self.series = Some(Series::create(dir)?);
        }
        if let Some(config) = &self.config.commands {
            self.commands = Some(Commands::start(config, &mut runtime, self.config.size)?);
        }
        self.airspace
            .note_limits(&oa_regional_session::runtime::regional_sua_altitude_notes(
                &runtime,
            ));
        self.runtime = Some(runtime);
        self.local = local;
        self.real_pairs = pairs;
        self.setup_s = before.elapsed().as_secs_f64();
        self.mark = Instant::now();
        Ok(())
    }

    fn step(
        &mut self,
        receipt_ns: i64,
        events: Vec<NormalizedEvent>,
        route_text: crate::input::RouteTexts,
    ) -> Result<(), String> {
        let first = *self.first_receipt_ns.get_or_insert(receipt_ns);
        if self.runtime.is_none() {
            self.build(first)?;
        }
        let Some(runtime) = self.runtime.as_mut() else {
            return Err("the whole-NAS runtime was not built".to_string());
        };
        let second = (receipt_ns - first) / SECOND_NS;
        if self.config.to_s.is_some_and(|to| second >= to) {
            return Err(crate::scale_clip::STOP.to_string());
        }
        if second < self.config.from_s {
            return Ok(());
        }
        let batch = ReceiptBatch {
            receipt_ns,
            source_clock_regressions: 0,
            events,
            route_text,
        };
        let index = u32::try_from(second - self.config.from_s).unwrap_or(u32::MAX);
        let feed_ns = u64::try_from(self.mark.elapsed().as_nanos()).unwrap_or(u64::MAX);
        // The commands due before this second's cutoff are delivered in the time left before it.
        if let (Some(commands), Some(zero)) = (self.commands.as_mut(), self.pacer.zero()) {
            commands.zero(zero);
            let due = zero + std::time::Duration::from_secs(u64::from(index));
            commands.run_due(runtime, due)?;
        }
        // A paced run waits here, after the feed's time is read and before the step's clock starts.
        let late_ns = if self.config.pace {
            self.pacer.wait(index)
        } else {
            0
        };
        let stepped = match self.commands.as_mut() {
            Some(commands) => measure_step_with(
                runtime,
                &batch,
                index,
                &mut self.previous_rows,
                |runtime, batch| commands.step(runtime, batch, index),
            ),
            None => measure_step(runtime, &batch, index, &mut self.previous_rows),
        };
        let (sample, frame) = stepped.map_err(|text| format!("second {second}: {text}"))?;
        if self.config.safety_digest || self.commands.is_some() {
            self.safety = chain_safety(&self.safety, &frame);
        }
        self.frames_sha256 = chain_frame(&self.frames_sha256, &frame.surveillance.frame_sha256);
        if let Some(cycle) = &frame.surveillance.msaw {
            self.msaw.add(cycle);
        }
        if let Some(sampler) = self.sampler.as_mut() {
            sampler.sample(runtime, &frame);
        }
        self.nets
            .add(&NetCounts::of_update(&frame, runtime, &sample));
        if let Some(probe) = &frame.conflict_probe {
            self.airspace.note(probe);
        }
        for text in &frame.surveillance.warnings {
            let key: String = text.chars().take(WARNING_KEY_CHARS).collect();
            if self.warnings.len() < MAX_WARNING_KINDS || self.warnings.contains_key(&key) {
                *self.warnings.entry(key).or_insert(0) += 1;
            }
        }
        let update = UpdateSample {
            second: index,
            events: sample.events,
            tracks: sample.tracks,
            feed_ns,
            step_ns: sample.step_ns,
            late_ns,
            stage_ns: sample.stage_ns,
            peak_rss_kib: sample.peak_rss_kib,
        };
        // A paced update past its deadline is said at once, not only in the hourly record.
        if self.config.pace && sample_margin_ns(&update) < 0 {
            let line = format!(
                "MISSED DEADLINE second {second} late {} ms step {} ms",
                ms(update.late_ns),
                ms(update.step_ns)
            );
            Self::say(&mut self.writer, self.config, "stderr-missed", line)?;
        }
        if self.config.progress && index % 10 == 0 {
            let line = format!(
                "second {second} wall {:.0} s tracks {} events {} update {} ms rss {} MiB",
                self.started.elapsed().as_secs_f64(),
                update.tracks,
                update.events,
                ms(update.update_ns()),
                update.peak_rss_kib / 1024
            );
            Self::say(&mut self.writer, self.config, "stderr-progress", line)?;
        }
        self.stats.add(&update);
        self.updates.push(update);
        if let Some(recorder) = self.recorder.as_mut() {
            recorder.update(index, &frame, &mut self.writer)?;
        }
        // After the update is measured, and before the next feed's clock starts.
        if let Some(writer) = self.frames.as_mut() {
            let row = FrameRow {
                update: index,
                receipt_ns,
                time_ns: frame.surveillance.time_ns,
                live_tracks: update.tracks,
                ca_open: &frame.surveillance.ca_open,
            };
            writer.after_update(runtime, self.stats.count(), &row, &mut self.writer)?;
        }
        crate::runtime::regional_reclaim(runtime, frame);
        if Series::due(index) {
            self.write_series(index)?;
        }
        self.write_hourly(false)?;
        self.spare_events = batch.events;
        self.spare_events.clear();
        self.mark = Instant::now();
        Ok(())
    }
}

/// What the terrain warning decided, cycle by cycle: a digest chained over every cycle's report,
/// open and closed alerts, skipped tracks and counts, and the totals of the counts. Nothing of it
/// is a time, and nothing of it depends on which tiles were read when, so two builds that decide
/// the same give the same digest. A7.2: cold struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MsawEvidence {
    pub sha256: [u8; 32],
    pub cycles: u64,
    pub evaluated: u64,
    pub no_coverage: u64,
    pub violations: u64,
    pub opened: u64,
    pub closed: u64,
}

impl MsawEvidence {
    fn add(&mut self, cycle: &crate::msaw_bridge::RegionalMsawFrame) {
        let text = format!(
            "{}|{:?}|{:?}|{}|{}|{}|{}|{:?}|{:?}|{:?}|{}|{}|{}|{}|{:?}|{}",
            cycle.time_ns,
            cycle.report,
            cycle.stats,
            cycle.open_table_refused,
            cycle.open_table_refused_caution,
            cycle.open_table_refused_warning,
            cycle.submitted_rows,
            cycle.open,
            cycle.closed,
            cycle.skipped,
            cycle.planned_points,
            cycle.completed_floor_samples,
            cycle.chart_absent,
            cycle.failure,
            cycle.failure_kind,
            cycle.evaluation_attempted
        );
        self.sha256 = chain_frame(&self.sha256, &oa_sha256::sha256(text.as_bytes()));
        self.cycles += 1;
        self.closed += cycle.closed.len() as u64;
        if let Some(stats) = &cycle.stats {
            self.evaluated += stats.evaluated;
            self.no_coverage += stats.no_coverage;
            self.violations += stats.violations;
            self.opened += stats.opened;
        }
    }
}

/// The chain of frame digests after one more frame: SHA-256 of the chain so far (32 zero bytes
/// before the first frame) followed by that frame's digest.
const LOG_HEADER: &str =
    "first_update\tcompressed_bytes_total\twindow_files\twindow_bytes\taudit_chain_bytes\n";

fn chain_frame(chain: &[u8; 32], frame: &[u8; 32]) -> [u8; 32] {
    let mut joined = chain.to_vec();
    joined.extend_from_slice(frame);
    oa_sha256::sha256(&joined)
}

/// Runs the feed through the whole-NAS runtime. `feed` hands every normalized event, in receipt
/// order, to the closure it is given, and returns the normalizer's summary when it has one; an
/// `Err` holding [`crate::scale_clip::STOP`] ends the run early without failing it.
pub fn run_whole_nas_events(
    config: &WholeNasConfig,
    feed: impl FnOnce(
        &mut dyn FnMut(NormalizedEvent) -> Result<(), String>,
    ) -> Result<Option<NormalizedStreamSummary>, String>,
) -> Result<WholeNasRun, String> {
    run_whole_nas_events_with_text(config, |sink| {
        feed(&mut |event| sink(event, &crate::input::RouteTexts::new()))
    })
}

/// [`run_whole_nas_events`] for a feed whose events may carry route text: the sink takes the text
/// the event's reference names beside the event.
pub fn run_whole_nas_events_with_text(
    config: &WholeNasConfig,
    feed: impl FnOnce(
        &mut dyn FnMut(NormalizedEvent, &crate::input::RouteTexts) -> Result<(), String>,
    ) -> Result<Option<NormalizedStreamSummary>, String>,
) -> Result<WholeNasRun, String> {
    run_whole_nas_events_marked(config, |sink, _input_end| feed(sink))
}

/// [`run_whole_nas_events_with_text`] for a feed that says when it has read the end of its input
/// (`input_end`, called once, before the events it still holds are given to the sink). The ticker
/// holds the newest seconds until the stream ends, so the updates they make come after that read:
/// the read is its own figure and is in no update's feed time.
pub fn run_whole_nas_events_marked(
    config: &WholeNasConfig,
    feed: impl FnOnce(
        &mut dyn FnMut(NormalizedEvent, &crate::input::RouteTexts) -> Result<(), String>,
        &dyn Fn(),
    ) -> Result<Option<NormalizedStreamSummary>, String>,
) -> Result<WholeNasRun, String> {
    let started = Instant::now();
    let was_on = stage_clock::is_enabled();
    stage_clock::set_enabled(true);
    let mut stepper = Stepper {
        config,
        runtime: None,
        local: None,
        setup_s: 0.0,
        updates: Vec::new(),
        stats: UpdateSummary::new(),
        nets: NetCounts::default(),
        airspace: crate::whole_nas_airspace::AirspaceAlerts::default(),
        previous_rows: 0,
        warnings: std::collections::BTreeMap::new(),
        sampler: None,
        frames_sha256: [0; 32],
        frames: config.frames.as_ref().map(FrameWriter::new),
        msaw: MsawEvidence::default(),
        first_receipt_ns: None,
        pacer: Pacer::default(),
        real_pairs: 0,
        commands: None,
        writer: RecordWriter::start()?,
        recorder: None,
        series: None,
        safety: [0; 32],
        hourly_written: 0,
        mark: Instant::now(),
        started,
        spare_events: Vec::new(),
    };
    let mut ticker = Ticker::default();
    // When the last event reached the ticker and when the input was read to its end: the time
    // between is the read of the rest of the input (the whole file's bytes are summed and
    // checked), not the feed of any update.
    let last_event = std::cell::Cell::new(Instant::now());
    let input_ended: std::cell::Cell<Option<Instant>> = std::cell::Cell::new(None);
    let tail_drain_ns = std::cell::Cell::new(0_u64);
    let restart_feed_clock = |stepper: &mut Stepper| {
        if let Some(ended) = input_ended.take() {
            let drain = ended.saturating_duration_since(last_event.get());
            tail_drain_ns.set(u64::try_from(drain.as_nanos()).unwrap_or(u64::MAX));
            stepper.mark = ended;
        }
    };
    let fed = feed(
        &mut |event, texts| {
            restart_feed_clock(&mut stepper);
            let stepped = ticker.push_with_text(event, texts, &mut |ns, events, route_text| {
                stepper.step(ns, events, route_text)
            });
            ticker.recycle(std::mem::take(&mut stepper.spare_events));
            last_event.set(Instant::now());
            stepped
        },
        &|| input_ended.set(Some(Instant::now())),
    );
    restart_feed_clock(&mut stepper);
    let tail_drain_ns = tail_drain_ns.get();
    let fed = match fed {
        Ok(summary) => Ok((summary, true)),
        Err(text) if text.contains(crate::scale_clip::STOP) => Ok((None, false)),
        Err(text) => Err(text),
    };
    let finished = match fed {
        Ok((summary, true)) => ticker
            .finish(&mut |ns, events, route_text| stepper.step(ns, events, route_text))
            .or_else(|text| {
                if text.contains(crate::scale_clip::STOP) {
                    Ok(())
                } else {
                    Err(text)
                }
            })
            .map(|()| summary),
        Ok((summary, false)) => Ok(summary),
        Err(text) => Err(text),
    };
    stage_clock::set_enabled(was_on);
    let summary = finished?;
    // The commands still recording at the end of the feed are waited for and shown.
    if let (Some(commands), Some(runtime)) = (stepper.commands.as_mut(), stepper.runtime.as_mut()) {
        commands.show_recorded(runtime, None)?;
    }
    stepper.write_hourly(true)?;
    // A feed with no report still builds the runtime, so that a manifest that cannot be read fails.
    if stepper.runtime.is_none() {
        stepper.build(0)?;
    }
    let Some(runtime) = stepper.runtime.as_ref() else {
        return Err("the whole-NAS runtime was not built".to_string());
    };
    // Read before the memory probe, which clones the runtime and would add its copy.
    let peak_rss_kib = peak_rss_kib();
    // Every record the run handed to its writer is on disk, or the run fails with why, before
    // anything reads them.
    let track_bytes = match stepper.recorder.take() {
        Some(recorder) => recorder.finish_run(&mut stepper.writer, runtime)?,
        None => 0,
    };
    stepper.writer.drain()?;
    let memory_tsv = match stepper.sampler.take() {
        Some(mut sampler) => {
            sampler.clone_probe(runtime)?;
            let mut table = sampler.finish().to_tsv();
            table.push_str(&largest_mappings(24));
            Some(table)
        }
        None => None,
    };
    let mci = regional_mci_totals(runtime).cloned().unwrap_or_default();
    stepper.nets.level_bust_alerts = regional_level_bust_alerts_raised(runtime);
    let frames = stepper.frames.take().map(FrameWriter::finish).transpose()?;
    Ok(WholeNasRun {
        updates: stepper.updates,
        stats: stepper.stats,
        nets: stepper.nets,
        airspace: stepper.airspace,
        tail_drain_ns,
        mci,
        summary,
        warnings: stepper.warnings,
        memory_tsv,
        frames_sha256: stepper.frames_sha256,
        msaw: stepper.msaw,
        floors: regional_msaw_floor_stats(runtime),
        refused_tiles: regional_msaw_refused_tiles(runtime),
        size: config.size,
        local_msaw: stepper.local.take(),
        wall_s: started.elapsed().as_secs_f64(),
        setup_s: stepper.setup_s,
        peak_rss_kib,
        frames,
        paced: config.pace,
        snapshot: config.real.as_ref().map(|real| real.snapshot.clone()),
        real_pairs: stepper.real_pairs,
        commands: stepper
            .commands
            .take()
            .map(|commands| commands.finish(runtime)),
        safety_sha256: stepper.safety,
        track_bytes,
        plans: None,
        other_copy_owner_changes: 0,
        flights: Some(oa_regional_session::runtime::regional_flight_report(
            runtime,
        )),
        route_text: crate::whole_nas_plans::RouteTextReport {
            counts: runtime.nas_route_counts().clone(),
            conform: regional_route_conform_totals(runtime).unwrap_or_default(),
            vector_routes: runtime.route_vector_segments(),
            raised: oa_regional_session::runtime::regional_route_conform_raised(runtime),
            association: oa_regional_session::runtime::regional_association_tally(runtime)?,
            texts: runtime.nas_route_texts().cloned().unwrap_or_default(),
        },
    })
}

/// The flight driver's accounting as report lines: the counts the driver keeps for the events it
/// was given, and every operation and reason the flight table refused at least once.
fn flight_driver_lines(
    run: &WholeNasRun,
    f: &oa_regional_session::flight::FlightDriverReport,
) -> String {
    let a = &f.adapter;
    let mut out = format!(
        "flight driver: events seen {}, flight events {}, operations {}, applied {}, unchanged {}, flights held {}\n  refused by the adapter {} (owner change needs a take {}, accepting unit not the offered one {}, taking unit {}, failing unit {}, offer with no owner {}), feed owner changes applied {}, altitude forms not carried {}, invalid timestamps {}, source mismatch {}, event order {}, timestamp precision {}\n",
        a.events_seen, a.flight_events, f.operations, f.applied, f.unchanged, f.flights,
        a.adapter_refusals, a.owner_change_requires_take, a.accepting_unit_mismatches,
        a.taking_unit_mismatches, a.failing_unit_mismatches, a.offers_without_owner,
        a.feed_owner_changes,
        a.altitude_forms_not_carried,
        a.invalid_timestamps, a.source_mismatch_refusals, a.event_order_refusals,
        a.timestamp_precision_refusals
    );
    let mut parts = Vec::new();
    for (i, n) in f.refused_by_operation_reason.iter().enumerate() {
        if *n > 0 {
            let op = oa_flight::OP_NAMES
                .get(i / oa_flight::R_COUNT)
                .copied()
                .unwrap_or("?");
            let why = oa_flight::R_NAMES
                .get(i % oa_flight::R_COUNT)
                .copied()
                .unwrap_or("?");
            parts.push(format!("{op}: {why} {n}"));
        }
    }
    out.push_str(&format!("  refused by the table: {}\n", parts.join("; ")));
    out.push_str(&format!(
        "  controlling units of other centres' copies of a flight, counted and not applied: {}\n",
        run.other_copy_owner_changes
    ));
    out
}

/// [`run_whole_nas_events`] over a clip file read through the importer's normalizer.
pub fn run_whole_nas_file(config: &WholeNasConfig, clip: &Path) -> Result<WholeNasRun, String> {
    run_whole_nas_file_with_plans(config, clip, &[], None)
}

/// The centre code SFDPS gives the flights of Jacksonville Center, and of Chicago Center for a
/// synthetic run, whose runtime is ZAU1.
const FLIGHT_CENTRE_ZJX: [u8; 4] = *b"ZJX\0";
const FLIGHT_CENTRE_ZAU: [u8; 4] = *b"ZAU\0";

/// Whether an event goes on to the runtime: a flight event of the centre `flight_centre` is kept
/// and given the runtime's code `centre`; a flight event of another centre is dropped (SFDPS
/// carries every centre's copy of a flight); a feed-state row, which is about the whole feed, and
/// every other event pass unchanged.
fn keep_own_flight(event: &mut NormalizedEvent, flight_centre: [u8; 4], centre: [u8; 4]) -> bool {
    // A filed route text is the flight's own, of the Route source: kept and recoded with it.
    let flight_item = event.source == crate::input::SourceKind::Flight
        || matches!(event.kind, crate::input::EventKind::FiledRoute { .. });
    if !flight_item || matches!(event.kind, crate::input::EventKind::FeedState { .. }) {
        return true;
    }
    if event.centre == flight_centre {
        event.centre = centre;
        return true;
    }
    false
}

/// [`run_whole_nas_file`] with recorded SFDPS files streamed beside the clip (OA-RPL-002), so the
/// runtime has flight plans to join to the tracks (OA-REG-002). Only the flights of the run's own
/// centre are kept, recoded to the runtime's code; a feed-state row passes unchanged. With no
/// file the run is the one without plans and `plans` is `None`.
pub fn run_whole_nas_file_with_plans(
    config: &WholeNasConfig,
    clip: &Path,
    sfdps: &[PathBuf],
    receive_window_s: Option<(i64, i64)>,
) -> Result<WholeNasRun, String> {
    run_whole_nas_days_with_plans(config, &[clip.to_path_buf()], sfdps, receive_window_s)
}

/// [`run_whole_nas_file_with_plans`] over the clips of consecutive days read as one session: one
/// runtime, one clock, one input log and audit chain from the first day to the last. Days that
/// are not consecutive are refused by name before anything is read (see
/// [`crate::whole_nas_days::check_consecutive`]).
pub fn run_whole_nas_days_with_plans(
    config: &WholeNasConfig,
    clips: &[PathBuf],
    sfdps: &[PathBuf],
    receive_window_s: Option<(i64, i64)>,
) -> Result<WholeNasRun, String> {
    crate::whole_nas_days::check_consecutive(clips)?;
    // The importer's whole-day cap (10 million normalized events) is for a day; an hour of SFDPS
    // is read as a window, which needs the clip too and skips every frame outside it.
    let window_ns =
        receive_window_s.map(|(a, b)| (a.saturating_mul(SECOND_NS), b.saturating_mul(SECOND_NS)));
    let mut inputs: Vec<StreamInput> = clips
        .iter()
        .map(|clip| StreamInput {
            source: RecordingSource::Adsb,
            path: clip.clone(),
        })
        .collect();
    inputs.extend(sfdps.iter().map(|path| StreamInput {
        source: RecordingSource::Sfdps,
        path: path.clone(),
    }));
    let (centre, flight_centre) = if config.real.is_some() {
        (REAL_CENTRE, FLIGHT_CENTRE_ZJX)
    } else {
        (CENTRE, FLIGHT_CENTRE_ZAU)
    };
    let tally = std::cell::RefCell::new(crate::whole_nas_plans::PlanTally::default());
    let other_owner = std::cell::Cell::new(0u64);
    let mut run = run_whole_nas_events_marked(config, |sink, input_end| {
        let days = u64::try_from(clips.len()).unwrap_or(u64::MAX);
        stream_normalized_events_days_marked(
            &inputs,
            window_ns,
            centre,
            days,
            |mut event, _provenance, texts| {
                let owner_change = matches!(
                    event.kind,
                    crate::input::EventKind::Flight(
                        crate::input::FlightOperation::SetOwnerFromFeed { .. }
                    )
                );
                if !keep_own_flight(&mut event, flight_centre, centre) {
                    if owner_change {
                        other_owner.set(other_owner.get().saturating_add(1));
                    }
                    return Ok(());
                }
                if !sfdps.is_empty() {
                    tally.borrow_mut().note(&event);
                }
                sink(event, texts)
            },
            input_end,
        )
        .map(Some)
    })?;
    if !sfdps.is_empty() {
        run.plans = Some(tally.into_inner().counts());
    }
    run.other_copy_owner_changes = other_owner.get();
    Ok(run)
}

/// Nanoseconds as milliseconds with two decimals, rounded half up.
pub fn ms(ns: u64) -> String {
    let hundredths = ns.saturating_add(5_000) / 10_000;
    format!("{}.{:02}", hundredths / 100, hundredths % 100)
}

/// The nearest-rank `p` of `values`, `0` for none.
fn rank(values: &[u64], p: u32) -> u64 {
    let mut sorted = values.to_vec();
    percentile(&mut sorted, p)
}

/// The percentiles of one column of the run: p50, p95, p99 and the maximum, nanoseconds.
pub fn spread(values: &[u64]) -> [u64; 4] {
    [
        rank(values, 50),
        rank(values, 95),
        rank(values, 99),
        values.iter().copied().max().unwrap_or(0),
    ]
}

/// One row of the nets table.
// A7.2: cold struct.
pub struct NetRow {
    pub name: &'static str,
    /// What the net ran on in this run.
    pub adaptation: String,
    /// What the gate counts as the net's evaluations.
    pub evaluations: u64,
    /// What the evaluations are, and the rest of what the net did.
    pub detail: String,
    /// Whether the gate fails the run when `evaluations` is zero.
    pub gated: bool,
    /// What the run could not do for the net.
    pub missing: String,
}

/// `part` of `whole` as a percentage with two decimals, rounded half up ("n/a" for no whole).
fn percent(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "n/a".to_string();
    }
    let hundredths = (u128::from(part) * 10_000 + u128::from(whole) / 2) / u128::from(whole);
    format!("{}.{:02}%", hundredths / 100, hundredths % 100)
}

/// What a net could not do for want of plans: `text` when the run read none, else nothing (the
/// plans it was given are in the plan lines of the report).
fn no_plans(run: &WholeNasRun, text: &str) -> String {
    match &run.plans {
        Some(plans) if plans.plans_read > 0 => String::new(),
        _ => text.to_string(),
    }
}

/// The nets of a run, one row each.
pub fn net_rows(run: &WholeNasRun) -> Vec<NetRow> {
    let n = &run.nets;
    let checked = n.msaw_evaluated.saturating_sub(n.msaw_no_coverage);
    let mci_seen = run.mci.controlled.total() + run.mci.untracked.total();
    vec![
        NetRow {
            name: "conflict alert",
            adaptation: "built-in development settings, no facility preset".to_string(),
            evaluations: n.ca_tracks,
            detail: format!(
                "track-updates given {}, pairs evaluated {}, pair-cycles in conflict left out as untracked (both on code 1200, no plan) {}",
                n.ca_tracks, n.ca_pairs, n.ca_untracked_pairs
            ),
            gated: true,
            missing: "no facility preset (separation volumes of a facility)".to_string(),
        },
        NetRow {
            name: "terrain warning (MSAW)",
            adaptation: match &run.local_msaw {
                Some(held) => held.adaptation(),
                None if run.snapshot.is_some() => "synthetic: flat 500 ft terrain over 40-42 N 88-86 W (not over this area), one pressure station".to_string(),
                None => "synthetic: flat 500 ft terrain over 40-42 N 88-86 W, one pressure station"
                    .to_string(),
            },
            // Rows at a point the terrain does not cover are counted as evaluated and checked
            // against nothing, so only the rest are the net's evaluations.
            evaluations: checked,
            detail: format!(
                "rows given {}, rows at a point the terrain does not cover {}, rows checked against terrain {} ({})",
                n.msaw_evaluated,
                n.msaw_no_coverage,
                checked,
                percent(checked, n.msaw_evaluated)
            ),
            gated: true,
            missing: match &run.local_msaw {
                Some(held) => held.missing(),
                None => "no airport areas (need CIFP), no minimum-altitude chart (MVA), terrain only over the box, no obstacles".to_string(),
            },
        },
        NetRow {
            name: "conflict probe",
            adaptation: "built-in development separation (5 NM, 1,000 ft), the special-use volumes of the snapshot (schedules as it gives them, unknown ones probed as active)".to_string(),
            evaluations: n.probe_cycles,
            detail: format!(
                "cycles run {}, active flights {}, flights probed {}, pairs probed {}, conflicts (pairs predicted in loss) {}, alerts {} (airspace {}, pairs not evaluated {}), flights left out on the ground {}",
                n.probe_cycles, n.probe_flights, n.probe_probed, n.probe_pairs,
                n.probe_conflicts, n.probe_alerts, n.probe_airspace_alerts, n.probe_not_evaluated,
                n.probe_on_ground
            ),
            gated: true,
            missing: no_plans(run, "no flight plans, so no flight is probed and no pair is evaluated"),
        },
        NetRow {
            name: "final approach monitor",
            adaptation: if run.snapshot.is_some() {
                format!(
                    "the snapshot's own landing thresholds: {} parallel pair(s) the monitor accepted",
                    run.real_pairs
                )
            } else {
                "synthetic: 8 pairs on 4 fictional airports under busy approach areas".to_string()
            },
            evaluations: n.final_tracks,
            detail: format!(
                "pair-updates {}, tracks on a final segment {}, alerts {}, tracks left out on the ground {}",
                n.final_pair_updates, n.final_tracks, n.final_alerts, n.final_on_ground
            ),
            gated: true,
            missing: if run.snapshot.is_some() {
                "pair values (no-transgression width, look-ahead, separation) are ours, not FAA values; pairs the monitor refused, and airports with no L/R pair, are not monitored".to_string()
            } else {
                "no real runway adaptation: no airport is monitored at its real runways".to_string()
            },
        },
        NetRow {
            name: "Mode C intruder alert",
            adaptation: "made-up limits (60 s, 1,000 ft base, 5,000 m, 1,000 ft)".to_string(),
            evaluations: mci_seen,
            detail: format!(
                "target-updates judged or counted {} (controlled {}, untracked {}), pairs formed {}, alerts (episodes) {}, controlled and untracked target-updates left out on the ground {} and {}",
                mci_seen,
                run.mci.controlled.total(),
                run.mci.untracked.total(),
                run.mci.pairs_formed,
                run.mci.episodes,
                run.mci.on_ground().0,
                run.mci.on_ground().1
            ),
            gated: true,
            missing: no_plans(run, "no flight plans, so no track is controlled and no pair is formed"),
        },
        NetRow {
            name: "route conformance",
            adaptation: "made-up limits (5 km, 3 updates to raise, 3 to end, 256 flights an update)".to_string(),
            evaluations: n.route_judged.saturating_add(n.route_unassociated),
            detail: format!(
                "track-updates of a flight put to the route check {} (one whose flight holds no route is not judged), tracks with no flight {}, tracks left out on the ground {}",
                n.route_judged, n.route_unassociated, n.route_on_ground
            ),
            gated: true,
            missing: match &run.plans {
                // Plans were read and none carried a route into the runtime: the check ran on
                // nothing, whatever it counted.
                Some(plans) if plans.plans_read > 0 && plans.route_events == 0 => {
                    "no flight holds a route: the feed carried no filed route text".to_string()
                }
                _ => no_plans(run, "no flight plans, so no route to judge a track against"),
            },
        },
        NetRow {
            name: "level bust",
            adaptation: "built-in rule".to_string(),
            evaluations: n.level_bust_tracks,
            detail: format!(
                "track-updates held to an altitude {}, alerts raised {}, track-updates left out on the ground {}",
                n.level_bust_tracks, n.level_bust_alerts, n.level_bust_on_ground
            ),
            gated: false,
            missing: no_plans(run, "no flight plans, so no assigned altitude: it cannot look at any track"),
        },
        NetRow {
            name: "scope drawn",
            adaptation: if run.snapshot.is_some() {
                "Jacksonville Center view, 330 NM range".to_string()
            } else {
                "synthetic continental view, 1,600 NM range".to_string()
            },
            evaluations: n.scope_frames,
            detail: format!(
                "updates drawn {}, tracks shown {} in all",
                n.scope_frames, n.scope_displayed
            ),
            gated: true,
            missing: "".to_string(),
        },
    ]
}

/// The limits the gate holds a run to.
// A7.2: cold struct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub p99_ns: u64,
    pub max_ns: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            p99_ns: P99_LIMIT_NS,
            max_ns: MAX_LIMIT_NS,
        }
    }
}

/// What the run fails on: one line each, none when it passes.
pub fn failures(run: &WholeNasRun, limits: &Limits) -> Vec<String> {
    let mut out = Vec::new();
    if run.stats.count() == 0 {
        out.push("no update was run".to_string());
        return out;
    }
    let [_, _, p99, max] = run.stats.update().spread();
    if p99 > limits.p99_ns {
        out.push(format!(
            "p99 of the update is {} ms, over the {} ms limit",
            ms(p99),
            ms(limits.p99_ns)
        ));
    }
    if max > limits.max_ns {
        out.push(format!(
            "an update took {} ms, over the {} ms limit",
            ms(max),
            ms(limits.max_ns)
        ));
    }
    for row in net_rows(run) {
        if row.gated && row.evaluations == 0 {
            out.push(format!("{} made no evaluations", row.name));
        }
    }
    if run.paced {
        let missed = run.stats.missed();
        if missed > 0 {
            out.push(format!(
                "{missed} update(s) missed their deadline at one-times pace"
            ));
        }
    }
    if let Some(f) = run.floors.filter(|f| f.tiles_needed_refused > 0) {
        out.push(format!(
            "{} terrain tile(s) the adapted areas reach were refused",
            f.tiles_needed_refused
        ));
    }
    if run.nets.scope_frames != run.stats.count() {
        out.push(format!(
            "the scope was drawn on {} of {} updates",
            run.nets.scope_frames,
            run.stats.count()
        ));
    }
    out
}

/// The refused tiles named, up to eight, then how many more; `none` for an empty list.
fn refused_list(names: &[String]) -> String {
    const SHOWN: usize = 8;
    if names.is_empty() {
        return "none".to_string();
    }
    let mut out = names
        .iter()
        .take(SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > SHOWN {
        out.push_str(&format!(", +{} more", names.len() - SHOWN));
    }
    out
}

/// The report lines of a one-times or real-adaptation run; none for a plain run.
fn paced_lines(run: &WholeNasRun) -> String {
    let mut out = String::new();
    if run.paced {
        out.push_str(&run.stats.paced_lines());
    }
    if let Some(commands) = &run.commands {
        out.push_str(&crate::whole_nas_commands::report_lines(commands));
    }
    if run.safety_sha256 != [0; 32] {
        out.push_str(&format!("safety digest\t{}\n", hex(&run.safety_sha256)));
    }
    if let Some(snapshot) = &run.snapshot {
        out.push_str(&format!(
            "adaptation snapshot: {} (the real area; the parallel pairs come from its thresholds, with development pair values)\n",
            snapshot.display()
        ));
    }
    out
}

/// The report of a run: header, the time table, the nets table, the memory and the verdict.
pub fn report(run: &WholeNasRun, limits: &Limits) -> String {
    let stats = &run.stats;
    let mut out = format!(
        "== whole NAS: recorded clip, every net that runs without flight plans, scope drawn {}x{} over {} ==\n\
         updates {}, reports {}, live tracks p50 {} max {}, setup {:.1} s, wall {:.1} s\n",
        run.size.0,
        run.size.1,
        if run.snapshot.is_some() {
            "the adapted area"
        } else {
            "the continental US"
        },
        stats.count(),
        stats.events(),
        stats.tracks_percentile(50),
        stats.tracks_max(),
        run.setup_s,
        run.wall_s
    );
    out.push_str(
        "# time of one update in milliseconds (update is the feed, reading and normalizing the second's reports, plus the step)\nstage\tp50_ms\tp95_ms\tp99_ms\tmax_ms\n",
    );
    let mut row = |name: &str, hist: &crate::update_summary::Hist| {
        let [p50, p95, p99, max] = hist.spread();
        out.push_str(&format!(
            "{name}\t{}\t{}\t{}\t{}\n",
            ms(p50),
            ms(p95),
            ms(p99),
            ms(max)
        ));
    };
    row("update, whole", stats.update());
    row("feed", stats.feed());
    row("step", stats.step());
    for (at, name) in STAGE_NAMES.iter().enumerate() {
        if let Some(hist) = stats.stage(at).filter(|h| h.max() != 0) {
            row(&format!("  {name}"), hist);
        }
    }
    row("  step, not in any stage", stats.outside());
    out.push_str(&paced_lines(run));
    out.push_str("# nets: what each evaluated over the run, and what it ran on\nnet\tevaluations\tgated\tran on\tdetail\tnot possible in this run\n");
    for net in net_rows(run) {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            net.name,
            net.evaluations,
            if net.gated { "yes" } else { "no" },
            net.adaptation,
            net.detail,
            if net.missing.is_empty() {
                "-"
            } else {
                &net.missing
            }
        ));
    }
    out.push_str(&format!(
        "frames: SHA-256 chained over the digest of every frame drawn, {}\n",
        hex(&run.frames_sha256)
    ));
    if let Some(f) = &run.frames {
        out.push_str(&format!(
            "frame files: {} written to {}, one every {} updates; time spent writing them {:.3} s, outside every update time above\n",
            f.written,
            f.dir.display(),
            f.every,
            f.write_ns as f64 / 1.0e9
        ));
    }
    out.push_str(&format!(
        "terrain warning decisions: SHA-256 chained over every cycle's report, alerts, skips and counts, {}; cycles {}, tracks evaluated {}, with a point outside coverage {}, track-cycles below the floor {}, alerts opened {}, alerts closed {}\n",
        hex(&run.msaw.sha256),
        run.msaw.cycles,
        run.msaw.evaluated,
        run.msaw.no_coverage,
        run.msaw.violations,
        run.msaw.opened,
        run.msaw.closed
    ));
    if let Some(f) = &run.floors {
        let per = |ns: u64| ns.checked_div(f.points).unwrap_or(0);
        out.push_str(&format!(
            "terrain warning floors: points {}, nanoseconds a point: chart {}, terrain {}, obstacles {}; terrain tiles read at setup {}, loaded {}, refused {} (lookups on a refused tile {}), needed by the adapted areas and refused {}, needed and missing {}, outside them and unreadable {}; chart blocks {}; terrain grid bytes {}; refused tiles: {}\n",
            f.points,
            per(f.ns_chart),
            per(f.ns_terrain),
            per(f.ns_obstacle),
            f.tile_reads,
            f.tiles_loaded,
            f.tiles_refused,
            f.terrain_budget_refused,
            f.tiles_needed_refused,
            f.tiles_needed_missing,
            f.tiles_corrupt_refused,
            f.chart_blocks,
            f.terrain_grid_bytes,
            refused_list(&run.refused_tiles)
        ));
    }
    out.push_str(if run.local_msaw.is_some() {
        "adaptation: LOCAL RUN, the terrain warning read FAA-derived adaptation from a manifest; the other nets ran on synthetic or built-in settings\n"
    } else {
        "adaptation: every net ran on synthetic or built-in settings; none read FAA-derived adaptation (CIFP, the minimum-altitude chart, NASR)\n"
    });
    out.push_str(&format!(
        "memory: peak resident {} KiB at the end ({} KiB after the first update)\n",
        run.peak_rss_kib,
        stats.first_rss_kib()
    ));
    match &run.summary {
        Some(s) => {
            out.push_str(&format!(
            "normalizer: events {} quarantine_rows {} manual_handling {} unprocessed_frames {}\n",
            s.normalized_events, s.quarantine_rows, s.manual_handling_required, s.unprocessed_frames
        ))
        }
        None => out.push_str("normalizer: stream ended early at --to\n"),
    }
    if let Some(plans) = &run.plans {
        out.push_str(&crate::whole_nas_plans::plan_lines(plans));
        out.push_str(&crate::whole_nas_plans::route_text_lines(&run.route_text));
        if let Some(f) = &run.flights {
            out.push_str(&flight_driver_lines(run, f));
        }
    }
    out.push_str(&run.airspace.lines());
    for (text, updates) in &run.warnings {
        out.push_str(&format!("warning on {updates} updates: {text}\n"));
    }
    out.push_str(&format!(
        "drain: the replay harness read the input files to their end after the last event for {:.1} s (every file's bytes are summed and checked); the ticker holds the newest seconds until then, so their updates run after it, and it is in no update's time. A live feed has no end of input and the ticker steps a second when an event of a later second arrives, so it cannot reach this path\n",
        run.tail_drain_ns as f64 / 1.0e9
    ));
    let fails = failures(run, limits);
    out.push_str(&format!(
        "gate: p99 of the update at most {} ms, no update over {} ms, every gated net evaluated, scope drawn on every update\n",
        ms(limits.p99_ns),
        ms(limits.max_ns)
    ));
    if fails.is_empty() {
        out.push_str("gate: PASS\n");
    } else {
        for text in &fails {
            out.push_str(&format!("gate: FAIL {text}\n"));
        }
    }
    out
}

/// One row per update.
pub fn updates_csv(updates: &[UpdateSample]) -> String {
    format!("{UPDATES_HEADER}{}", updates_rows(updates))
}

/// The header of `updates.csv`.
pub const UPDATES_HEADER: &str = "second,reports,tracks,update_ms,feed_ms,step_ms,peak_rss_kib\n";

/// The rows of `updates.csv`, without its header.
pub fn updates_rows(updates: &[UpdateSample]) -> String {
    let mut text = String::new();
    for x in updates {
        text.push_str(&format!(
            "{},{},{},{},{},{},{}\n",
            x.second,
            x.events,
            x.tracks,
            ms(x.update_ns()),
            ms(x.feed_ns),
            ms(x.step_ns),
            x.peak_rss_kib
        ));
    }
    text
}

/// Which options of the program were given, for [`refuse_options`]. A7.2: cold struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptionsGiven {
    pub whole_nas: bool,
    pub gate: bool,
    pub msaw_inputs: bool,
    pub keep_background_cache: bool,
    pub memory: bool,
    pub out: bool,
    pub frames_dir: bool,
    pub frames_every: bool,
    pub frames_view: bool,
    pub pace: bool,
    pub snapshot: bool,
    pub record: bool,
    pub commands: bool,
    pub safety_digest: bool,
    pub grade_files: bool,
    pub open_alerts: bool,
    pub memory_series: bool,
}

/// The reason an option is refused, or `Ok`: the whole-NAS options mean nothing without
/// `--whole-nas`, and its `--memory` table has nowhere to go without `--out`.
pub fn refuse_options(given: &OptionsGiven) -> Result<(), String> {
    if !given.whole_nas {
        for (name, set) in [
            ("--gate", given.gate),
            ("--msaw-inputs", given.msaw_inputs),
            ("--keep-background-cache", given.keep_background_cache),
            ("--frames-dir", given.frames_dir),
            ("--frames-every", given.frames_every),
            ("--frames-view", given.frames_view),
            ("--pace", given.pace),
            ("--snapshot", given.snapshot),
            ("--record", given.record),
            ("--commands", given.commands),
            ("--safety-digest", given.safety_digest),
            ("--grade-files", given.grade_files),
            ("--open-alerts", given.open_alerts),
            ("--memory-series", given.memory_series),
        ] {
            if set {
                return Err(format!("regional-scale-load: {name} needs --whole-nas"));
            }
        }
    } else if given.commands && !(given.pace && given.record) {
        return Err("regional-scale-load: --commands needs --pace and --record DIR".to_string());
    } else if given.grade_files && !given.record {
        return Err("regional-scale-load: --grade-files needs --record DIR".to_string());
    } else if given.open_alerts && !given.grade_files {
        return Err("regional-scale-load: --open-alerts needs --grade-files".to_string());
    } else if given.memory_series && !given.record {
        return Err("regional-scale-load: --memory-series needs --record DIR".to_string());
    } else if given.frames_every && !given.frames_dir {
        return Err("regional-scale-load: --frames-every needs --frames-dir DIR".to_string());
    } else if given.frames_view && !given.frames_dir {
        return Err("regional-scale-load: --frames-view needs --frames-dir DIR".to_string());
    } else if given.memory && !given.out {
        return Err(
            "regional-scale-load: --whole-nas --memory needs --out DIR, which receives memory.tsv"
                .to_string(),
        );
    }
    Ok(())
}

/// Hands `writer` an [`append_record`] of `text` to `path`.
fn append_later(writer: &mut RecordWriter, path: PathBuf, text: String) -> Result<(), String> {
    writer.send(move || append_record(&path, &text))
}

/// Appends `text` to the record file `path`, creating it; the path passes the sealed-path guard.
fn append_record(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    oa_sealed::refuse(path).map_err(|e| format!("guarded output: {e}"))?;
    if let Some(dir) = path.parent() {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        oa_regional_session::step_io::stall_point(
            dir,
            &format!("append-{}", name.unwrap_or_default()),
        );
    }
    // seal-allow: the guard refused this output name on the line above; the file is opened only to append
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_data())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Writes `updates.csv` into `dir`, which is created.
pub fn write_updates_csv(dir: &Path, updates: &[UpdateSample]) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join("updates.csv");
    oa_sealed::refuse(&path).map_err(|e| format!("guarded output: {e}"))?;
    fs::write(&path, updates_csv(updates)).map_err(|e| e.to_string())?;
    Ok(path)
}

/// The `count` largest resident mappings of this process, from `/proc/self/smaps`, as report
/// lines: a buffer of one allocation shows as a mapping of its own, so an unlisted large buffer
/// is found by its size. Empty where the file cannot be read.
fn largest_mappings(count: usize) -> String {
    let Some(text) = crate::scale_resident::proc_self_text("smaps") else {
        return String::new();
    };
    let mut rows: Vec<(u64, u64, String)> = Vec::new();
    let mut current = String::new();
    let mut size_kib = 0;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("Size:") {
            size_kib = value
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse()
                .unwrap_or(0);
        } else if let Some(value) = line.strip_prefix("Rss:") {
            let rss: u64 = value
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse()
                .unwrap_or(0);
            rows.push((rss, size_kib, current.clone()));
        } else if line.contains('-') && line.split_whitespace().count() >= 5 && !line.contains(':')
        {
            current = line
                .split_whitespace()
                .skip(1)
                .take(5)
                .collect::<Vec<_>>()
                .join(" ");
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out =
        String::from("# largest resident mappings, KiB: rss, size, perms offset dev inode path\n");
    for (rss, size, what) in rows.into_iter().take(count) {
        out.push_str(&format!("{rss}\t{size}\t{what}\n"));
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Writes the per-structure memory table beside the updates file.
pub fn write_memory_tsv(dir: &Path, table: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join("memory.tsv");
    oa_sealed::refuse(&path).map_err(|e| format!("guarded output: {e}"))?;
    fs::write(&path, table).map_err(|e| e.to_string())?;
    Ok(path)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use crate::scale_load::{LoadSpec, ScaleLoad};
    use crate::whole_nas_frames::FramesView;

    fn events_at(second: u32) -> Vec<NormalizedEvent> {
        let spec = LoadSpec {
            seed: 7,
            aircraft: 30,
            variant: LoadVariant::Conus,
        };
        ScaleLoad::new(spec).batch(second).unwrap().events
    }

    type Summary = Result<Option<NormalizedStreamSummary>, String>;

    fn feed_seconds(
        seconds: &'static [u32],
    ) -> impl FnOnce(&mut dyn FnMut(NormalizedEvent) -> Result<(), String>) -> Summary {
        move |sink| {
            for second in seconds {
                for event in events_at(*second) {
                    sink(event)?;
                }
            }
            Ok(None)
        }
    }

    fn update(update_ms: u64) -> UpdateSample {
        UpdateSample {
            second: 0,
            events: 10,
            tracks: 100,
            feed_ns: 0,
            step_ns: update_ms * 1_000_000,
            late_ns: 0,
            stage_ns: [0; STAGE_COUNT],
            peak_rss_kib: 40_000,
        }
    }

    fn passing_nets(updates: u64) -> NetCounts {
        NetCounts {
            ca_tracks: 5,
            ca_pairs: 1,
            msaw_evaluated: 3,
            probe_cycles: 2,
            final_pair_updates: 8,
            final_tracks: 4,
            route_unassociated: 5,
            scope_frames: updates,
            scope_displayed: 9,
            ..NetCounts::default()
        }
    }

    fn mci_seen() -> crate::mci_session::MciTotals {
        let mut totals = crate::mci_session::MciTotals::default();
        totals.untracked.clear = 7;
        totals
    }

    fn fake(updates: Vec<UpdateSample>, nets: NetCounts) -> WholeNasRun {
        WholeNasRun {
            stats: UpdateSummary::from_slice(&updates),
            updates,
            nets,
            airspace: crate::whole_nas_airspace::AirspaceAlerts::default(),
            tail_drain_ns: 0,
            mci: mci_seen(),
            summary: None,
            warnings: std::collections::BTreeMap::new(),
            memory_tsv: None,
            frames_sha256: [0; 32],
            msaw: MsawEvidence::default(),
            floors: None,
            refused_tiles: Vec::new(),
            size: FRAME_SIZE,
            local_msaw: None,
            wall_s: 1.0,
            setup_s: 0.1,
            peak_rss_kib: 50_000,
            frames: None,
            paced: false,
            snapshot: None,
            real_pairs: 0,
            commands: None,
            safety_sha256: [0; 32],
            track_bytes: 0,
            flights: None,
            other_copy_owner_changes: 0,
            plans: None,
            route_text: crate::whole_nas_plans::RouteTextReport::default(),
        }
    }

    // Derivation: a flight event of ZJX is kept and recoded to ZJX1; the same flight's copy under
    // ZAU is dropped; a feed-state row of any centre and a surveillance event pass unchanged.
    // REQ: OA-RPL-002
    #[test]
    fn only_the_runtimes_own_centre_flights_are_kept_and_recoded() {
        use crate::input::{EventKind, FlightOperation, Identity, SourceKind};
        let base = crate::input::parse_event_line(
            "v1\t20\t10\t6\tSURVEILLANCE\t00000000000000000000000000003344\tABCDEF\tZAU1\tPOS\t410000000\t-870000000\t-\t123\t-456\t0",
        )
        .unwrap();
        let flight = |centre: [u8; 4]| {
            let mut e = base;
            e.source = SourceKind::Flight;
            e.identity = Identity {
                flight_gufi: 1,
                aircraft_address: 0,
            };
            e.kind = EventKind::Flight(FlightOperation::Depart);
            e.centre = centre;
            e
        };
        let (own, other) = (*b"ZJX\0", *b"ZAU\0");
        let mut a = flight(own);
        assert!(keep_own_flight(&mut a, own, REAL_CENTRE));
        assert_eq!(a.centre, REAL_CENTRE);
        let mut b = flight(other);
        assert!(!keep_own_flight(&mut b, own, REAL_CENTRE));
        let mut c = base;
        c.centre = other;
        assert!(keep_own_flight(&mut c, own, REAL_CENTRE));
        assert_eq!(c.centre, other, "a surveillance event is not recoded");
    }

    // Derivation: with plans read the four nets that needed them no longer say they had none; with
    // none read (or no SFDPS given) they say so, and the report carries the plan lines only when
    // plans were given.
    // REQ: OA-REG-097
    #[test]
    fn a_run_with_plans_reports_them_and_the_nets_no_longer_say_there_were_none() {
        let mut run = fake(vec![update(10); 4], passing_nets(4));
        let gaps = |run: &WholeNasRun| -> usize {
            net_rows(run)
                .iter()
                .filter(|r| r.missing.starts_with("no flight plans"))
                .count()
        };
        assert_eq!(gaps(&run), 4);
        assert!(!report(&run, &Limits::default()).contains("flight plans (SFDPS"));
        run.plans = Some(crate::whole_nas_plans::PlanCounts::default());
        assert_eq!(gaps(&run), 4, "SFDPS given but no plan read: still none");
        run.plans = Some(crate::whole_nas_plans::PlanCounts {
            plans_read: 3,
            plans_with_address: 2,
            plans_joined: 1,
            plans_without_track: 2,
            tracks: 5,
            tracks_without_plan: 4,
            ..Default::default()
        });
        assert_eq!(gaps(&run), 0);
        let text = report(&run, &Limits::default());
        assert!(text.contains(
            "plans read 3, with a Mode S address 2, joined to a track 1, with no track 2"
        ));
        // Plans read and no route carried: the route check is said to have run on nothing.
        let route_row = |run: &WholeNasRun| {
            net_rows(run)
                .into_iter()
                .find(|r| r.name == "route conformance")
                .map(|r| r.missing)
                .unwrap_or_default()
        };
        assert!(route_row(&run).starts_with("no flight holds a route"));
        if let Some(plans) = run.plans.as_mut() {
            plans.route_events = 2;
        }
        assert_eq!(route_row(&run), "");
    }

    // REQ: OA-REG-097
    #[test]
    fn the_daily_mode_names_each_net_not_run_with_its_reason_and_fails_only_on_deadline_or_scope() {
        use crate::whole_nas_pace::{daily_failed, not_run, not_run_text};
        let run = fake(vec![update(100), update(200)], passing_nets(2));
        // With a snapshot-less fake: terrain (synthetic, none local), the development settings,
        // and every net that needs flight plans; the final monitor saw tracks, so it ran.
        assert_eq!(
            not_run(&run),
            vec![
                ("terrain warning (MSAW)", "no terrain for the area"),
                ("conflict alert", "development CA settings"),
                ("conflict probe", "no flight plans"),
                ("Mode C intruder alert", "no flight plans"),
                ("route conformance", "no flight plans"),
                ("level bust", "no flight plans"),
            ]
        );
        assert!(not_run_text(&run).ends_with("nets not run 6\n"));
        assert!(not_run_text(&run)
            .starts_with("NOT RUN\tterrain warning (MSAW)\tno terrain for the area\n"));
        assert!(!daily_failed(&run), "nets not run do not fail the day");
        // A final monitor with no track on a final, or a scope not drawn, is also listed.
        let mut quiet = passing_nets(2);
        quiet.final_tracks = 0;
        quiet.scope_frames = 1;
        let names: Vec<_> = not_run(&fake(vec![update(1), update(1)], quiet))
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert!(names.contains(&"final approach monitor") && names.contains(&"scope drawn"));
        // The scope not drawn on every update, a missed deadline, or no update fails the day.
        let mut undrawn = passing_nets(2);
        undrawn.scope_frames = 1;
        assert!(daily_failed(&fake(vec![update(1), update(1)], undrawn)));
        let mut late = update(1);
        late.late_ns = 1_000_000_000;
        assert!(daily_failed(&fake(vec![late], passing_nets(1))));
        assert!(daily_failed(&fake(Vec::new(), passing_nets(0))));
    }

    // REQ: OA-REG-097
    #[test]
    fn the_synthetic_adaptation_names_eight_pairs_the_model_can_place() {
        let text = synthetic_final_adaptation();
        let parsed = oa_runway::adaptation::final_adaptation_parse(text.as_bytes(), "ZAU").unwrap();
        assert_eq!(parsed.pairs().len(), 8);
        let airports: Vec<&str> = parsed.pairs().iter().map(|p| p.airport_str()).collect();
        assert_eq!(
            airports,
            ["SYN1", "SYN1", "SYN2", "SYN2", "SYN3", "SYN3", "SYN4", "SYN4"]
        );
        let (runtime, local) = whole_nas_runtime((1200, 604), None, false, None).unwrap();
        assert!(local.is_none());
        assert!(!crate::runtime::regional_final_monitor_settings_text(&runtime).is_empty());
    }

    // REQ: OA-REG-097
    #[test]
    fn milliseconds_print_with_two_decimals_rounded_half_up() {
        assert_eq!(ms(0), "0.00");
        assert_eq!(ms(4_999), "0.00");
        assert_eq!(ms(5_000), "0.01");
        assert_eq!(ms(5_000_000), "5.00");
        assert_eq!(ms(1_234_999), "1.23");
        assert_eq!(ms(1_235_000), "1.24");
        assert_eq!(ms(1_000_000_000), "1000.00");
    }

    // REQ: OA-REG-097
    #[test]
    fn the_spread_is_nearest_rank_with_the_maximum() {
        let values: Vec<u64> = (1..=100).collect();
        assert_eq!(spread(&values), [50, 95, 99, 100]);
        assert_eq!(spread(&[]), [0, 0, 0, 0]);
        assert_eq!(spread(&[7]), [7, 7, 7, 7]);
    }

    // REQ: OA-REG-097
    #[test]
    fn a_run_with_every_net_evaluating_and_the_times_inside_the_limits_passes() {
        let updates = vec![update(100); 50];
        let run = fake(updates, passing_nets(50));
        assert_eq!(failures(&run, &Limits::default()), Vec::<String>::new());
        let text = report(&run, &Limits::default());
        assert!(text.contains("gate: PASS\n"));
        assert!(text.contains("update, whole\t100.00\t100.00\t100.00\t100.00\n"));
        // The level bust alert cannot look at a track without a plan, and does not fail the run.
        assert!(text.contains("level bust\t0\tno\t"));
    }

    // REQ: OA-REG-097
    #[test]
    fn the_p99_limit_is_inclusive_and_the_percentile_is_of_the_whole_update() {
        // 100 updates: the 99th is the second largest. Exactly 500 ms passes, 500.01 ms fails.
        let mut updates = vec![update(10); 98];
        updates.push(update(500));
        updates.push(update(900));
        let run = fake(updates.clone(), passing_nets(100));
        assert!(failures(&run, &Limits::default()).is_empty());
        updates[98].step_ns = 500_010_000;
        let run = fake(updates, passing_nets(100));
        let fails = failures(&run, &Limits::default());
        assert_eq!(fails.len(), 1, "{fails:?}");
        assert!(
            fails[0].starts_with("p99 of the update is 500.01 ms"),
            "{fails:?}"
        );
    }

    // REQ: OA-REG-097
    #[test]
    fn the_feed_counts_in_the_update_and_one_update_over_a_second_fails() {
        let mut updates = vec![update(10); 100];
        updates[3].step_ns = 600_000_000;
        updates[3].feed_ns = 400_000_000;
        let run = fake(updates.clone(), passing_nets(100));
        assert!(failures(&run, &Limits::default()).is_empty());
        updates[3].feed_ns = 400_000_001;
        let run = fake(updates, passing_nets(100));
        let fails = failures(&run, &Limits::default());
        assert_eq!(
            fails,
            vec!["an update took 1000.00 ms, over the 1000.00 ms limit"]
        );
        // The message rounds; the comparison does not.
        assert!(report(&run, &Limits::default()).contains("gate: FAIL an update took"));
    }

    // REQ: OA-REG-097
    #[test]
    fn a_gated_net_with_no_evaluation_fails_the_run_by_name() {
        let base = passing_nets(20);
        type Zero = fn(&mut NetCounts);
        let cases: [(&str, Zero); 7] = [
            ("conflict alert", |n| n.ca_tracks = 0),
            ("terrain warning (MSAW)", |n| n.msaw_evaluated = 0),
            ("terrain warning (MSAW)", |n| {
                n.msaw_no_coverage = n.msaw_evaluated
            }),
            ("conflict probe", |n| n.probe_cycles = 0),
            ("final approach monitor", |n| n.final_tracks = 0),
            ("route conformance", |n| n.route_unassociated = 0),
            ("scope drawn", |n| n.scope_frames = 0),
        ];
        for (name, zero) in cases {
            let mut nets = base;
            zero(&mut nets);
            let run = fake(vec![update(10); 20], nets);
            let fails = failures(&run, &Limits::default());
            assert!(
                fails.contains(&format!("{name} made no evaluations")),
                "{name}: {fails:?}"
            );
        }
        let mut run = fake(vec![update(10); 20], base);
        run.mci = crate::mci_session::MciTotals::default();
        assert_eq!(
            failures(&run, &Limits::default()),
            vec!["Mode C intruder alert made no evaluations"]
        );
    }

    // Derivation: the conflict alert's row says how many pair-cycles in conflict were left out as
    // untracked (OA-CA-078), the count of the updates summed, and the count is zero as such, not
    // absent, for a run that left none out.
    // REQ: OA-CA-078
    #[test]
    fn the_conflict_alert_row_counts_the_pairs_left_out_as_untracked() {
        let mut nets = passing_nets(20);
        nets.ca_untracked_pairs = 7;
        let run = fake(vec![update(10); 20], nets);
        let row = net_rows(&run)
            .into_iter()
            .find(|row| row.name == "conflict alert")
            .expect("the conflict alert row");
        assert!(
            row.detail.ends_with("(both on code 1200, no plan) 7"),
            "{}",
            row.detail
        );
        let none = fake(vec![update(10); 20], passing_nets(20));
        let row = net_rows(&none)
            .into_iter()
            .find(|row| row.name == "conflict alert")
            .expect("the conflict alert row");
        assert!(row.detail.ends_with("(both on code 1200, no plan) 0"));
    }

    // REQ: OA-REG-097
    #[test]
    fn a_scope_not_drawn_on_every_update_fails_even_when_it_was_drawn_on_some() {
        let run = fake(vec![update(10); 20], passing_nets(19));
        assert_eq!(
            failures(&run, &Limits::default()),
            vec!["the scope was drawn on 19 of 20 updates"]
        );
        let empty = fake(Vec::new(), passing_nets(0));
        assert_eq!(
            failures(&empty, &Limits::default()),
            vec!["no update was run"]
        );
    }

    // REQ: OA-REG-097
    #[test]
    fn the_stage_table_lists_the_stages_that_took_time_and_what_is_outside_them() {
        let mut one = update(100);
        one.stage_ns[0] = 30_000_000;
        one.stage_ns[2] = 20_000_000;
        assert_eq!(one.outside_stages_ns(), 50_000_000);
        let text = report(&fake(vec![one; 10], passing_nets(10)), &Limits::default());
        assert!(text.contains("\n  tracker advance\t30.00\t30.00\t30.00\t30.00\n"));
        assert!(text.contains("\n  conflict alert\t20.00\t20.00\t20.00\t20.00\n"));
        assert!(!text.contains("\n  MSAW\t"));
        assert!(text.contains("\n  step, not in any stage\t50.00\t50.00\t50.00\t50.00\n"));
    }

    // REQ: OA-REG-097
    #[test]
    fn a_run_with_frames_saves_every_second_one_with_its_row_and_changes_nothing_else() {
        static SECONDS: [u32; 4] = [1, 2, 3, 4];
        let dir = std::env::temp_dir().join(format!("oa-whole-nas-frames-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let plain =
            run_whole_nas_events(&WholeNasConfig::default(), feed_seconds(&SECONDS)).unwrap();
        let config = WholeNasConfig {
            frames: Some(FramesConfig::new(&dir, None, FramesView::Operational).unwrap()),
            ..WholeNasConfig::default()
        };
        let run = run_whole_nas_events(&config, feed_seconds(&SECONDS)).unwrap();
        let saved = run.frames.as_ref().unwrap();
        assert_eq!((saved.written, saved.every), (2, 2));
        // Saving frames changes no digest and no count, and the report names it on a line of its own.
        assert_eq!(run.frames_sha256, plain.frames_sha256);
        assert_eq!(run.nets, plain.nets);
        assert!(plain.frames.is_none());
        let limits = Limits::default();
        assert!(!report(&plain, &limits).contains("frame files"));
        assert!(report(&run, &limits).contains("frame files: 2 written to "));
        let header = b"P6\n1920 1080\n255\n";
        for name in ["frame-000000.ppm", "frame-000001.ppm"] {
            let bytes = fs::read(dir.join(name)).unwrap();
            assert!(bytes.starts_with(header));
            assert_eq!(bytes.len(), header.len() + 1920 * 1080 * 3);
        }
        assert!(!dir.join("frame-000002.ppm").exists());
        let csv = fs::read_to_string(dir.join("frames.csv")).unwrap();
        let rows: Vec<&str> = csv.lines().collect();
        assert_eq!(
            rows[0],
            "frame,update,recording_time_utc,live_tracks,ca_alerts_open"
        );
        assert_eq!(rows.len(), 3);
        let first: Vec<&str> = rows[1].split(',').collect();
        let second: Vec<&str> = rows[2].split(',').collect();
        assert_eq!((first[0], first[1]), ("0", "1"));
        assert_eq!((second[0], second[1]), ("1", "3"));
        assert_eq!(first[2], "1970-01-01T00:00:02Z");
        assert_eq!(second[2], "1970-01-01T00:00:04Z");
        assert_eq!(first[3].parse::<u32>().unwrap(), run.updates[1].tracks);
        assert!(first[4].parse::<usize>().is_ok());
        // A second run into the same directory is refused, not written over.
        assert!(run_whole_nas_events(&config, feed_seconds(&SECONDS)).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The report lines that are not times: from the nets table to the adaptation line.
    fn untimed_report(run: &WholeNasRun) -> String {
        let text = report(run, &Limits::default());
        let from = text.find("# nets").unwrap();
        let to = text.find("adaptation:").unwrap();
        text[from..to]
            .lines()
            .filter(|line| !line.starts_with("frame files"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    // REQ: OA-REG-097
    #[test]
    fn the_post_view_saves_a_text_free_picture_and_changes_nothing_the_run_reports() {
        use oa_display::core::palette::{ALERT, BACKGROUND, PALETTE, TARGET};
        static SECONDS: [u32; 4] = [1, 2, 3, 4];
        let root = std::env::temp_dir().join(format!("oa-whole-nas-post-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (plain_dir, post_dir) = (root.join("operational"), root.join("post"));
        fs::create_dir_all(&plain_dir).unwrap();
        fs::create_dir_all(&post_dir).unwrap();
        let run_in = |dir: &Path, view| {
            let config = WholeNasConfig {
                frames: Some(FramesConfig::new(dir, None, view).unwrap()),
                ..WholeNasConfig::default()
            };
            run_whole_nas_events(&config, feed_seconds(&SECONDS)).unwrap()
        };
        let operational = run_in(&plain_dir, FramesView::Operational);
        let post = run_in(&post_dir, FramesView::Post);
        // The run's own frames, the nets and every untimed line of the report are the same.
        assert_eq!(post.frames_sha256, operational.frames_sha256);
        assert_eq!(post.nets, operational.nets);
        assert_eq!(untimed_report(&post), untimed_report(&operational));
        assert_eq!(post.frames.as_ref().unwrap().written, 2);
        let header = b"P6\n1920 1080\n255\n";
        let allowed: Vec<[u8; 3]> = [BACKGROUND, TARGET, ALERT]
            .iter()
            .map(|&i| {
                let c = PALETTE[usize::from(i)];
                [(c >> 16) as u8, (c >> 8) as u8, c as u8]
            })
            .collect();
        let mut target_pixels = 0;
        for name in ["frame-000000.ppm", "frame-000001.ppm"] {
            let bytes = fs::read(post_dir.join(name)).unwrap();
            assert!(bytes.starts_with(header));
            assert_eq!(bytes.len(), header.len() + 1920 * 1080 * 3);
            let pixels = &bytes[header.len()..];
            // Nothing but the background, the target colour and the alert colour is on it, so
            // there is no text, in the header band or below.
            let band = &pixels[..100 * 1920 * 3];
            for pixel in band.chunks_exact(3) {
                assert!(allowed.iter().any(|c| c[..] == *pixel));
            }
            for pixel in pixels.chunks_exact(3) {
                assert!(allowed.iter().any(|c| c[..] == *pixel));
                target_pixels += usize::from(pixel == allowed[1]);
            }
            // It is not the operational frame.
            assert_ne!(bytes, fs::read(plain_dir.join(name)).unwrap());
        }
        assert!(target_pixels > 0, "the tracks are drawn");
        let csv = fs::read_to_string(post_dir.join("frames.csv")).unwrap();
        assert_eq!(
            csv,
            fs::read_to_string(plain_dir.join("frames.csv")).unwrap()
        );
        fs::remove_dir_all(&root).unwrap();
    }

    // REQ: OA-REG-097
    #[test]
    fn a_run_draws_every_update_and_every_net_that_can_look_at_a_track_does() {
        static SECONDS: [u32; 12] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let run = run_whole_nas_events(&WholeNasConfig::default(), feed_seconds(&SECONDS)).unwrap();
        assert_eq!(run.updates.len(), 12);
        assert_eq!(run.nets.scope_frames, 12);
        assert!(run.nets.scope_displayed > 0);
        assert!(run.nets.ca_tracks > 0);
        assert_eq!(run.nets.final_pair_updates, 8 * 12);
        assert!(run.nets.probe_cycles >= 2);
        assert!(run.nets.route_unassociated > 0);
        assert!(run.mci.untracked.total() > 0);
        // No flight plan: nothing is probed, judged against a route or held to an altitude.
        assert_eq!(run.nets.probe_pairs, 0);
        assert_eq!(run.nets.route_judged, 0);
        assert_eq!(run.nets.level_bust_tracks, 0);
        assert_eq!(run.mci.pairs_formed, 0);
        // The stage clock timed the steps, and was turned off again after the run.
        assert!(run
            .updates
            .iter()
            .any(|u| u.stage_ns.iter().any(|ns| *ns != 0)));
        assert!(!stage_clock::is_enabled());
        let text = report(&run, &Limits::default());
        assert!(text.contains("scope drawn 1920x1080 over the continental US"));
        assert!(text.contains("none read FAA-derived adaptation"));
    }

    // REQ: OA-REG-097
    #[test]
    fn the_window_skips_before_from_and_stops_at_to() {
        let config = WholeNasConfig {
            from_s: 1,
            to_s: Some(4),
            size: (1200, 604),
            progress: false,
            msaw_inputs: None,
            memory: false,
            keep_background_cache: false,
            frames: None,
            real: None,
            pace: false,
            record: None,
            commands: None,
            safety_digest: false,
            grade_files: false,
            memory_series: false,
            ..WholeNasConfig::default()
        };
        let run = run_whole_nas_events(&config, feed_seconds(&[1, 2, 3, 4, 5, 6])).unwrap();
        let seconds: Vec<u32> = run.updates.iter().map(|u| u.second).collect();
        assert_eq!(seconds, vec![0, 1, 2]);
        assert!(run.summary.is_none());
    }

    // REQ: OA-REG-097
    #[test]
    fn a_failed_feed_fails_the_run_and_leaves_the_stage_clock_off() {
        let failed = run_whole_nas_events(&WholeNasConfig::default(), |_| {
            Err("the feed broke".to_string())
        });
        assert_eq!(failed.err(), Some("the feed broke".to_string()));
        assert!(!stage_clock::is_enabled());
    }

    // REQ: OA-REG-097
    #[test]
    fn a_manifest_that_cannot_be_read_fails_the_runtime_and_none_keeps_the_synthetic_terrain() {
        let missing = Path::new("/nonexistent/whole-nas-msaw-inputs.tsv");
        assert!(whole_nas_runtime((1200, 604), Some((missing, 0)), false, None).is_err());
        assert!(whole_nas_runtime((1200, 604), None, false, None).is_ok());
    }

    // Mutation killed: giving up the scope's cached background must not change one pixel. The
    // chain of frame digests of a run with the cache kept equals the run without it.
    // REQ: OA-REG-097
    #[test]
    fn giving_up_the_scope_background_cache_leaves_every_frame_digest_unchanged() {
        let run = |keep| {
            let config = WholeNasConfig {
                size: (1200, 604),
                keep_background_cache: keep,
                ..WholeNasConfig::default()
            };
            run_whole_nas_events(&config, feed_seconds(&[1, 2, 3, 4])).unwrap()
        };
        let kept = run(true);
        let released = run(false);
        assert_eq!(kept.updates.len(), 4);
        assert_ne!(kept.frames_sha256, [0; 32], "frames were digested");
        assert_eq!(kept.frames_sha256, released.frames_sha256);
    }

    fn step_seconds(runtime: &mut RegionalRuntime, seconds: &[u32]) -> Vec<[u8; 32]> {
        let mut previous_rows = 0;
        seconds
            .iter()
            .map(|second| {
                let batch = ReceiptBatch {
                    route_text: Default::default(),
                    receipt_ns: i64::from(*second) * SECOND_NS,
                    source_clock_regressions: 0,
                    events: events_at(*second),
                };
                let (_, frame) =
                    measure_step(runtime, &batch, *second, &mut previous_rows).unwrap();
                frame.surveillance.frame_sha256
            })
            .collect()
    }

    // Mutation killed: delete the `!` of `if !keep_background_cache`, or release nothing. The
    // cache holds exactly one frame of 4-byte pixels while kept and nothing once given up.
    // REQ: OA-REG-097
    #[test]
    fn the_scope_background_is_one_frame_while_kept_and_nothing_once_released() {
        let (kept, _) = whole_nas_runtime((1200, 604), None, true, None).unwrap();
        assert_eq!(
            crate::runtime::regional_scope_background_bytes(&kept),
            1200 * 4 * 604
        );
        let (released, _) = whole_nas_runtime((1200, 704), None, false, None).unwrap();
        assert_eq!(
            crate::runtime::regional_scope_background_bytes(&released),
            0
        );
        let (also_kept, _) = whole_nas_runtime((1200, 704), None, true, None).unwrap();
        assert_eq!(
            crate::runtime::regional_scope_background_bytes(&also_kept),
            1200 * 4 * 704
        );
    }

    // Mutation killed: keeping the region redraw's tables once the background is given up, or
    // giving them up while it is kept. A runtime that keeps the background has room for the
    // redraw (its console uses it); one that gave it up has none, built so and released later.
    // REQ: OA-REG-097
    #[test]
    fn the_region_redraw_has_room_while_the_background_is_kept_and_none_once_given_up() {
        let (kept, _) = whole_nas_runtime((1200, 604), None, true, None).unwrap();
        assert!(crate::runtime::regional_region_redraw_room(&kept).0 > 100_000);
        assert!(crate::runtime::regional_region_redraw_room(&kept).1 > 0);
        let (released, _) = whole_nas_runtime((1200, 604), None, false, None).unwrap();
        assert_eq!(
            crate::runtime::regional_region_redraw_room(&released),
            (0, 0)
        );
        let (mut later, _) = whole_nas_runtime((1200, 604), None, true, None).unwrap();
        regional_release_scope_background(&mut later).unwrap();
        assert_eq!(crate::runtime::regional_region_redraw_room(&later), (0, 0));
        step_seconds(&mut later, &[1, 2]);
        assert_eq!(crate::runtime::regional_region_redraw_room(&later), (0, 0));
    }

    // Mutation killed: a release that returns without releasing, or one that changes a pixel. A
    // runtime that gave up its cache after it was built draws the same digests as one that kept
    // it, before and after the view moves (the cached background is keyed by the view).
    // REQ: OA-REG-097
    #[test]
    fn a_released_background_draws_the_same_frames_before_and_after_a_view_change() {
        let (mut kept, _) = whole_nas_runtime((1200, 604), None, true, None).unwrap();
        let (mut released, _) = whole_nas_runtime((1200, 604), None, true, None).unwrap();
        assert_eq!(
            crate::runtime::regional_scope_background_bytes(&released),
            1200 * 4 * 604
        );
        regional_release_scope_background(&mut released).unwrap();
        assert_eq!(
            crate::runtime::regional_scope_background_bytes(&released),
            0
        );
        let before_kept = step_seconds(&mut kept, &[1, 2, 3]);
        let before_released = step_seconds(&mut released, &[1, 2, 3]);
        assert_ne!(before_kept[0], [0; 32]);
        assert_ne!(before_kept[0], before_kept[2]);
        assert_eq!(before_kept, before_released);
        for runtime in [&mut kept, &mut released] {
            crate::measure_access::set_scope_view(runtime, 419_000_000, -878_000_000, 200.0)
                .unwrap();
        }
        let after_kept = step_seconds(&mut kept, &[4, 5]);
        let after_released = step_seconds(&mut released, &[4, 5]);
        assert_eq!(after_kept, after_released);
        assert_ne!(after_kept[0], before_kept[2]);
        assert_eq!(
            crate::runtime::regional_scope_background_bytes(&released),
            0
        );
        assert_eq!(
            crate::runtime::regional_scope_background_bytes(&kept),
            1200 * 4 * 604
        );
    }

    // Mutation killed: chain the digests in the other order, leave out the earlier chain or the
    // new digest, or start from anything but 32 zero bytes.
    // REQ: OA-REG-097
    #[test]
    fn the_frame_chain_is_the_hash_of_the_chain_so_far_and_the_next_digest() {
        let (d1, d2) = ([1u8; 32], [2u8; 32]);
        let first = oa_sha256::sha256(&[[0u8; 32], d1].concat());
        let second = oa_sha256::sha256(&[first, d2].concat());
        assert_eq!(chain_frame(&[0; 32], &d1), first);
        assert_eq!(chain_frame(&chain_frame(&[0; 32], &d1), &d2), second);
        let swapped = chain_frame(&chain_frame(&[0; 32], &d2), &d1);
        assert_ne!(swapped, second);
        assert_ne!(first, d1);
    }

    // Mutation killed: a chain that ignores a frame, or one that is not the chain of the digests
    // of the frames the runtime drew.
    // REQ: OA-REG-097
    #[test]
    fn the_run_chain_follows_its_feed_and_is_the_chain_of_the_frames_it_drew() {
        let config = WholeNasConfig {
            size: (1200, 604),
            ..WholeNasConfig::default()
        };
        let run = run_whole_nas_events(&config, feed_seconds(&[1, 2, 3])).unwrap();
        let (mut runtime, _) = whole_nas_runtime((1200, 604), None, false, None).unwrap();
        let by_hand = step_seconds(&mut runtime, &[1, 2, 3])
            .iter()
            .fold([0u8; 32], |chain, digest| chain_frame(&chain, digest));
        assert_eq!(run.frames_sha256, by_hand);
        let other = run_whole_nas_events(&config, feed_seconds(&[1, 2, 4])).unwrap();
        assert_ne!(other.frames_sha256, run.frames_sha256);
        let shorter = run_whole_nas_events(&config, feed_seconds(&[1, 2])).unwrap();
        assert_ne!(shorter.frames_sha256, run.frames_sha256);
    }

    // Derivation: the ticker holds the newest second until the stream ends, so a stream that reads
    // on for 600 ms after its last event (the rest of a day's file, summed and checked) would put
    // that read into the feed time of the last update. The time after the last event is its own
    // figure (at least the 600 ms) and the feed of every update is under it.
    //
    // Kills mutation: the feed clock of the held updates is not restarted when the input ends
    // (the last update's feed would be 600 ms or more), or restarted at the wrong time.
    // REQ: OA-REG-097
    #[test]
    fn the_read_of_the_rest_of_the_input_after_the_last_event_is_in_no_updates_feed_time() {
        let config = WholeNasConfig::default();
        let run = run_whole_nas_events_marked(&config, |sink, input_end| {
            let texts = crate::input::RouteTexts::new();
            for event in events_at(1)
                .into_iter()
                .chain(events_at(2))
                .chain(events_at(3))
            {
                sink(event, &texts)?;
            }
            std::thread::sleep(std::time::Duration::from_millis(600));
            input_end();
            Ok(None)
        })
        .unwrap();
        assert!(run.tail_drain_ns >= 600_000_000, "{}", run.tail_drain_ns);
        assert!(!run.updates.is_empty());
        for update in &run.updates {
            assert!(update.feed_ns < 500_000_000, "{} ns", update.feed_ns);
        }
        let text = report(&run, &Limits::default());
        assert!(
            text.contains("drain: the replay harness read the input files to their end after the last event for 0.6 s"),
            "{text}"
        );
    }

    // REQ: OA-REG-097
    #[test]
    fn the_report_prints_the_frame_chain_line_exactly() {
        let mut run = fake(vec![update(10); 20], passing_nets(20));
        run.frames_sha256 = [0xab; 32];
        let text = report(&run, &Limits::default());
        let expected = format!(
            "frames: SHA-256 chained over the digest of every frame drawn, {}\n",
            "ab".repeat(32)
        );
        assert!(text.contains(&expected), "{text}");
    }

    // Mutation killed: a manifest refused at cutoff 0, or one that admits a METAR file received
    // after the clip's first cutoff. The first cutoff of the clip is second 1: 1,000 ms.
    // REQ: OA-REG-097
    #[test]
    fn a_manifest_with_a_metar_row_loads_at_the_first_cutoff_of_the_clip() {
        let root = std::env::temp_dir().join(format!("oa-whole-nas-metar-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let config = include_str!("../../oa-msaw/testdata/dev.cfg")
            .replace("alert_log_capacity = 262144", "alert_log_capacity = 4096")
            .replace("skip_log_capacity = 262144", "skip_log_capacity = 4096")
            .replace("max_open = 4096", "max_open = 128");
        std::fs::write(root.join("dev.cfg"), config).unwrap();
        std::fs::write(root.join("metar.json"), "[]").unwrap();
        let run = |received_ms: i64| {
            let manifest = root.join(format!("manifest-{received_ms}.tsv"));
            std::fs::write(
                &manifest,
                format!("OA-MSAW-INPUTS\t1\nCONFIG\tdev.cfg\nMETAR\t{received_ms}\tmetar.json\n"),
            )
            .unwrap();
            let config = WholeNasConfig {
                size: (1200, 604),
                msaw_inputs: Some(manifest),
                ..WholeNasConfig::default()
            };
            run_whole_nas_events(&config, feed_seconds(&[1, 2]))
        };
        let run_at_cutoff = run(1_000).unwrap();
        let held = run_at_cutoff.local_msaw.clone().unwrap();
        assert_eq!(held.metar_files, 1);
        assert_eq!(held.obstacle_files, 0);
        assert!(held.chart.is_none() && held.cifp.is_none() && !held.terrain);
        assert_eq!(
            run(1_001).err(),
            Some("METAR receipt is after first regional cutoff".to_string())
        );
        let text = report(&run_at_cutoff, &Limits::default());
        assert!(text.contains("LOCAL manifest (no terrain tiles; no obstacle file; no minimum-altitude chart; no CIFP; 1 METAR file(s)), not for CI"), "{text}");
        assert!(text.contains("no terrain, no obstacles, no minimum-altitude chart (MVA), no airport areas (need CIFP)"), "{text}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    // REQ: OA-REG-097
    #[test]
    fn what_loaded_decides_what_the_report_says_the_run_ran_on_and_lacked() {
        let all = LocalMsaw {
            terrain: true,
            obstacle_files: 2,
            obstacle_records: 500,
            obstacle_lines_refused: 3,
            chart: Some("C90.xml".to_string()),
            cifp: Some("CIFP".to_string()),
            metar_files: 0,
        };
        assert_eq!(
            all.adaptation(),
            "LOCAL manifest (terrain tiles; 2 obstacle file(s), 500 records, 3 lines refused; minimum-altitude chart C90.xml; CIFP CIFP; 0 METAR file(s)), not for CI"
        );
        assert_eq!(all.missing(), "obstacle lines refused");
        let clean = LocalMsaw {
            obstacle_lines_refused: 0,
            ..all
        };
        assert_eq!(
            clean.missing(),
            "terrain only over the tiles the manifest names"
        );
        assert_eq!(percent(0, 0), "n/a");
        assert_eq!(percent(656_070, 25_265_090), "2.60%");
        assert_eq!(percent(1, 3), "33.33%");
        assert_eq!(percent(2, 3), "66.67%");
        assert_eq!(percent(5, 5), "100.00%");
        let mut run = fake(vec![update(10); 20], passing_nets(20));
        run.local_msaw = Some(clean);
        let text = report(&run, &Limits::default());
        assert!(
            text.contains("rows checked against terrain 3 (100.00%)"),
            "{text}"
        );
    }

    // REQ: OA-REG-097
    #[test]
    fn options_that_need_the_whole_nas_or_an_out_directory_are_refused_by_name() {
        let none = OptionsGiven::default();
        assert_eq!(refuse_options(&none), Ok(()));
        let whole = OptionsGiven {
            whole_nas: true,
            ..none
        };
        assert_eq!(refuse_options(&whole), Ok(()));
        let cases = [
            (OptionsGiven { gate: true, ..none }, "--gate"),
            (
                OptionsGiven {
                    msaw_inputs: true,
                    ..none
                },
                "--msaw-inputs",
            ),
            (
                OptionsGiven {
                    keep_background_cache: true,
                    ..none
                },
                "--keep-background-cache",
            ),
        ];
        for (given, name) in cases {
            assert_eq!(
                refuse_options(&given),
                Err(format!("regional-scale-load: {name} needs --whole-nas"))
            );
            let with = OptionsGiven {
                whole_nas: true,
                ..given
            };
            assert_eq!(refuse_options(&with), Ok(()));
        }
        // --memory is the clip run's option too: refused for want of --out only in the whole NAS.
        assert_eq!(
            refuse_options(&OptionsGiven {
                memory: true,
                ..none
            }),
            Ok(())
        );
        assert_eq!(
            refuse_options(&OptionsGiven {
                memory: true,
                ..whole
            }),
            Err("regional-scale-load: --whole-nas --memory needs --out DIR, which receives memory.tsv"
                .to_string())
        );
        assert_eq!(
            refuse_options(&OptionsGiven {
                memory: true,
                out: true,
                ..whole
            }),
            Ok(())
        );
    }

    // REQ: OA-REG-097
    #[test]
    fn the_memory_series_needs_the_whole_nas_and_a_record_directory() {
        let none = OptionsGiven::default();
        let given = OptionsGiven {
            memory_series: true,
            ..none
        };
        assert_eq!(
            refuse_options(&given),
            Err("regional-scale-load: --memory-series needs --whole-nas".to_string())
        );
        let whole = OptionsGiven {
            whole_nas: true,
            ..given
        };
        assert_eq!(
            refuse_options(&whole),
            Err("regional-scale-load: --memory-series needs --record DIR".to_string())
        );
        assert_eq!(
            refuse_options(&OptionsGiven {
                record: true,
                ..whole
            }),
            Ok(())
        );
    }

    // The level bust alert has a memory of a track only for a flight with an assigned altitude,
    // and no flight plan exists in this phase, so no feed makes the count non-zero here: the
    // exact value is zero on a fresh runtime and after a run.
    // REQ: OA-REG-097
    #[test]
    fn the_level_bust_memory_is_exactly_empty_without_flight_plans() {
        let (mut runtime, _) = whole_nas_runtime((1200, 604), None, false, None).unwrap();
        assert_eq!(regional_level_bust_tracks(&runtime), 0);
        step_seconds(&mut runtime, &[1, 2]);
        assert_eq!(regional_level_bust_tracks(&runtime), 0);
    }

    // Mutation killed: a digest that leaves out a cycle, or one that takes in what is not a decision
    // (a time or the tiles read), or totals that are not the sums of the cycles' counts.
    // REQ: OA-REG-099
    #[test]
    fn the_terrain_warning_digest_is_of_its_decisions_and_the_same_for_the_same_feed() {
        let config = WholeNasConfig {
            size: (1200, 604),
            ..WholeNasConfig::default()
        };
        let a = run_whole_nas_events(&config, feed_seconds(&[1, 2, 3])).unwrap();
        let b = run_whole_nas_events(&config, feed_seconds(&[1, 2, 3])).unwrap();
        assert_eq!(a.msaw, b.msaw);
        assert_eq!(a.msaw.cycles, 3);
        assert_ne!(a.msaw.sha256, [0; 32]);
        assert_eq!(a.msaw.evaluated, a.nets.msaw_evaluated);
        assert_eq!(a.msaw.no_coverage, a.nets.msaw_no_coverage);
        let shorter = run_whole_nas_events(&config, feed_seconds(&[1, 2])).unwrap();
        assert_eq!(shorter.msaw.cycles, 2);
        assert_ne!(shorter.msaw.sha256, a.msaw.sha256);
        let other = run_whole_nas_events(&config, feed_seconds(&[1, 2, 4])).unwrap();
        assert_ne!(other.msaw.sha256, a.msaw.sha256);
        let text = report(&a, &Limits::default());
        let line = format!(
            "terrain warning decisions: SHA-256 chained over every cycle's report, alerts, skips and counts, {}; cycles 3, tracks evaluated {}, with a point outside coverage {}, track-cycles below the floor {}, alerts opened {}, alerts closed {}\n",
            hex(&a.msaw.sha256),
            a.msaw.evaluated,
            a.msaw.no_coverage,
            a.msaw.violations,
            a.msaw.opened,
            a.msaw.closed
        );
        assert!(text.contains(&line), "{text}");
        assert!(!text.contains("terrain warning floors:"));
    }

    // Mutation killed: a refused-tile list that is not capped at eight, that drops the count of the
    // rest, or that is empty without saying so.
    // REQ: OA-REG-099
    #[test]
    fn the_refused_tile_list_is_capped_with_a_count_of_the_rest() {
        let names = |n: usize| -> Vec<String> { (0..n).map(|i| format!("t{i}")).collect() };
        assert_eq!(refused_list(&[]), "none");
        assert_eq!(refused_list(&names(1)), "t0");
        assert_eq!(refused_list(&names(8)), "t0, t1, t2, t3, t4, t5, t6, t7");
        assert_eq!(
            refused_list(&names(9)),
            "t0, t1, t2, t3, t4, t5, t6, t7, +1 more"
        );
        assert_eq!(
            refused_list(&names(40)),
            "t0, t1, t2, t3, t4, t5, t6, t7, +32 more"
        );
    }

    // Mutation killed: a gate that passes a run with a needed tile refused.
    // REQ: OA-REG-099
    #[test]
    fn the_gate_fails_if_a_tile_the_adapted_areas_reach_was_refused() {
        let mut run = fake(vec![update(10); 20], passing_nets(20));
        run.floors = Some(crate::msaw_bridge::floors::FloorStats::default());
        assert!(failures(&run, &Limits::default()).is_empty());
        run.floors = Some(crate::msaw_bridge::floors::FloorStats {
            tiles_needed_refused: 1,
            ..Default::default()
        });
        assert_eq!(
            failures(&run, &Limits::default()),
            vec!["1 terrain tile(s) the adapted areas reach were refused"]
        );
        // Tiles refused outside every area do not fail the gate.
        run.floors = Some(crate::msaw_bridge::floors::FloorStats {
            tiles_refused: 35,
            tiles_corrupt_refused: 2,
            ..Default::default()
        });
        assert!(failures(&run, &Limits::default()).is_empty());
    }

    // REQ: OA-REG-099
    #[test]
    fn the_floors_line_reports_the_time_of_a_point_and_what_was_read_at_setup() {
        let mut run = fake(vec![update(10); 20], passing_nets(20));
        run.floors = Some(crate::msaw_bridge::floors::FloorStats {
            points: 1_000,
            ns_chart: 50_000,
            ns_terrain: 700_000,
            ns_obstacle: 1_999_999,
            tile_reads: 64,
            tiles_loaded: 60,
            tiles_refused: 4,
            terrain_budget_refused: 3,
            tiles_needed_missing: 2,
            tiles_corrupt_refused: 1,
            chart_blocks: 5,
            terrain_grid_bytes: 30_000_000,
            ..Default::default()
        });
        run.refused_tiles = vec!["USGS_1_n31w001.tif (over the tile budget)".to_string()];
        let text = report(&run, &Limits::default());
        assert!(text.contains("terrain warning floors: points 1000, nanoseconds a point: chart 50, terrain 700, obstacles 1999; terrain tiles read at setup 64, loaded 60, refused 4 (lookups on a refused tile 3), needed by the adapted areas and refused 0, needed and missing 2, outside them and unreadable 1; chart blocks 5; terrain grid bytes 30000000; refused tiles: USGS_1_n31w001.tif (over the tile budget)\n"), "{text}");
        run.floors = Some(crate::msaw_bridge::floors::FloorStats::default());
        assert!(report(&run, &Limits::default())
            .contains("nanoseconds a point: chart 0, terrain 0, obstacles 0;"));
    }

    // REQ: OA-REG-097
    #[test]
    fn the_updates_file_has_a_row_for_each_update() {
        let mut one = update(12);
        one.feed_ns = 3_000_000;
        assert_eq!(
            updates_csv(&[one]),
            "second,reports,tracks,update_ms,feed_ms,step_ms,peak_rss_kib\n0,10,100,15.00,3.00,12.00,40000\n"
        );
    }
}
