//! Regional MSAW composition (shell, B1/B3/C6). The tracker epoch and measured altitude age
//! are supplied by surveillance; route intent never changes the warning inputs.

use crate::msaw_provider::config as config_module;
pub use crate::msaw_provider::{chart_raster, coarse, config, floors, guard, qnh, regional};
use config::Settings;
use floors::Floors;
use oa_msaw::{
    alert_log_clear, alert_log_new, msaw_evaluate, msaw_new, msaw_open, msaw_plan, msaw_points,
    skip_log_clear, skip_log_new, Alert, AlertLog, CycleStats, FloorSample, MsawState, MsawTrack,
    SkipLog, Skipped, FLOOR_NONE, F_COLD_CORRECTED, F_COLD_HIGH, F_COLD_UNKNOWN, F_QNH_MISSING,
};
use oa_safety::inhibit::InhibitTable;
use oa_safety::net::{state_latch, Area, NetId, NetReport, Reason, StateTable};
use qnh::Qnh;
use regional::RegionalData;
use std::path::{Path, PathBuf};

const MAX_REGIONAL_MSAW_SAMPLES: usize = 64;
const MAX_REGIONAL_MSAW_LOGS: usize = 4096;
// One MSAW row, core track slot and open alert per track of the largest offline profile
// (12,288, 1.23 times the 10,000 simultaneous tracks of CAP gate J1c); the alert and skip logs
// keep their 4,096 entries, which the scale test measures against.
const MAX_REGIONAL_MSAW_ROWS: usize = crate::surveillance::MAX_OFFLINE_TRACKS;
const MAX_REGIONAL_MSAW_CYCLES: usize = crate::surveillance::MAX_OFFLINE_FRAMES;
const MAX_REGIONAL_MSAW_CORE_TRACKS: usize = crate::surveillance::MAX_OFFLINE_TRACKS;
pub(crate) const MAX_REGIONAL_MSAW_OPEN: usize = crate::surveillance::MAX_OFFLINE_TRACKS;

/// Explicit, bounded startup manifest. Observation time is never substituted for a METAR
/// file's actual receipt time. Relative paths resolve beside this manifest.
pub fn load_msaw_manifest(path: &Path, cutoff_ms: i64) -> Result<(RegionalData, [u8; 32]), String> {
    use crate::msaw_provider::regional::{
        load_regional_data, ChartSource, CifpSource, MetarSource, RegionalDataLimits,
        RegionalDataPaths, WeatherAdmission,
    };
    let bytes = crate::cli::read_guarded(path, 64 * 1024)?;
    let text = std::str::from_utf8(&bytes).map_err(|e| {
        format!(
            "{}: line {} is not UTF-8",
            path.display(),
            crate::input::utf8_error_line(&bytes, &e)
        )
    })?;
    let mut lines = text.lines();
    if lines.next() != Some("OA-MSAW-INPUTS\t1") {
        return Err("expected OA-MSAW-INPUTS header".into());
    }
    let parent = path.parent().unwrap_or(Path::new("."));
    let resolve = |value: &str| -> Result<PathBuf, String> {
        if value.is_empty() || value.len() > 1024 || value.chars().any(char::is_control) {
            return Err("MSAW input path is empty, too long or contains control bytes".into());
        }
        let candidate = parent.join(value);
        oa_sealed::refuse(&candidate)?;
        Ok(candidate)
    };
    let mut config = None;
    let mut terrain_dir = None;
    let mut dof_files = Vec::new();
    let mut metar_files = Vec::new();
    let mut chart = None;
    let mut cifp = None;
    for (index, line) in lines.enumerate() {
        if index >= 66 || line.len() > 1100 {
            return Err("MSAW manifest row/byte budget exceeded".into());
        }
        let fields: Vec<_> = line.split('\t').collect();
        match fields.as_slice() {
            ["CONFIG", name] if config.is_none() => config = Some(resolve(name)?),
            ["TERRAIN", name] if terrain_dir.is_none() => terrain_dir = Some(resolve(name)?),
            ["DOF", name] if dof_files.len() < 32 => {
                let candidate = resolve(name)?;
                if dof_files.contains(&candidate) {
                    return Err("duplicate DOF input".into());
                }
                dof_files.push(candidate);
            }
            ["CHART", sha256_hex, name] if chart.is_none() => {
                if sha256_hex.len() != 64
                    || !sha256_hex
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    return Err("CHART digest is not 64 lower-case hex digits".into());
                }
                chart = Some(ChartSource {
                    path: resolve(name)?,
                    sha256_hex: (*sha256_hex).to_owned(),
                });
            }
            ["CIFP", sha256_hex, name] if cifp.is_none() => {
                if sha256_hex.len() != 64
                    || !sha256_hex
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    return Err("CIFP digest is not 64 lower-case hex digits".into());
                }
                cifp = Some(CifpSource {
                    path: resolve(name)?,
                    sha256_hex: (*sha256_hex).to_owned(),
                });
            }
            ["METAR", received, name] if metar_files.len() < 32 => {
                let received_at_ms = received
                    .parse::<i64>()
                    .map_err(|_| "invalid METAR receipt timestamp")?;
                if received_at_ms > cutoff_ms {
                    return Err("METAR receipt is after first regional cutoff".into());
                }
                let candidate = resolve(name)?;
                if metar_files
                    .iter()
                    .any(|source: &MetarSource| source.path == candidate)
                {
                    return Err("duplicate METAR input".into());
                }
                metar_files.push(MetarSource {
                    path: candidate,
                    received_at_ms,
                });
            }
            _ => {
                return Err(format!(
                    "invalid or duplicate MSAW manifest row {}",
                    index + 2
                ))
            }
        }
    }
    let paths = RegionalDataPaths {
        config: config.ok_or("MSAW configuration is required")?,
        terrain_dir,
        dof_files,
        metar_files,
        chart,
        cifp,
    };
    let data = load_regional_data(
        &paths,
        RegionalDataLimits::default(),
        WeatherAdmission { cutoff_ms },
    )?;
    Ok((data, oa_sha256::sha256(&bytes)))
}

// A7.2: one cold owned offline composition; subsystem state remains owned by its core.
pub struct RegionalMsaw {
    state: MsawState,
    settings: Settings,
    floors: Option<Floors>,
    qnh: Qnh,
    synthetic: bool,
    provenance_sha256: [u8; 32],
    alerts: AlertLog,
    skips: SkipLog,
    rows: Vec<MsawTrack>,
    samples: Vec<FloorSample>,
    last_ns: Option<i64>,
    max_rows: usize,
    max_points: usize,
    /// The profile's frame ring length, reported; the service has no cycle stop.
    max_cycles: usize,
    cycles: usize,
    failed: bool,
    admitted_cutoff_ms: i64,
    /// Obstacle lines refused while reading the DOF files: those obstacles are missing from the
    /// floor, so MSAW is degraded for the whole session when this is above zero.
    dof_rejected_lines: u64,
    /// Clearance areas refused as malformed when the floors were built: missing from the floor, so
    /// MSAW is degraded for the whole session when this is above zero.
    gtm_areas_refused: u64,
    /// Terrain tiles refused at setup: aircraft over them have no terrain floor, so MSAW shows a
    /// standing notice for the whole session when this is above zero.
    terrain_tiles_not_loaded: u64,
    /// The currency date of each DOF file, to be held against the date of every cycle.
    dof_currencies: Vec<oa_dof::Currency>,
    /// The chart the session loaded, or `None` when it runs with no chart.
    chart: Option<regional::ChartIdentity>,
    /// The CIFP the session loaded, or `None` when it runs without one.
    cifp: Option<regional::CifpIdentity>,
    /// The alert and skip lists a frame handed back, emptied, for the next cycle's frame to fill.
    spare: SpareLists,
}

/// The lists of a cycle's frame, kept for the next. A7.2: cold struct; one per service.
#[derive(Default)]
struct SpareLists {
    open: Vec<Alert>,
    closed: Vec<Alert>,
    skipped: Vec<Skipped>,
}

/// A copy of `rows` in the spare buffer (emptied first), so a cycle allocates no block of its lists'
/// size once a frame has been handed back.
fn copy_into_spare<T: Clone>(spare: &mut Vec<T>, rows: &[T]) -> Vec<T> {
    let mut buffer = std::mem::take(spare);
    buffer.clear();
    buffer.reserve_exact(rows.len());
    buffer.extend_from_slice(rows);
    buffer
}

/// Takes back the lists of a frame its reader has finished with, the larger buffer of each kind.
pub fn regional_msaw_reclaim(service: &mut RegionalMsaw, frame: &mut RegionalMsawFrame) {
    let open = std::mem::take(&mut frame.open);
    if open.capacity() > service.spare.open.capacity() {
        service.spare.open = open;
    }
    let closed = std::mem::take(&mut frame.closed);
    if closed.capacity() > service.spare.closed.capacity() {
        service.spare.closed = closed;
    }
    let skipped = std::mem::take(&mut frame.skipped);
    if skipped.capacity() > service.spare.skipped.capacity() {
        service.spare.skipped = skipped;
    }
}

/// The sizes of the MSAW service's buffers, for the scale tool's memory report. The floors' hash maps
/// are sized from their capacity and entry size (an estimate).
pub(crate) fn memory_rows(service: &RegionalMsaw, rows: &mut crate::scale_memory::Rows) {
    use crate::scale_memory::RUNTIME;
    let b = oa_msaw::msaw_buffers(&service.state);
    rows.vec(RUNTIME, "MSAW corridor index", b.corridors);
    rows.vec(RUNTIME, "MSAW planned tracks", b.plan);
    rows.vec(RUNTIME, "MSAW sample points", b.points);
    rows.vec(RUNTIME, "MSAW accepted rows", b.scratch);
    rows.vec(RUNTIME, "MSAW open alerts", b.open);
    rows.vec(RUNTIME, "MSAW closed-alert log", &service.alerts.items);
    rows.vec(RUNTIME, "MSAW skip log", &service.skips.items);
    rows.vec(RUNTIME, "MSAW bridge rows", &service.rows);
    rows.vec(RUNTIME, "MSAW bridge floor samples", &service.samples);
    if let Some(floors) = &service.floors {
        floors.memory_rows(rows);
    }
    service.qnh.memory_rows(rows);
}

pub(crate) fn checkpoint_clone(service: &RegionalMsaw) -> Result<RegionalMsaw, String> {
    Ok(RegionalMsaw {
        spare: SpareLists::default(),
        state: oa_msaw::msaw_checkpoint(&service.state)
            .ok_or("MSAW state checkpoint allocation refused")?,
        settings: service.settings.clone(),
        floors: match &service.floors {
            Some(floors) => Some(
                floors
                    .checkpoint()
                    .ok_or("MSAW floors checkpoint allocation refused")?,
            ),
            None => None,
        },
        qnh: service
            .qnh
            .checkpoint()
            .ok_or("MSAW QNH checkpoint allocation refused")?,
        synthetic: service.synthetic,
        provenance_sha256: service.provenance_sha256,
        alerts: AlertLog {
            capacity: service.alerts.capacity,
            overflow: service.alerts.overflow,
            items: crate::checkpoint::clone_vec(
                &service.alerts.items,
                service.alerts.items.capacity(),
            )?,
        },
        skips: SkipLog {
            capacity: service.skips.capacity,
            overflow: service.skips.overflow,
            items: crate::checkpoint::clone_vec(
                &service.skips.items,
                service.skips.items.capacity(),
            )?,
        },
        rows: crate::checkpoint::clone_vec(&service.rows, service.rows.capacity())?,
        samples: crate::checkpoint::clone_vec(&service.samples, service.samples.capacity())?,
        last_ns: service.last_ns,
        max_rows: service.max_rows,
        max_points: service.max_points,
        max_cycles: service.max_cycles,
        cycles: service.cycles,
        failed: service.failed,
        admitted_cutoff_ms: service.admitted_cutoff_ms,
        dof_rejected_lines: service.dof_rejected_lines,
        gtm_areas_refused: service.gtm_areas_refused,
        terrain_tiles_not_loaded: service.terrain_tiles_not_loaded,
        dof_currencies: crate::checkpoint::clone_vec(
            &service.dof_currencies,
            service.dof_currencies.capacity(),
        )?,
        chart: service.chart.clone(),
        cifp: service.cifp.clone(),
    })
}

/// The lowest and highest terrain, feet, under a box of degrees (south, north, west, east): `None`
/// for the synthetic terrain and where the terrain read at setup does not cover the box.
pub(crate) fn regional_msaw_terrain_span(
    service: &RegionalMsaw,
    (south, north, west, east): (f64, f64, f64, f64),
) -> Option<(i32, i32)> {
    service
        .floors
        .as_ref()
        .and_then(|floors| floors.terrain_span(south, north, west, east))
}

/// What the floor lookups of the terrain warning did, `None` for the synthetic terrain.
pub(crate) fn regional_msaw_floor_stats(service: &RegionalMsaw) -> Option<floors::FloorStats> {
    service.floors.as_ref().map(|floors| floors.stats)
}

/// The terrain tiles refused at setup, each as `name (reason)`; empty for the synthetic terrain.
pub(crate) fn regional_msaw_refused_tiles(service: &RegionalMsaw) -> Vec<String> {
    service.floors.as_ref().map_or_else(Vec::new, |floors| {
        floors
            .refused_tiles()
            .iter()
            .map(|(name, why)| format!("{name} ({why})"))
            .collect()
    })
}

pub(crate) const fn regional_msaw_row_limit(service: &RegionalMsaw) -> usize {
    service.max_rows
}

/// The open terrain-warning table for the fill monitor: alerts open, its capacity, and the new
/// alerts it has refused since start.
pub(crate) fn regional_msaw_fill(service: &RegionalMsaw) -> crate::fill_monitor::FillSample {
    crate::fill_monitor::FillSample {
        used: oa_msaw::msaw_open_len(&service.state) as u64,
        capacity: service.settings.msaw.max_open as u64,
        refused: oa_msaw::msaw_totals(&service.state).open_full,
    }
}

/// The terrain warnings open now.
pub(crate) fn regional_msaw_open_count(service: &RegionalMsaw) -> usize {
    oa_msaw::msaw_open_len(&service.state)
}

pub(crate) fn regional_msaw_alert_limit(service: &RegionalMsaw) -> usize {
    // `max_tracks` is the per-cycle input bound. Previously open alerts may be retained while
    // a lower-address violation enters that bound, so attachment must reserve the actual open
    // table capacity independently.
    service.settings.msaw.max_open
}

/// Why a cycle failed, published beside the `CycleFailed` reason. A7.2: cold plain value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CycleErrorKind {
    /// The cycle time was not positive and increasing.
    Time,
    /// The input set was admitted after this frame's cutoff.
    Admission,
    /// More rows than the service holds, or more path points than its budget.
    Capacity,
    /// The rows were not distinct and in increasing address order.
    RowOrder,
    /// A pressure or temperature correction could not be represented.
    Correction,
    /// The floor service was absent or failed.
    Floor,
    /// The safety table refused a report.
    Table,
    /// An earlier cycle failed and the service has not been rebuilt.
    Latched,
}

/// The METAR records behind the datum that the parser refused or whose altimeter setting
/// disagreed with the report text.
fn weather_doubt(stats: &qnh::QnhStats) -> u64 {
    stats.metar_refused.saturating_add(stats.altim_disagree)
}

/// The report of a cycle with the weather doubt counted in: a running net with `doubt` records
/// refused or disagreeing reads degraded, `AltimeterRefused`, with that count. A report that is
/// already degraded or unavailable is kept; it is already shown.
fn weather_degraded(report: NetReport, doubt: u64) -> NetReport {
    if doubt > 0 && report == NetReport::Running {
        NetReport::Degraded {
            reason: Reason::AltimeterRefused,
            area: Area::Whole,
            count: u32::try_from(doubt).unwrap_or(u32::MAX),
        }
    } else {
        report
    }
}

/// A cycle error: its kind and the text kept in the frame.
type CycleError = (CycleErrorKind, String);

// A3/C6: bounded cold frame evidence; all rows are copied before the core logs are drained.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionalMsawFrame {
    pub time_ns: i64,
    pub report: NetReport,
    pub stats: Option<CycleStats>,
    pub open: Vec<Alert>,
    pub closed: Vec<Alert>,
    pub skipped: Vec<Skipped>,
    pub provenance_sha256: [u8; 32],
    pub synthetic: bool,
    /// Submitted tracker rows, including missing/stale-altitude rows counted by the core.
    pub submitted_rows: usize,
    /// New alerts refused by the retained open-alert table during this evaluation only.
    pub open_table_refused: u64,
    /// Of this cycle's open-table refusals, those graded caution by the core.
    pub open_table_refused_caution: u64,
    /// Of this cycle's open-table refusals, those graded warning by the core.
    pub open_table_refused_warning: u64,
    pub vfr_service_eligibility_available: bool,
    pub terrain_tiles: Vec<(String, [u8; 32])>,
    pub failure: String,
    /// The kind of the cycle error behind `failure`; `None` when the cycle ran.
    pub failure_kind: Option<CycleErrorKind>,
    pub planned_points: usize,
    pub completed_floor_samples: usize,
    pub evaluation_attempted: bool,
    /// The chart loaded (name, digest, sectors), or `None` when the session runs with no chart.
    pub chart: Option<regional::ChartIdentity>,
    /// Of this cycle's floor samples, those at a point no sector of the chart holds. Zero when
    /// no chart is loaded.
    pub chart_absent: u64,
    /// The CIFP loaded (name, digest, what was made and what was left out by reason), or `None`
    /// when the session runs without one.
    pub cifp: Option<regional::CifpIdentity>,
}

/// CIFP settings need the CIFP the session loaded the corridors from, not silent omission; the
/// margin has no area to widen in a regional session.
pub(crate) fn refuse_unloaded_cifp(settings: &Settings, cifp_loaded: bool) -> Result<(), String> {
    if settings.cifp_area_margin_nm.is_some()
        || (!settings.cifp_airports.is_empty() && !cifp_loaded)
    {
        return Err("automatic CIFP MSAW adaptation requires the corridor-loading adapter".into());
    }
    Ok(())
}

fn assemble(
    settings: Settings,
    floors: Option<Floors>,
    qnh: Qnh,
    provenance_sha256: [u8; 32],
    synthetic: bool,
    max_rows: usize,
    max_cycles: usize,
) -> Result<RegionalMsaw, String> {
    if max_rows == 0 || max_rows > MAX_REGIONAL_MSAW_ROWS {
        return Err("MSAW regional row capacity is outside the configured session envelope".into());
    }
    if max_cycles == 0 || max_cycles > MAX_REGIONAL_MSAW_CYCLES {
        return Err(
            "MSAW regional cycle capacity is outside the configured session envelope".into(),
        );
    }
    if settings.msaw.max_tracks > MAX_REGIONAL_MSAW_CORE_TRACKS
        || settings.msaw.max_open > MAX_REGIONAL_MSAW_OPEN
        || settings.msaw.track_budget > MAX_REGIONAL_MSAW_ROWS
        || settings.msaw.samples > MAX_REGIONAL_MSAW_SAMPLES
        || settings.alert_log_capacity > MAX_REGIONAL_MSAW_LOGS
        || settings.skip_log_capacity > MAX_REGIONAL_MSAW_LOGS
    {
        return Err("MSAW configuration exceeds regional row/sample/log budgets".into());
    }
    // These settings need the corresponding coordinator service, not silent omission.
    if !settings.inhibits.is_empty() || !settings.requests.is_empty() {
        return Err(
            "configured MSAW inhibitions/service requests require an authority adapter".into(),
        );
    }
    let max_points = max_rows
        .checked_mul(settings.msaw.samples)
        .ok_or("MSAW point budget overflow")?;
    let state = msaw_new(&settings.msaw).map_err(str::to_owned)?;
    let alerts = alert_log_new(settings.alert_log_capacity).map_err(str::to_owned)?;
    let skips = skip_log_new(settings.skip_log_capacity).map_err(str::to_owned)?;
    Ok(RegionalMsaw {
        spare: SpareLists::default(),
        state,
        settings,
        floors,
        qnh,
        synthetic,
        provenance_sha256,
        alerts,
        skips,
        rows: Vec::with_capacity(max_rows),
        samples: Vec::with_capacity(max_points),
        last_ns: None,
        max_rows,
        max_points,
        max_cycles,
        cycles: 0,
        failed: false,
        admitted_cutoff_ms: 0,
        dof_rejected_lines: 0,
        gtm_areas_refused: 0,
        terrain_tiles_not_loaded: 0,
        dof_currencies: Vec::new(),
        chart: None,
        cifp: None,
    })
}

pub fn regional_msaw_new(data: RegionalData, max_rows: usize) -> Result<RegionalMsaw, String> {
    regional_msaw_new_for_profile(data, max_rows, crate::surveillance::MAX_FRAMES)
}

pub fn regional_msaw_new_for_profile(
    data: RegionalData,
    max_rows: usize,
    max_cycles: usize,
) -> Result<RegionalMsaw, String> {
    let admitted_cutoff_ms = data.provenance.cutoff_ms;
    let dof_rejected_lines = data.provenance.dof_rejected_lines;
    let gtm_areas_refused = data.provenance.gtm_areas_refused;
    let terrain_tiles_not_loaded = data.provenance.terrain_tiles_refused.len() as u64;
    let dof_currencies = data.provenance.dof_currencies.clone();
    let chart = data.provenance.chart.clone();
    let cifp = data.provenance.cifp.clone();
    refuse_unloaded_cifp(&data.settings, cifp.is_some())?;
    let mut service = assemble(
        data.settings,
        Some(data.floors),
        data.qnh,
        data.provenance.manifest_sha256,
        false,
        max_rows,
        max_cycles,
    )?;
    service.admitted_cutoff_ms = admitted_cutoff_ms;
    service.dof_rejected_lines = dof_rejected_lines;
    service.gtm_areas_refused = gtm_areas_refused;
    service.terrain_tiles_not_loaded = terrain_tiles_not_loaded;
    service.dof_currencies = dof_currencies;
    service.chart = chart;
    service.cifp = cifp;
    Ok(service)
}

/// Explicit public test model: a flat 500-ft floor in the Chicago test box and one synthetic
/// 15-C/1013.25-hPa station at elevation zero, observed at Unix second zero. No FAA inputs.
pub fn regional_msaw_synthetic(max_rows: usize) -> Result<RegionalMsaw, String> {
    regional_msaw_synthetic_for_profile(max_rows, crate::surveillance::MAX_FRAMES)
}

pub fn regional_msaw_synthetic_for_profile(
    max_rows: usize,
    max_cycles: usize,
) -> Result<RegionalMsaw, String> {
    regional_msaw_synthetic_with_limits(max_rows, max_rows, max_rows, max_cycles)
}

/// [`regional_msaw_synthetic_for_profile`] with the open-alert table sized to `open_allowance`
/// (never above `max_rows`) instead of one alert per row. An alert past the table is refused by
/// the core, counted in `open_table_refused` and read as degraded, never dropped silently, so a
/// drawn scope at full track capacity can attach terrain warning.
pub fn regional_msaw_synthetic_for_allowance(
    max_rows: usize,
    open_allowance: usize,
    max_cycles: usize,
) -> Result<RegionalMsaw, String> {
    regional_msaw_synthetic_with_limits(
        max_rows,
        max_rows,
        open_allowance.min(max_rows),
        max_cycles,
    )
}

fn regional_msaw_synthetic_with_limits(
    max_rows: usize,
    max_tracks: usize,
    max_open: usize,
    max_cycles: usize,
) -> Result<RegionalMsaw, String> {
    let config = format!(
        "look_ahead_s=60\nwarning_s=20\nsamples=13\nhysteresis_s=3\ngtm_clearance_ft=500\nobstacle_clearance_ft=500\nmax_tracks={max_tracks}\nmax_open={max_open}\ntrack_budget={max_rows}\nmax_speed_mps=400\nwide_degrade_share=0.2\nnet_stale_limit_s=10\nnet_future_horizon_s=0\nalert_log_capacity=64\nskip_log_capacity=4096\ninhibit_max_duration_s=3600\ninhibit_max_start_ahead_s=0\ninhibit_max_extent_deg=2\napproach_half_width_nm=1\napproach_allowance_ft=100\napproach_min_clearance_ft=100\ndeparture_min_clearance_ft=100\nvelocity_uncertainty_mps=0\nmax_altitude_age_s=5\nstale_hold_s=30\naltitude_loss_degrade_share=0\nterminal_lookahead_s=60\ncapture_heading_deg=10\nno_qnh_allowance_ft=100\nmetar_radius_nm=50\nmetar_max_age_s=3600\nairport_area_nm=5\nairport_area_ceiling_ft_agl=3000\nairport_area_clearance_ft=200\n"
    );
    let settings = config_module::parse_config(&config)?;
    refuse_unloaded_cifp(&settings, false)?;
    let mut qnh = Qnh::from_stations(vec![(41.0, -87.0, vec![(0, 1013.25)])], 50.0, 3600);
    qnh.set_station_weather(0, 0.0, vec![15.0]);
    let mut provenance = b"OA_REGIONAL_SYNTHETIC_MSAW_V1\nflat=500ft\nbox=40,42,-88,-86\nstation=41,-87,0,1013.25,15\n".to_vec();
    provenance.extend_from_slice(config.as_bytes());
    assemble(
        settings,
        None,
        qnh,
        oa_sha256::sha256(&provenance),
        true,
        max_rows,
        max_cycles,
    )
}

#[cfg(test)]
pub(crate) fn regional_msaw_synthetic_with_reported_open_limit_for_test(
    max_rows: usize,
    core_track_limit: usize,
    core_open_limit: usize,
    reported_open_limit: usize,
    max_cycles: usize,
) -> Result<RegionalMsaw, String> {
    let mut service = regional_msaw_synthetic_with_limits(
        max_rows,
        core_track_limit,
        core_open_limit,
        max_cycles,
    )?;
    service.settings.msaw.max_open = reported_open_limit;
    Ok(service)
}

/// Tells the terrain warning that `n` aircraft the tracker lost reached it as no row: its next
/// cycle counts them and reads degraded for missing input (`oa_msaw::msaw_note_lost_input`).
pub(crate) fn regional_msaw_note_lost_input(service: &mut RegionalMsaw, n: u64) {
    oa_msaw::msaw_note_lost_input(&mut service.state, n);
}

/// The start of the open terrain alert of `key`, when it has one.
pub(crate) fn regional_msaw_start_of(service: &RegionalMsaw, key: u32) -> Option<i64> {
    oa_msaw::msaw_open(&service.state)
        .iter()
        .find(|alert| alert.addr == key)
        .map(|alert| alert.start_ns)
}

/// Gives the open terrain alert of the key `old` to the key `new` (OA-MSAW-207).
pub(crate) fn regional_msaw_rename_key(
    service: &mut RegionalMsaw,
    old: u32,
    new: u32,
) -> oa_msaw::MsawRenamed {
    oa_msaw::msaw_rename_key(&mut service.state, old, new)
}

pub fn regional_msaw_net_policy(service: &RegionalMsaw) -> (i64, i64) {
    (
        service.settings.net_stale_limit_ns,
        service.settings.net_future_horizon_ns,
    )
}

fn synthetic_floor(point: &oa_msaw::SamplePoint) -> FloorSample {
    // A conservative rectangular enclosure of the complete query circle. The longitude
    // scale is below the minimum in the supported 40–42N box, so it only enlarges the query.
    let lat = f64::from(point.lat_e7) / 1e7;
    let lon = f64::from(point.lon_e7) / 1e7;
    let radius = f64::from(point.radius_m);
    let covered = radius.is_finite()
        && radius >= 0.0
        && lat - radius / 110_000.0 >= 40.0
        && lat + radius / 110_000.0 <= 42.0
        && lon - radius / 82_000.0 >= -88.0
        && lon + radius / 82_000.0 <= -86.0;
    FloorSample {
        terrain_ft: if covered { 500 } else { FLOOR_NONE },
        obstacle_ft: FLOOR_NONE,
        obstacle_covered: covered,
        mva_ft: FLOOR_NONE,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    }
}

/// The row with its pressure altitude put on the datum of the floors: the altimeter setting, then
/// the cold-temperature correction. A row whose altitude or position cannot be corrected (not
/// finite or out of range) is passed on as it is, for the core to count.
fn correct_row_altitude(
    service: &mut RegionalMsaw,
    time_ns: i64,
    input: MsawTrack,
) -> Result<MsawTrack, CycleError> {
    let mut row = input;
    if !(row.alt_ft.is_finite()
        && f64::from(row.alt_ft).abs() <= oa_msaw::MAX_ABS_ALT_FT
        && row.lat_deg.is_finite()
        && row.lat_deg.abs() <= oa_msaw::MAX_ABS_LAT_DEG
        && row.lon_deg.is_finite()
        && row.lon_deg.abs() <= 180.0)
    {
        return Ok(row);
    }
    let (altitude, missing) = service.qnh.datum_ft(
        row.lat_deg,
        row.lon_deg,
        time_ns / 1_000_000_000,
        f64::from(row.alt_ft),
        service.settings.no_qnh_allowance_ft,
    );
    if !altitude.is_finite() || altitude.abs() > oa_msaw::MAX_ABS_ALT_FT {
        return Err((
            CycleErrorKind::Correction,
            "unrepresentable MSAW datum correction".into(),
        ));
    }
    row.alt_ft = altitude as f32;
    if missing {
        row.flags |= F_QNH_MISSING;
    }
    let (cold_altitude, flag) =
        service
            .qnh
            .cold_ft(row.lat_deg, row.lon_deg, time_ns / 1_000_000_000, altitude);
    if !cold_altitude.is_finite() || cold_altitude.abs() > oa_msaw::MAX_ABS_ALT_FT {
        return Err((
            CycleErrorKind::Correction,
            "unrepresentable MSAW temperature correction".into(),
        ));
    }
    row.alt_ft = cold_altitude as f32;
    row.flags |= match flag {
        1 => F_COLD_CORRECTED,
        2 => F_COLD_UNKNOWN,
        3 => F_COLD_HIGH,
        _ => 0,
    };
    Ok(row)
}

/// Nanoseconds in a UTC day.
const DAY_NS: i64 = 86_400_000_000_000;

/// The shortfalls of the obstacle data on the day of a cycle: the lines refused while reading
/// (saturated to what a count can show) and the number of files that are out of date or not yet in
/// force, the day being the UTC day of `time_ns`.
pub(crate) fn obstacle_data_shortfalls(
    rejected_lines: u64,
    currencies: &[oa_dof::Currency],
    time_ns: i64,
) -> (u32, u32) {
    let day = time_ns.div_euclid(DAY_NS);
    let out_of_date = currencies
        .iter()
        .filter(|c| oa_dof::currency_state(c, day) != oa_dof::CurrencyState::Current)
        .count();
    (
        u32::try_from(rejected_lines).unwrap_or(u32::MAX),
        u32::try_from(out_of_date).unwrap_or(u32::MAX),
    )
}

/// Holds the obstacle data's shortfalls on the MSAW net for the rest of the session: a partly
/// refused obstacle file (the count is the lines refused) and a file out of date for the day of
/// the cycle. They stay once seen, and show beside whatever else the net reports.
fn latch_obstacle_data_reasons(service: &RegionalMsaw, time_ns: i64, states: &mut StateTable) {
    let (rejected, out_of_date) =
        obstacle_data_shortfalls(service.dof_rejected_lines, &service.dof_currencies, time_ns);
    state_latch(states, NetId::Msaw, Reason::ObstacleRejected, rejected);
    state_latch(states, NetId::Msaw, Reason::ObstacleOutOfDate, out_of_date);
}

/// The clearance-area shortfall as the count a net reason carries: the areas refused as malformed,
/// saturated to what a count can show.
pub(crate) fn area_shortfall(refused: u64) -> u32 {
    u32::try_from(refused).unwrap_or(u32::MAX)
}

/// Holds a refused clearance area on the MSAW net for the rest of the session, as an adaptation
/// input that was refused: the area is missing from the floor, which under-protects. Zero is not
/// in force.
fn latch_area_reasons(service: &RegionalMsaw, states: &mut StateTable) {
    state_latch(
        states,
        NetId::Msaw,
        Reason::InputMissing,
        area_shortfall(service.gtm_areas_refused),
    );
}

/// Holds the terrain tiles refused at setup on the MSAW net for the rest of the session: a
/// standing `TERRAIN NOT LOADED` with the number of tiles. Aircraft over them have no terrain
/// floor. Zero is not in force.
fn latch_terrain_tile_reasons(service: &RegionalMsaw, states: &mut StateTable) {
    state_latch(
        states,
        NetId::Msaw,
        Reason::TerrainNotLoaded,
        area_shortfall(service.terrain_tiles_not_loaded),
    );
}

fn evaluate_cycle(
    service: &mut RegionalMsaw,
    time_ns: i64,
    pressure_rows: &[MsawTrack],
    states: &mut StateTable,
    inhibits: &mut InhibitTable,
) -> Result<RegionalMsawFrame, CycleError> {
    if service.last_ns.is_some_and(|last| time_ns <= last) || time_ns <= 0 {
        return Err((
            CycleErrorKind::Time,
            "MSAW cycle time must be positive and increase".into(),
        ));
    }
    // No stop on the cycle count (row w2-66): the service keeps nothing per cycle.
    if time_ns / 1_000_000 < service.admitted_cutoff_ms {
        return Err((
            CycleErrorKind::Admission,
            "MSAW input set was admitted after this frame cutoff".into(),
        ));
    }
    if pressure_rows.len() > service.max_rows {
        return Err((
            CycleErrorKind::Capacity,
            "MSAW row capacity exceeded before evaluation".into(),
        ));
    }
    if pressure_rows.windows(2).any(|rows| {
        rows.first()
            .zip(rows.get(1))
            .is_none_or(|(a, b)| a.addr >= b.addr)
    }) {
        return Err((
            CycleErrorKind::RowOrder,
            "MSAW rows must have distinct increasing full addresses".into(),
        ));
    }
    service.last_ns = Some(time_ns);
    service.cycles = service.cycles.saturating_add(1);
    service.rows.clear();
    service.samples.clear();
    alert_log_clear(&mut service.alerts);
    skip_log_clear(&mut service.skips);
    for &input in pressure_rows {
        let row = correct_row_altitude(service, time_ns, input)?;
        service.rows.push(row);
    }
    msaw_plan(
        &mut service.state,
        time_ns,
        &service.rows,
        &mut service.skips,
    );
    let points = msaw_points(&service.state);
    let planned_points = points.len();
    if points.len() > service.max_points {
        return Err((
            CycleErrorKind::Capacity,
            "MSAW core exceeded the preflight point budget".into(),
        ));
    }
    let chart_absent_before = service
        .floors
        .as_ref()
        .map_or(0, |floors| floors.stats.chart_absent);
    for point in points {
        let sample = if service.synthetic {
            synthetic_floor(point)
        } else {
            service
                .floors
                .as_mut()
                .ok_or((
                    CycleErrorKind::Floor,
                    "MSAW floor service absent".to_owned(),
                ))?
                .floor_at(point)
                .map_err(|error| (CycleErrorKind::Floor, error))?
        };
        service.samples.push(sample);
    }
    let cycle = msaw_evaluate(
        &mut service.state,
        &service.samples,
        &mut service.alerts,
        &mut service.skips,
        states,
        inhibits,
    );
    // A METAR the parser refused, or whose altimeter disagreed with its text, means the settings
    // behind the datum may be incomplete or wrong: the net is not read as running. The count is
    // held on the table with the other standing reasons, so it shows beside them, not behind.
    let doubt = weather_doubt(&service.qnh.stats);
    state_latch(
        states,
        NetId::Msaw,
        Reason::AltimeterRefused,
        u32::try_from(doubt).unwrap_or(u32::MAX),
    );
    let report = weather_degraded(cycle.report, doubt);
    latch_obstacle_data_reasons(service, time_ns, states);
    latch_area_reasons(service, states);
    latch_terrain_tile_reasons(service, states);
    let terrain_tiles = service
        .floors
        .as_ref()
        .map_or_else(Vec::new, |floors| floors.terrain_hashes().to_vec());
    Ok(RegionalMsawFrame {
        time_ns,
        report,
        stats: Some(cycle.stats),
        open_table_refused: cycle.stats.open_full,
        open_table_refused_caution: cycle.stats.open_full_caution,
        open_table_refused_warning: cycle.stats.open_full_warning,
        open: copy_into_spare(&mut service.spare.open, msaw_open(&service.state)),
        closed: copy_into_spare(&mut service.spare.closed, &service.alerts.items),
        skipped: copy_into_spare(&mut service.spare.skipped, &service.skips.items),
        provenance_sha256: service.provenance_sha256,
        synthetic: service.synthetic,
        submitted_rows: pressure_rows.len(),
        vfr_service_eligibility_available: false,
        terrain_tiles,
        failure: String::new(),
        failure_kind: None,
        planned_points,
        completed_floor_samples: service.samples.len(),
        evaluation_attempted: true,
        chart: service.chart.clone(),
        cifp: service.cifp.clone(),
        chart_absent: service.floors.as_ref().map_or(0, |floors| {
            floors
                .stats
                .chart_absent
                .saturating_sub(chart_absent_before)
        }),
    })
}

/// An I/O/provider failure isolates this net. Observed CA, tracking and presentation keep
/// running while MSAW publishes unavailable every cycle; no partial evaluation is called safe.
pub fn regional_msaw_cycle(
    service: &mut RegionalMsaw,
    time_ns: i64,
    pressure_rows: &[MsawTrack],
    states: &mut StateTable,
    inhibits: &mut InhibitTable,
) -> Result<RegionalMsawFrame, String> {
    if time_ns <= 0 || service.last_ns.is_some_and(|last| time_ns <= last) {
        return Err("MSAW report time is not a valid advancing regional cutoff".into());
    }
    alert_log_clear(&mut service.alerts);
    skip_log_clear(&mut service.skips);
    service.samples.clear();
    let attempted = !service.failed;
    let result = if service.failed {
        Err((
            CycleErrorKind::Latched,
            "MSAW service failed; reconstruct before resuming evaluation".to_owned(),
        ))
    } else {
        evaluate_cycle(service, time_ns, pressure_rows, states, inhibits)
    };
    match result {
        Ok(frame) => Ok(frame),
        Err((kind, reason)) => {
            service.failed = true;
            service.last_ns = Some(time_ns);
            if !oa_msaw::msaw_publish_cycle_failed(states, time_ns) {
                return Err("regional safety table refused an MSAW unavailable report".into());
            }
            Ok(RegionalMsawFrame {
                time_ns,
                report: NetReport::Unavailable {
                    reason: oa_safety::net::Reason::CycleFailed,
                },
                stats: None,
                open_table_refused: 0,
                open_table_refused_caution: 0,
                open_table_refused_warning: 0,
                open: copy_into_spare(&mut service.spare.open, msaw_open(&service.state)),
                closed: copy_into_spare(&mut service.spare.closed, &service.alerts.items),
                skipped: copy_into_spare(&mut service.spare.skipped, &service.skips.items),
                provenance_sha256: service.provenance_sha256,
                synthetic: service.synthetic,
                submitted_rows: pressure_rows.len(),
                vfr_service_eligibility_available: false,
                terrain_tiles: service
                    .floors
                    .as_ref()
                    .map_or_else(Vec::new, |floors| floors.terrain_hashes().to_vec()),
                failure: reason,
                failure_kind: Some(kind),
                planned_points: if attempted {
                    msaw_points(&service.state).len()
                } else {
                    0
                },
                completed_floor_samples: service.samples.len(),
                evaluation_attempted: attempted,
                chart: service.chart.clone(),
                chart_absent: 0,
                cifp: service.cifp.clone(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const LEGACY_MAX_ROWS: usize = 32;
    const LEGACY_CORE_TRACKS: usize = 16;
    static NEXT_PROVIDER_FIXTURE: AtomicU64 = AtomicU64::new(1);

    fn track(alt_ft: f32, vrate_fpm: f32) -> MsawTrack {
        MsawTrack {
            lat_deg: 41.0,
            lon_deg: -87.0,
            addr: 0xabc101,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            r95_m: 10.0,
            alt_ft,
            vrate_fpm,
            flags: 0,
            ground: oa_msaw::AIRBORNE,
            alt_age_s: 0.0,
            alt_change_10s_ft: f32::NAN,
            ground_ft: f32::NAN,
        }
    }

    // REQ: OA-REG-011
    #[test]
    fn actual_msaw_uses_datum_altitude_and_escalates_a_known_descent() {
        let mut service = regional_msaw_synthetic(32).unwrap();
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        // Flat terrain 500 + clearance500=1000ft. 1500ft descending600fpm reaches it
        // after50s: caution now, then warning after40s of consistent descent.
        let first = regional_msaw_cycle(
            &mut service,
            2_000_000_000,
            &[track(1500.0, -600.0)],
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert_eq!(first.report, NetReport::Running);
        assert_eq!(first.open.len(), 1);
        assert_eq!(
            first.open[0].alt_ft, 1500.0,
            "cold_ft returns corrected altitude, not a delta"
        );
        assert_eq!(first.open[0].peak, oa_msaw::Grade::Caution);
        assert_eq!(first.open[0].warning_ns, None);
        assert_eq!(first.stats.unwrap().qnh_missing, 0);
        let later = regional_msaw_cycle(
            &mut service,
            42_000_000_000,
            &[track(1100.0, -600.0)],
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert_eq!(later.open[0].peak, oa_msaw::Grade::Warning);
        assert_eq!(later.open[0].warning_ns, Some(42_000_000_000));
        assert_eq!(later.planned_points, later.completed_floor_samples);
        assert!(later.synthetic);
    }

    // A level track squarely inside the covered box has every one of its 13 predicted points
    // checked against terrain: the net marks a track partial only where a point has no coverage,
    // and one outside the box is counted as such, never given a floor.
    // REQ: OA-REG-011, OA-REG-097
    #[test]
    fn a_level_track_inside_coverage_is_checked_at_every_point_and_one_outside_is_partial() {
        let mut service = regional_msaw_synthetic(32).unwrap();
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        let mut inside = track(3000.0, 0.0);
        inside.lat_deg = 41.9;
        inside.lon_deg = -87.9;
        // 250 kt east: 128.6 m/s, 7.7 km in the 60 s look-ahead, still inside the box.
        inside.vel_east_mps = 128.6;
        let mut outside = inside;
        outside.addr = 0xabc102;
        outside.lat_deg = 35.0;
        let frame = regional_msaw_cycle(
            &mut service,
            2_000_000_000,
            &[inside, outside],
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        let stats = frame.stats.unwrap();
        assert_eq!(stats.evaluated, 2);
        assert_eq!(stats.no_coverage, 1, "only the track outside the box");
        assert_eq!(frame.planned_points, 26);
        assert_eq!(frame.completed_floor_samples, 26);
        assert!(frame.open.is_empty());
    }

    // A stationary track's circle is its 10 m position error (0.00009 degree of latitude of the
    // 110,000 m per degree the box check takes), so the north edge of the box (42.0) is met by
    // a track at 41.99991 and by none above it, and the same holds on the other three edges (a
    // circle's 10 m is 0.000122 degree of longitude of the 82,000 m per degree it takes).
    // REQ: OA-REG-011, OA-REG-097
    #[test]
    fn a_stationary_track_is_covered_up_to_one_circle_radius_from_each_edge_of_the_box() {
        let cases = [
            (41.9999, -87.0, 0u64),
            (41.99992, -87.0, 1),
            (40.0001, -87.0, 0),
            (40.00008, -87.0, 1),
            (41.0, -86.0002, 0),
            (41.0, -86.00012, 1),
            (41.0, -87.9998, 0),
            (41.0, -87.99988, 1),
        ];
        for (lat, lon, no_coverage) in cases {
            let mut service = regional_msaw_synthetic(32).unwrap();
            let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
            let mut inhibits = oa_safety::inhibit::inhibits_new();
            let mut at_rest = track(3000.0, 0.0);
            at_rest.lat_deg = lat;
            at_rest.lon_deg = lon;
            let frame = regional_msaw_cycle(
                &mut service,
                2_000_000_000,
                &[at_rest],
                &mut states,
                &mut inhibits,
            )
            .unwrap();
            let stats = frame.stats.unwrap();
            assert_eq!(stats.evaluated, 1, "{lat} {lon}");
            assert_eq!(stats.no_coverage, no_coverage, "{lat} {lon}");
        }
    }

    fn synthetic_violators(count: usize) -> Vec<MsawTrack> {
        (0..count)
            .map(|index| {
                let mut row = track(1500.0, -600.0);
                row.addr = 0xabc101 + u32::try_from(index).unwrap();
                row
            })
            .collect()
    }

    fn allowance_cycle(rows: usize, allowance: usize, violators: usize) -> RegionalMsawFrame {
        let mut service = regional_msaw_synthetic_for_allowance(rows, allowance, 8).unwrap();
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        regional_msaw_cycle(
            &mut service,
            2_000_000_000,
            &synthetic_violators(violators),
            &mut states,
            &mut inhibits,
        )
        .unwrap()
    }

    // Mutation killed: sizing the table to the rows, not the allowance, lets a drawn scope attach
    // a table its marker rows cannot show; a table past the allowance must refuse and say so.
    // REQ: OA-REG-011, OA-DSP-078
    #[test]
    fn allowance_sized_table_holds_exactly_the_allowance_below_at_and_above() {
        let service = regional_msaw_synthetic_for_allowance(32, 4, 8).unwrap();
        assert_eq!(regional_msaw_alert_limit(&service), 4);
        assert_eq!(regional_msaw_row_limit(&service), 32);
        for violators in [3, 4] {
            let frame = allowance_cycle(32, 4, violators);
            assert_eq!(frame.open.len(), violators);
            assert_eq!(frame.open_table_refused, 0);
            assert_eq!(frame.report, NetReport::Running);
        }
        let above = allowance_cycle(32, 4, 5);
        assert_eq!(above.open.len(), 4);
        assert_eq!(above.open_table_refused, 1);
        assert_eq!(above.open_table_refused_caution, 1);
        assert_eq!(above.open_table_refused_warning, 0);
        assert_eq!(above.stats.unwrap().alerts_dropped, 0);
        assert_eq!(
            above.report,
            NetReport::Degraded {
                reason: Reason::BudgetExceeded,
                area: Area::Whole,
                count: 1,
            }
        );
        let many = allowance_cycle(32, 4, 20);
        assert_eq!(many.open.len(), 4);
        assert_eq!(many.open_table_refused, 16);
    }

    // Mutation killed: an allowance above the row capacity must not grow the table past the rows.
    // REQ: OA-REG-011
    #[test]
    fn allowance_never_exceeds_the_row_capacity() {
        let service = regional_msaw_synthetic_for_allowance(8, 9, 8).unwrap();
        assert_eq!(regional_msaw_alert_limit(&service), 8);
        let service = regional_msaw_synthetic_for_allowance(8, 8, 8).unwrap();
        assert_eq!(regional_msaw_alert_limit(&service), 8);
        let service = regional_msaw_synthetic_for_allowance(8, 7, 8).unwrap();
        assert_eq!(regional_msaw_alert_limit(&service), 7);
        let profile = regional_msaw_synthetic_for_profile(8, 8).unwrap();
        assert_eq!(regional_msaw_alert_limit(&profile), 8);
    }

    // REQ: OA-REG-011
    #[test]
    fn missing_coverage_and_old_altitude_are_visible_protection_gaps() {
        let mut service = regional_msaw_synthetic(32).unwrap();
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        let mut outside = track(1500.0, -600.0);
        outside.lat_deg = 43.0;
        let frame = regional_msaw_cycle(
            &mut service,
            2_000_000_000,
            &[outside],
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert_ne!(frame.report, NetReport::Running);
        assert!(frame.stats.unwrap().no_coverage > 0);
        let mut stale = track(1500.0, -600.0);
        stale.alt_age_s = 31.0;
        let frame = regional_msaw_cycle(
            &mut service,
            3_000_000_000,
            &[stale],
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert!(frame.stats.unwrap().alt_stale > 0);
        assert_ne!(frame.report, NetReport::Running);
    }

    // REQ: OA-MSAW-083
    #[test]
    fn weather_doubt_degrades_a_running_net_with_its_count_and_keeps_a_worse_report() {
        // The doubt is the refused records plus the disagreeing ones: 3 + 4 = 7.
        let stats = qnh::QnhStats {
            metar_refused: 3,
            altim_disagree: 4,
            ..Default::default()
        };
        assert_eq!(weather_doubt(&stats), 7);
        assert_eq!(weather_doubt(&qnh::QnhStats::default()), 0);
        let degraded = |count| NetReport::Degraded {
            reason: Reason::AltimeterRefused,
            area: Area::Whole,
            count,
        };
        // No doubt: running stays running. One record: degraded with count 1.
        assert_eq!(weather_degraded(NetReport::Running, 0), NetReport::Running);
        assert_eq!(weather_degraded(NetReport::Running, 1), degraded(1));
        // The largest count the report holds, and one over it, which is held at the largest.
        assert_eq!(
            weather_degraded(NetReport::Running, u64::from(u32::MAX)),
            degraded(u32::MAX)
        );
        assert_eq!(
            weather_degraded(NetReport::Running, u64::from(u32::MAX) + 1),
            degraded(u32::MAX)
        );
        // A report already degraded or unavailable is kept.
        let worse = NetReport::Unavailable {
            reason: Reason::CycleFailed,
        };
        assert_eq!(weather_degraded(worse, 5), worse);
        assert_eq!(weather_degraded(degraded(2), 5), degraded(2));
    }

    // REQ: OA-MSAW-083
    #[test]
    fn a_cycle_over_refused_weather_publishes_degraded_with_the_count() {
        let mut service = regional_msaw_synthetic(LEGACY_MAX_ROWS).unwrap();
        service.qnh.stats.metar_refused = 2;
        service.qnh.stats.altim_disagree = 1;
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        // 2 refused + 1 disagreeing = 3. A synthetic cycle of one healthy track alone is running.
        let frame = regional_msaw_cycle(
            &mut service,
            2_000_000_000,
            &[track(1500.0, 0.0)],
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        let expected = NetReport::Degraded {
            reason: Reason::AltimeterRefused,
            area: Area::Whole,
            count: 3,
        };
        assert_eq!(frame.report, expected);
        assert_eq!(
            oa_safety::net::net_status(&states, &inhibits, NetId::Msaw, 2_000_000_000).state,
            oa_safety::net::NetState::Degraded {
                reason: Reason::AltimeterRefused,
                area: Area::Whole,
                count: 3,
            }
        );
    }

    // REQ: OA-MSAW-082
    #[test]
    fn a_forced_cycle_error_publishes_cycle_failed_with_its_kind_and_stays_latched() {
        let mut service = regional_msaw_synthetic(LEGACY_MAX_ROWS).unwrap();
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        let failed = NetReport::Unavailable {
            reason: oa_safety::net::Reason::CycleFailed,
        };
        // Two rows with addresses 2 then 1 are not in increasing order: kind RowOrder.
        let (mut first, mut second) = (track(1500.0, 0.0), track(1500.0, 0.0));
        (first.addr, second.addr) = (2, 1);
        let frame = regional_msaw_cycle(
            &mut service,
            2_000_000_000,
            &[first, second],
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert_eq!(frame.report, failed);
        assert_eq!(frame.failure_kind, Some(CycleErrorKind::RowOrder));
        assert!(!frame.failure.is_empty());
        assert_eq!(
            oa_safety::net::net_status(
                &states,
                &inhibits,
                oa_safety::net::NetId::Msaw,
                2_000_000_000
            )
            .state,
            oa_safety::net::NetState::Unavailable {
                reason: oa_safety::net::Reason::CycleFailed
            }
        );
        // The latch stays: a valid next cycle is refused with the same reason and the Latched kind.
        let next = regional_msaw_cycle(
            &mut service,
            3_000_000_000,
            &[track(1500.0, 0.0)],
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert_eq!(next.report, failed);
        assert_eq!(next.failure_kind, Some(CycleErrorKind::Latched));
        assert!(!next.evaluation_attempted);
    }

    // REQ: OA-MSAW-082
    #[test]
    fn rows_over_the_capacity_fail_the_cycle_with_the_capacity_kind() {
        // The service holds 32 rows: 33 rows, addresses 1..=33 in order, is one over.
        let mut service = regional_msaw_synthetic(LEGACY_MAX_ROWS).unwrap();
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        let rows: Vec<MsawTrack> = (1..=33)
            .map(|addr| MsawTrack {
                addr,
                ..track(1500.0, 0.0)
            })
            .collect();
        let frame = regional_msaw_cycle(
            &mut service,
            2_000_000_000,
            &rows,
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert_eq!(frame.failure_kind, Some(CycleErrorKind::Capacity));
        // At the capacity (32 rows) a fresh service runs.
        let mut fresh = regional_msaw_synthetic(LEGACY_MAX_ROWS).unwrap();
        let frame = regional_msaw_cycle(
            &mut fresh,
            2_000_000_000,
            &rows[..32],
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert_eq!(frame.failure_kind, None);
    }

    /// The bridge tests assert 32-row and 256-event edges, so they run on the small edge profile.
    fn regional(service: RegionalMsaw) -> crate::runtime::RegionalRuntime {
        let model = crate::cli::synthetic_model().unwrap();
        let sha = oa_sha256::sha256(&oa_airspace::core::snapshot::encode(&model).unwrap());
        let mut runtime = crate::runtime::regional_new_with_profile(
            model,
            sha,
            *b"ZAU1",
            crate::surveillance::SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            crate::runtime::SMALL_EDGE_TEST_PROFILE,
        )
        .unwrap();
        crate::runtime::regional_attach_msaw(&mut runtime, service).unwrap();
        runtime
    }

    /// As [`regional`], on a facility preset with the development values (1300 m, 300 ft), so the
    /// development-settings notice does not take a banner line from what the test looks for.
    fn regional_on_preset(service: RegionalMsaw) -> crate::runtime::RegionalRuntime {
        let model = crate::cli::synthetic_model().unwrap();
        let sha = oa_sha256::sha256(&oa_airspace::core::snapshot::encode(&model).unwrap());
        let mut runtime = crate::runtime::regional_new_with_ca_preset_for_test(
            model,
            sha,
            *b"ZAU1",
            crate::surveillance::SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            &crate::runtime::test_ca_preset_bytes(1300, 300),
        )
        .unwrap();
        crate::runtime::regional_attach_msaw(&mut runtime, service).unwrap();
        runtime
    }

    fn seed_descending_pair(
        runtime: &mut crate::runtime::RegionalRuntime,
    ) -> crate::runtime::RegionalFrame {
        let mut first = pair_receipt(1, 1500);
        first.events[1] = position_for_address(1, 0xabc102, Some(1500), Some(-600), 2);
        crate::runtime::regional_step(runtime, &first).expect("first pair frame is valid");
        let mut second = pair_receipt(2, 1490);
        second.events[1] = position_for_address(2, 0xabc102, Some(1490), Some(-600), 4);
        crate::runtime::regional_step(runtime, &second).expect("second pair frame is valid")
    }

    fn ground_descending_pair(
        runtime: &mut crate::runtime::RegionalRuntime,
    ) -> crate::runtime::RegionalFrame {
        let mut batch = receipt(3, Some(1490));
        batch.events = vec![
            position_for_address(3, 0xabc101, Some(1490), Some(-600), 5),
            position_for_address(3, 0xabc102, Some(1490), Some(-600), 6),
        ];
        // The ground report is stamped after the position of its aircraft: at an equal source
        // time the two resolve to GROUND_UNKNOWN, whichever came first.
        batch.events[1].source_ns -= 100_000_000;
        let mut ground = position_for_address(3, 0xabc102, None, None, 7);
        ground.identity.flight_gufi = 0;
        ground.kind = crate::EventKind::Ground;
        batch.events.push(ground);
        crate::runtime::regional_step(runtime, &batch).expect("grounded pair frame is valid")
    }

    fn cursor_batch(events: Vec<crate::NormalizedEvent>) -> crate::ReceiptBatch {
        let mut cursor = crate::session::session_cursor_new();
        for event in events {
            assert!(crate::session::push_event(&mut cursor, event)
                .expect("same-cutoff normalized input stays ordered")
                .is_none());
        }
        crate::session::flush_receipt_group(&mut cursor)
            .expect("normalized cutoff closes")
            .expect("fixture contains a cutoff")
    }

    // Mutation killed: charging source-only unmatched phases against the rendered frame ceiling
    // prevents the later valid measurement pair from reaching the actual runtime consumer.
    // REQ: OA-RPL-037
    #[test]
    fn more_than_frame_limit_of_source_only_cutoffs_preserves_later_alert_pair() {
        let mut runtime = regional(regional_msaw_synthetic(32).unwrap());
        let source_only_cutoffs = crate::surveillance::MAX_FRAMES + 1;
        let totals_before = crate::runtime::regional_phase_candidate_totals(&runtime);
        let mut last_source_only_rows = 0_u64;
        for index in 0..source_only_cutoffs {
            let second = i64::try_from(index + 1).expect("bounded source-only cutoff ordinal");
            let sequence = u64::try_from(index + 1).expect("bounded source-only sequence");
            let mut unmatched = position_for_address(second, 0xabc103, None, None, sequence);
            unmatched.identity.flight_gufi = 0;
            unmatched.kind = crate::EventKind::GroundUnknown;
            let batch = cursor_batch(vec![unmatched]);
            last_source_only_rows =
                u64::try_from(batch.events.len()).expect("small test batch count fits");
            assert!(crate::runtime::regional_step_optional(&mut runtime, &batch)
                .expect("source-only cutoff is classified transactionally")
                .is_none());
        }
        let totals_after = crate::runtime::regional_phase_candidate_totals(&runtime);
        let last_audit = crate::runtime::regional_last_cutoff_audit(&runtime);
        let expected_last_audit_retained = last_source_only_rows
            .min(u64::try_from(crate::session::MAX_EVENTS_PER_RECEIPT).unwrap());
        assert_eq!(
            last_audit.non_applicable_phase_events,
            last_source_only_rows
        );
        assert_eq!(
            last_audit.non_applicable_phase_audit_retained,
            expected_last_audit_retained
        );
        assert_eq!(
            last_audit.non_applicable_phase_dropped,
            last_source_only_rows - expected_last_audit_retained
        );
        let expected_source_only_total =
            u64::try_from(source_only_cutoffs).unwrap() * last_source_only_rows;
        assert_eq!(
            totals_after.total - totals_before.total,
            expected_source_only_total
        );
        assert_eq!(
            totals_after.audit_retained - totals_before.audit_retained,
            expected_source_only_total
                - u64::try_from(source_only_cutoffs).unwrap()
                    * (last_source_only_rows - expected_last_audit_retained)
        );
        assert_eq!(
            totals_after.dropped - totals_before.dropped,
            u64::try_from(source_only_cutoffs).unwrap()
                * (last_source_only_rows - expected_last_audit_retained)
        );

        let first_second = i64::try_from(source_only_cutoffs + 1)
            .expect("following pair receipt remains representable");
        let first_sequence = u64::try_from(source_only_cutoffs + 1)
            .expect("following pair sequence remains representable");
        let first_receipt_ns = first_second * 1_000_000_000;
        let first_pair = crate::ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: first_receipt_ns,
            source_clock_regressions: 0,
            events: vec![
                position_for_address(
                    first_second,
                    0xabc101,
                    Some(1500),
                    Some(-600),
                    first_sequence,
                ),
                position_for_address(
                    first_second,
                    0xabc102,
                    Some(1500),
                    Some(-600),
                    first_sequence + 1,
                ),
            ],
        };
        assert!(crate::runtime::regional_step_optional(
            &mut runtime,
            &cursor_batch(first_pair.events)
        )
        .expect("first measurement pair cutoff is accepted")
        .is_some());
        let next_second = first_second + 1;
        let next_sequence = first_sequence + 2;
        let next_receipt_ns = next_second * 1_000_000_000;
        let second_pair = crate::ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: next_receipt_ns,
            source_clock_regressions: 0,
            events: vec![
                position_for_address(next_second, 0xabc101, Some(1490), Some(-600), next_sequence),
                position_for_address(
                    next_second,
                    0xabc102,
                    Some(1490),
                    Some(-600),
                    next_sequence + 1,
                ),
            ],
        };
        let frame =
            crate::runtime::regional_step_optional(&mut runtime, &cursor_batch(second_pair.events))
                .expect("second measurement pair cutoff is accepted")
                .expect("a measurement cutoff produces a frame");
        assert!(ca_pair_is_open(&frame, 0xabc101, 0xabc102));
        assert_eq!(frame.phase_candidates_dropped, totals_after.dropped);
    }

    // Mutation killed: unmatched phase rows consume the safety cutoff budget or shift the IDs of
    // a live alert pair and its applicable GroundUnknown clear.
    // REQ: OA-RPL-037
    #[test]
    fn cutoff_budget_ignores_nonapplicable_rows_around_alert_pair_and_valid_clear() {
        let limit = crate::session::MAX_EVENTS_PER_RECEIPT;
        let candidate_counts = [limit, limit + 1, limit * 2];
        for non_applicable_count in candidate_counts {
            let mut runtime = regional(regional_msaw_synthetic(32).unwrap());
            let seeded = seed_descending_pair(&mut runtime);
            assert!(ca_pair_is_open(&seeded, 0xabc101, 0xabc102));
            let grounded = ground_descending_pair(&mut runtime);
            assert!(!ca_pair_is_open(&grounded, 0xabc101, 0xabc102));

            let mut events = Vec::with_capacity(non_applicable_count + 3);
            let first_candidate_sequence = 8_u64;
            for offset in 0..non_applicable_count {
                let sequence = first_candidate_sequence
                    + u64::try_from(offset).expect("bounded phase-candidate offset");
                let mut unmatched = position_for_address(4, 0xabc103, None, None, sequence);
                unmatched.identity.flight_gufi = 0;
                unmatched.kind = crate::EventKind::GroundUnknown;
                events.push(unmatched);
            }
            let safety_sequence = first_candidate_sequence
                + u64::try_from(non_applicable_count).expect("bounded candidate group");
            let mut clear = position_for_address(4, 0xabc102, None, None, safety_sequence);
            clear.identity.flight_gufi = 0;
            clear.kind = crate::EventKind::GroundUnknown;
            let applicable_clears = vec![clear];
            let measurements = vec![
                position_for_address(4, 0xabc101, Some(1490), Some(-600), safety_sequence + 1),
                position_for_address(4, 0xabc102, Some(1490), Some(-600), safety_sequence + 2),
            ];
            let retained_safety_events = measurements.len() + applicable_clears.len();
            let expected_measurement_count =
                u64::try_from(measurements.len()).expect("fixture count fits audit counter");
            let expected_clear_count =
                u64::try_from(applicable_clears.len()).expect("fixture count fits audit counter");
            events.extend(applicable_clears);
            events.extend(measurements);
            let frame = crate::runtime::regional_step_optional(&mut runtime, &cursor_batch(events))
                .expect("bounded mixed cutoff classification succeeds")
                .expect("measurements and applicable clear produce a frame");

            assert_eq!(frame.input.input_events as usize, retained_safety_events);
            assert_eq!(
                frame.cutoff_audit.measurement_events,
                expected_measurement_count
            );
            assert_eq!(frame.cutoff_audit.clear_events, expected_clear_count);
            assert_eq!(
                frame.cutoff_audit.non_applicable_phase_events,
                u64::try_from(non_applicable_count).expect("candidate count fits audit counter")
            );
            let unused_slots = limit - retained_safety_events;
            let expected_audit_retained = non_applicable_count.min(unused_slots);
            assert_eq!(
                frame.cutoff_audit.non_applicable_phase_audit_retained,
                u64::try_from(expected_audit_retained).expect("audit slots fit counter")
            );
            assert_eq!(
                frame.cutoff_audit.non_applicable_phase_dropped,
                u64::try_from(non_applicable_count - expected_audit_retained)
                    .expect("dropped count fits counter")
            );
            assert_eq!(
                frame.phase_candidates_dropped,
                u64::try_from(non_applicable_count - expected_audit_retained)
                    .expect("dropped candidate count fits audit counter")
            );
            assert_eq!(
                frame.surveillance.ground_transitions_unmatched,
                u64::try_from(non_applicable_count).expect("candidate count fits audit counter")
            );
            assert_eq!(
                frame.surveillance.tracker_stats.applied
                    - grounded.surveillance.tracker_stats.applied,
                expected_measurement_count
            );
            assert!(ca_pair_is_open(&frame, 0xabc101, 0xabc102));
        }
    }

    // Mutation killed: an over-budget cutoff is found only after earlier POS items were applied,
    // leaving partial tracker, causality, or alert state visible to the next valid clear frame.
    // The pre-pass refuses it before the first item, so nothing needs rolling back.
    // REQ: OA-RPL-037
    #[test]
    fn over_budget_cutoff_is_trimmed_to_its_budget_and_the_valid_clear_continues() {
        let mut aborted = regional(regional_msaw_synthetic(32).unwrap());
        let mut control = regional(regional_msaw_synthetic(32).unwrap());
        let aborted_seed = seed_descending_pair(&mut aborted);
        let control_seed = seed_descending_pair(&mut control);
        assert!(ca_pair_is_open(&aborted_seed, 0xabc101, 0xabc102));
        assert!(ca_pair_is_open(&control_seed, 0xabc101, 0xabc102));
        let prior = ground_descending_pair(&mut aborted);
        let control_prior = ground_descending_pair(&mut control);
        assert!(!ca_pair_is_open(&prior, 0xabc101, 0xabc102));
        assert!(!ca_pair_is_open(&control_prior, 0xabc101, 0xabc102));

        let limit = crate::session::MAX_EVENTS_PER_RECEIPT;
        let first_sequence = 8_u64;
        let events = (0..=limit)
            .map(|offset| {
                let sequence = first_sequence
                    + u64::try_from(offset).expect("bounded over-budget position offset");
                position_for_address(4, 0xabc102, Some(1490), Some(-600), sequence)
            })
            .collect();
        let oversized = cursor_batch(events);
        // One row beyond the limit is the source's own excess: the cutoff is taken without it
        // (OA-TRK-451), in both runtimes alike.
        let taken = crate::runtime::regional_step_optional(&mut aborted, &oversized)
            .expect("one row beyond the shared cutoff budget is trimmed, not refused")
            .expect("the trimmed cutoff makes a frame");
        assert_eq!(taken.input.input_events, 256);
        crate::runtime::regional_step_optional(&mut control, &oversized)
            .expect("the control takes the same cutoff")
            .expect("the control makes a frame");
        assert_eq!(
            crate::runtime::regional_phase_candidates_dropped(&aborted),
            crate::runtime::regional_phase_candidates_dropped(&control)
        );

        let clear_sequence =
            first_sequence + u64::try_from(limit + 1).expect("bounded clear sequence");
        let mut clear = position_for_address(5, 0xabc102, None, None, clear_sequence);
        clear.identity.flight_gufi = 0;
        clear.kind = crate::EventKind::GroundUnknown;
        let clear_batch = cursor_batch(vec![clear]);
        let expected_clear_count = u64::try_from(clear_batch.events.len())
            .expect("bounded clear fixture count fits audit counter");
        let actual = crate::runtime::regional_step_optional(&mut aborted, &clear_batch)
            .expect("rollback leaves the original runtime usable")
            .expect("applicable clear produces the continuation frame");
        let expected = crate::runtime::regional_step_optional(&mut control, &clear_batch)
            .expect("control runtime accepts the same valid clear")
            .expect("control clear produces a frame");
        assert_eq!(actual, expected);
        assert_eq!(actual.cutoff_audit.clear_events, expected_clear_count);
        assert!(ca_pair_is_open(&actual, 0xabc101, 0xabc102));
    }

    fn ca_pair_is_open(frame: &crate::runtime::RegionalFrame, left: u32, right: u32) -> bool {
        frame.surveillance.ca_open.iter().any(|alert| {
            (alert.addr_a, alert.addr_b) == (left, right)
                || (alert.addr_a, alert.addr_b) == (right, left)
        })
    }

    fn keep_msaw_peer_healthy(
        runtime: &mut crate::runtime::RegionalRuntime,
        address: u32,
    ) -> crate::runtime::RegionalFrame {
        let mut frame = None;
        for (second, sequence) in [(7, 12), (8, 13), (9, 14)] {
            let mut batch = receipt(second, Some(1480));
            batch.events = vec![position_for_address(
                second,
                address,
                Some(1480),
                Some(-600),
                sequence,
            )];
            frame = Some(
                crate::runtime::regional_step(runtime, &batch)
                    .expect("healthy peer frame remains admissible"),
            );
        }
        frame.expect("three bounded peer frames were produced")
    }

    fn receipt(second: i64, altitude: Option<i32>) -> crate::ReceiptBatch {
        crate::ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: second * 1_000_000_000,
            source_clock_regressions: 0,
            events: vec![crate::NormalizedEvent {
                receipt_ns: second * 1_000_000_000,
                input_receipt_ns: second * 1_000_000_000,
                source_ns: second * 1_000_000_000,
                sequence: second as u64,
                source_message_id: None,
                source: crate::SourceKind::Surveillance,
                identity: crate::Identity {
                    flight_gufi: 0,
                    aircraft_address: 0xabc101,
                },
                centre: *b"ZAU1",
                kind: crate::EventKind::Position {
                    latitude_e7: 410_000_000,
                    longitude_e7: -870_000_000,
                    altitude_ft: altitude,
                    east_mmps: 0,
                    north_mmps: 0,
                    vertical_rate_fpm: Some(-600),
                    track_callsign: None,
                    accuracy: crate::input::PositionAccuracy::FIXED_10M,
                    squawk: None,
                },
            }],
        }
    }

    fn position_for_address(
        second: i64,
        address: u32,
        altitude_ft: Option<i32>,
        vertical_rate_fpm: Option<i32>,
        sequence: u64,
    ) -> crate::NormalizedEvent {
        let mut event = receipt(second, altitude_ft)
            .events
            .into_iter()
            .next()
            .expect("one position fixture event");
        event.sequence = sequence;
        event.identity.aircraft_address = address;
        if let crate::EventKind::Position {
            vertical_rate_fpm: rate,
            ..
        } = &mut event.kind
        {
            *rate = vertical_rate_fpm;
        }
        event
    }

    fn far_position_for_address(
        second: i64,
        address: u32,
        sequence: u64,
    ) -> crate::NormalizedEvent {
        let mut event = position_for_address(second, address, Some(1480), Some(-600), sequence);
        if let crate::EventKind::Position {
            latitude_e7,
            longitude_e7,
            ..
        } = &mut event.kind
        {
            *latitude_e7 = 0;
            *longitude_e7 = 0;
        }
        event
    }

    fn ground_receipt(second: i64, addresses: &[u32]) -> crate::ReceiptBatch {
        let mut batch = receipt(second, None);
        batch.events.clear();
        let first_sequence = second
            .checked_mul(2)
            .and_then(|value| value.checked_sub(1))
            .and_then(|value| u64::try_from(value).ok())
            .expect("positive bounded ground receipt sequence");
        for (index, address) in addresses.iter().copied().enumerate() {
            let sequence = first_sequence
                .checked_add(u64::try_from(index).expect("small ground fixture index"))
                .expect("bounded ground fixture sequence");
            let mut event = position_for_address(second, address, None, None, sequence);
            event.identity.flight_gufi = 0;
            event.kind = crate::EventKind::Ground;
            batch.events.push(event);
        }
        batch
    }

    fn adsb_row_frame(
        receipt_ns: i64,
        sequence: u64,
        row: oa_adsb::Row,
    ) -> crate::recordings_reader::RecordedFrame {
        let mut reports = oa_adsb::Reports::default();
        oa_adsb::reports_push(&mut reports, &row);
        let mut payload = Vec::new();
        oa_adsb::encode_payload(&mut payload, &reports, 0, 1).unwrap();
        crate::recordings_reader::RecordedFrame {
            source: crate::recordings_reader::RecordingSource::Adsb,
            stream_index: 0,
            receipt_ns,
            sequence,
            jms_timestamp_ms: receipt_ns / 1_000_000,
            mono_ns: None,
            oaf_flags: oa_feed::FLAG_BYTES,
            byte_offset: sequence * 128,
            skipped_before: 0,
            kind: oa_feed::Kind::Message,
            payload,
        }
    }

    fn pair_receipt(second: i64, descending_altitude_ft: i32) -> crate::ReceiptBatch {
        let mut batch = receipt(second, Some(descending_altitude_ft));
        let sequence = second
            .checked_mul(2)
            .and_then(|value| value.checked_sub(1))
            .and_then(|value| u64::try_from(value).ok())
            .expect("positive pair receipt sequence");
        batch
            .events
            .first_mut()
            .expect("descending track fixture event")
            .sequence = sequence;
        let second_sequence = sequence
            .checked_add(1)
            .expect("bounded pair receipt sequence");
        batch.events.push(position_for_address(
            second,
            0xabc102,
            Some(20_000),
            Some(0),
            second_sequence,
        ));
        batch
    }

    fn development_provider_data() -> (RegionalData, PathBuf) {
        use crate::msaw_provider::regional::{
            load_regional_data, RegionalDataLimits, RegionalDataPaths, WeatherAdmission,
        };

        let fixture_id = NEXT_PROVIDER_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "oa-regional-msaw-provider-{}-{fixture_id}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("tiles")).unwrap();
        let config = root.join("dev.cfg");
        let config_text = include_str!("../../oa-msaw/testdata/dev.cfg")
            .replace("alert_log_capacity = 262144", "alert_log_capacity = 4096")
            .replace("skip_log_capacity = 262144", "skip_log_capacity = 4096");
        std::fs::write(&config, config_text).unwrap();
        let data = load_regional_data(
            &RegionalDataPaths {
                config,
                terrain_dir: Some(root.join("tiles")),
                dof_files: Vec::new(),
                metar_files: Vec::new(),
                chart: None,
                cifp: None,
            },
            RegionalDataLimits::default(),
            WeatherAdmission { cutoff_ms: 0 },
        )
        .unwrap();
        (data, root)
    }

    fn provider_with_open_limit(
        rows: usize,
        open_limit: usize,
        log_capacity: usize,
    ) -> (RegionalMsaw, PathBuf) {
        let (mut data, root) = development_provider_data();
        data.settings.msaw.max_tracks = rows;
        data.settings.msaw.max_open = open_limit;
        data.settings.msaw.track_budget = rows;
        data.settings.alert_log_capacity = log_capacity;
        data.floors = Floors::with_tiles(
            oa_tiff::TileSet {
                tiles: vec![oa_tiff::Grid {
                    width: 105,
                    height: 105,
                    lon0: -87.5,
                    lat0: 41.5,
                    dlon: 0.01,
                    dlat: 0.01,
                    elev: vec![100.0; 105 * 105],
                    nodata_count: 0,
                    point_registered: false,
                    crs: 4269,
                    vertical_cs: None,
                }],
            },
            Some(floors::ObstacleIndex::from_points(std::iter::empty::<(
                i32,
                i32,
                i32,
            )>())),
            None,
        );
        (regional_msaw_new(data, rows).unwrap(), root)
    }

    fn violating_rows(count: usize) -> Vec<MsawTrack> {
        (0..count)
            .map(|index| {
                let mut row = track(1000.0, -600.0);
                row.addr = 0xabc101 + u32::try_from(index).unwrap();
                row
            })
            .collect()
    }

    // Mutation killed: deriving omission counts from closed/log rows instead of this cycle's
    // core open-table refusal counter loses the 129th live warning at the valid retained cap.
    // REQ: OA-REG-011, OA-DSP-078
    #[test]
    fn provider_open_table_refusal_is_per_frame_and_excludes_closed_episodes() {
        let (mut service, root) = provider_with_open_limit(129, 128, 256);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        let rows = violating_rows(129);

        let first = regional_msaw_cycle(
            &mut service,
            2_000_000_000,
            &rows,
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert_eq!(first.open.len(), 128);
        assert_eq!(first.open_table_refused, 1);
        assert_eq!(first.stats.unwrap().open_full, 1);

        let next = regional_msaw_cycle(
            &mut service,
            3_000_000_000,
            &rows,
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert_eq!(next.open_table_refused, 1);

        let mut closed_total = 0usize;
        for second in 4..=14 {
            // Each cycle receives a fresh snapshot; altitude age is relative to this cutoff.
            let safe_rows: Vec<_> = rows
                .iter()
                .map(|row| MsawTrack {
                    alt_ft: 15_000.0,
                    vrate_fpm: 0.0,
                    alt_age_s: 0.0,
                    ..*row
                })
                .collect();
            let frame = regional_msaw_cycle(
                &mut service,
                second * 1_000_000_000,
                &safe_rows,
                &mut states,
                &mut inhibits,
            )
            .unwrap();
            assert_eq!(frame.open_table_refused, 0);
            assert_eq!(frame.open_table_refused_caution, 0);
            assert_eq!(frame.open_table_refused_warning, 0);
            if second < 14 {
                assert_eq!(frame.open.len(), 128);
            } else {
                assert!(frame.open.is_empty());
            }
            closed_total += frame.closed.len();
        }
        assert_eq!(closed_total, 128);

        let refilled = regional_msaw_cycle(
            &mut service,
            15_000_000_000,
            &rows,
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert_eq!(refilled.open.len(), 128);
        assert_eq!(refilled.open_table_refused, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    // Mutation killed: reporting only the aggregate refusal count hides whether a newly refused
    // episode was warning severity behind a full table of retained cautions.
    // REQ: OA-REG-011, OA-DSP-078
    #[test]
    fn provider_counts_open_table_refusals_by_actual_grade_each_cycle() {
        let (mut service, root) = provider_with_open_limit(129, 128, 256);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        let mut rows = violating_rows(129);
        for row in &mut rows {
            row.alt_ft = 1500.0;
        }

        let caution = regional_msaw_cycle(
            &mut service,
            2_000_000_000,
            &rows,
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        let caution_stats = caution.stats.unwrap();
        assert_eq!(caution.open.len(), 128);
        assert_eq!(caution.open_table_refused, 1);
        assert_eq!(caution.open_table_refused_caution, 1);
        assert_eq!(caution.open_table_refused_warning, 0);
        assert_eq!(caution_stats.open_full, 1);
        assert_eq!(caution_stats.open_full_caution, 1);
        assert_eq!(caution_stats.open_full_warning, 0);

        if let Some(warning) = rows.last_mut() {
            warning.alt_ft = 1000.0;
        }
        for second in [3_i64, 4] {
            let frame = regional_msaw_cycle(
                &mut service,
                second * 1_000_000_000,
                &rows,
                &mut states,
                &mut inhibits,
            )
            .unwrap();
            let stats = frame.stats.unwrap();
            assert_eq!(frame.open.len(), 128);
            assert_eq!(frame.open_table_refused, 1);
            assert_eq!(frame.open_table_refused_caution, 0);
            assert_eq!(frame.open_table_refused_warning, 1);
            assert_eq!(stats.open_full, 1);
            assert_eq!(stats.open_full_caution, 0);
            assert_eq!(stats.open_full_warning, 1);
        }
        let totals = oa_msaw::msaw_totals(&service.state);
        assert_eq!(totals.open_full, 3);
        assert_eq!(totals.open_full_caution, 1);
        assert_eq!(totals.open_full_warning, 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    // Mutation killed: adding alert-log loss to the open-table refusal would report more than
    // the number of newly raised warnings refused by the retained table.
    // REQ: OA-REG-011, OA-DSP-078
    #[test]
    fn provider_log_loss_does_not_inflate_open_table_refusal_count() {
        let (mut service, root) = provider_with_open_limit(130, 128, 1);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        let frame = regional_msaw_cycle(
            &mut service,
            2_000_000_000,
            &violating_rows(130),
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        let stats = frame.stats.unwrap();
        assert_eq!(frame.open.len(), 128);
        assert_eq!(stats.open_full, 2);
        assert_eq!(stats.alerts_dropped, 1);
        assert_eq!(stats.open_full_warning, 2);
        assert_eq!(stats.open_full_caution, 0);
        assert_eq!(frame.open_table_refused, 2);
        assert_eq!(frame.open_table_refused_warning, 2);
        assert_eq!(frame.open_table_refused_caution, 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn legacy_row_capacity_data() -> (RegionalData, PathBuf) {
        let (mut data, root) = development_provider_data();
        data.settings.msaw.max_tracks = LEGACY_CORE_TRACKS;
        data.settings.msaw.max_open = LEGACY_MAX_ROWS;
        data.settings.msaw.track_budget = LEGACY_MAX_ROWS;
        (data, root)
    }

    // Mutation killed: reject the previously valid shared bridge configuration when its input
    // row allowance is larger than the core's independently bounded tracker table.
    // REQ: OA-REG-011
    #[test]
    fn legacy_bridge_accepts_row_capacity_larger_than_core_track_capacity() {
        let (data, root) = legacy_row_capacity_data();
        let mut service = regional_msaw_new(data, LEGACY_MAX_ROWS).unwrap();
        let tracks: Vec<_> = (0..LEGACY_CORE_TRACKS + 1)
            .map(|index| {
                let mut row = track(1500.0, -600.0);
                row.addr = 0xabc101 + u32::try_from(index).unwrap();
                row
            })
            .collect();
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        let frame = regional_msaw_cycle(
            &mut service,
            2_000_000_000,
            &tracks,
            &mut states,
            &mut inhibits,
        )
        .unwrap();

        assert_eq!(frame.submitted_rows, tracks.len());
        let stats = frame.stats.unwrap();
        assert_eq!(
            stats.rows_over_capacity,
            u64::try_from(tracks.len().saturating_sub(LEGACY_CORE_TRACKS)).unwrap()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    // REQ: OA-REG-011
    #[test]
    fn bridge_still_rejects_row_and_core_capacities_over_their_envelopes() {
        assert!(regional_msaw_synthetic_for_profile(
            MAX_REGIONAL_MSAW_ROWS,
            crate::surveillance::MAX_FRAMES
        )
        .is_ok());
        assert!(regional_msaw_synthetic_for_profile(
            MAX_REGIONAL_MSAW_ROWS + 1,
            crate::surveillance::MAX_FRAMES
        )
        .is_err());
        assert_eq!(MAX_REGIONAL_MSAW_ROWS, 12_288);
        assert_eq!(MAX_REGIONAL_MSAW_CORE_TRACKS, 12_288);
        assert_eq!(MAX_REGIONAL_MSAW_OPEN, 12_288);

        let (mut data, root) = development_provider_data();
        data.settings.msaw.max_tracks = MAX_REGIONAL_MSAW_CORE_TRACKS + 1;
        data.settings.msaw.max_open = LEGACY_MAX_ROWS;
        data.settings.msaw.track_budget = LEGACY_MAX_ROWS;
        assert!(regional_msaw_new(data, LEGACY_MAX_ROWS).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    fn bulk_receipt(second: i64, count: u32) -> crate::ReceiptBatch {
        let receipt_ns = second * 1_000_000_000;
        let events = (0..count)
            .map(|index| crate::NormalizedEvent {
                receipt_ns,
                input_receipt_ns: receipt_ns,
                source_ns: receipt_ns,
                sequence: u64::try_from((second - 1) * i64::from(count) + i64::from(index) + 1)
                    .unwrap(),
                source_message_id: None,
                source: crate::SourceKind::Surveillance,
                identity: crate::Identity {
                    flight_gufi: u128::from(index + 1),
                    aircraft_address: 0xabc000 + index,
                },
                centre: *b"ZAU1",
                kind: crate::EventKind::Position {
                    latitude_e7: 410_000_000,
                    longitude_e7: -870_000_000 + i32::try_from(index).unwrap() * 100_000,
                    altitude_ft: Some(10_000),
                    east_mmps: 0,
                    north_mmps: 0,
                    vertical_rate_fpm: Some(0),
                    track_callsign: None,
                    accuracy: crate::input::PositionAccuracy::FIXED_10M,
                    squawk: None,
                },
            })
            .collect();
        crate::ReceiptBatch {
            route_text: Default::default(),
            receipt_ns,
            source_clock_regressions: 0,
            events,
        }
    }

    // Kills the hard-coded 32-row runtime MSAW attachment.
    // REQ: OA-REG-011
    #[test]
    fn recorded_profile_passes_more_than_default_rows_through_provider_path() {
        let track_count = crate::surveillance::MAX_TRACKS + 8;
        let pair_count = track_count * (track_count - 1) / 2;
        let (mut data, root) = development_provider_data();
        // Fixture output limits match the 40-row selected profile; the stock development file
        // intentionally advertises a much larger open-alert capacity.
        data.settings.msaw.max_tracks = track_count;
        data.settings.msaw.max_open = track_count;
        data.settings.msaw.track_budget = track_count;
        let model = crate::cli::synthetic_model().unwrap();
        let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
        let mut profile = crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE;
        profile.surveillance.max_tracks = track_count;
        // Flight evidence/controller views share the same selected offline population. Keeping
        // the default 32-flight cap while raising only surveillance rows refuses this intended
        // over-default provider-path case before MSAW receives its rows.
        profile.max_flights = track_count;
        profile.surveillance.max_frames = crate::surveillance::MAX_FRAMES + 1;
        profile.surveillance.max_open_alerts = pair_count;
        profile.surveillance.max_candidate_pairs = pair_count;
        let mut runtime = crate::runtime::regional_new_with_profile(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            crate::surveillance::SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            profile,
        )
        .unwrap();
        crate::runtime::regional_enable_msaw(&mut runtime, data).unwrap();

        for second in 1..=3 {
            crate::runtime::regional_step(
                &mut runtime,
                &bulk_receipt(second, u32::try_from(track_count).unwrap()),
            )
            .unwrap();
        }
        let batch = bulk_receipt(4, u32::try_from(track_count).unwrap());
        let expected_tracks = batch.events.len();
        let frame = crate::runtime::regional_step(&mut runtime, &batch).unwrap();
        assert_eq!(frame.surveillance.tracks.len(), expected_tracks);
        let msaw = frame.surveillance.msaw.as_ref().unwrap();
        assert_eq!(msaw.submitted_rows, expected_tracks);
        assert!(!msaw.synthetic);
        assert!(msaw.evaluation_attempted);
        let stats = msaw.stats.unwrap();
        assert!(stats.qnh_missing > 0, "absent weather stays flagged");
        assert!(
            stats.no_coverage > 0,
            "empty terrain fixture stays uncovered"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    // Derivation: an MSAW service whose terrain covers the box of a volume with a limit above the
    // ground gives the volume the span of that terrain (100 m is 328 to 329 ft, over a flat grid
    // that covers 40.5 to 41.5 N, 87.5 to 86.5 W); a volume whose box (with the margin) reaches past
    // the grid has none and says so; one in MSL has no note; a synthetic service has no terrain, so
    // the volume stays without any.
    //
    // Kills mutation: the terrain not given to the volumes after the service is attached, given to
    // the wrong volume, or given for a box the terrain does not cover.
    // REQ: OA-REG-011, OA-REG-073
    #[test]
    fn the_terrain_of_an_attached_service_is_set_under_the_volumes_with_a_limit_above_the_ground() {
        use oa_airspace::core::geom::build_area_e7;
        let (mut data, root) = development_provider_data();
        data.settings.msaw.max_tracks = 32;
        data.settings.msaw.max_open = 32;
        data.settings.msaw.track_budget = 32;
        data.floors = Floors::with_tiles(
            oa_tiff::TileSet {
                tiles: vec![oa_tiff::Grid {
                    width: 105,
                    height: 105,
                    lon0: -87.5,
                    lat0: 41.5,
                    dlon: 0.01,
                    dlat: 0.01,
                    elev: vec![100.0; 105 * 105],
                    nodata_count: 0,
                    point_registered: false,
                    crs: 4269,
                    vertical_cs: None,
                }],
            },
            Some(floors::ObstacleIndex::from_points(std::iter::empty::<(
                i32,
                i32,
                i32,
            )>())),
            None,
        );
        let model = crate::cli::synthetic_model().unwrap();
        let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
        let mut runtime = crate::runtime::regional_new_with_profile(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            crate::surveillance::SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE,
        )
        .unwrap();
        let volume = |name: &str, lat_e7: i32, agl: bool| {
            let ring: &[(i32, i32)] = &[
                (lat_e7, -870_000_000),
                (lat_e7, -869_000_000),
                (lat_e7 + 1_000_000, -869_000_000),
                (lat_e7 + 1_000_000, -870_000_000),
            ];
            crate::probe_cycle::SuaVolume {
                designation: name.into(),
                area: build_area_e7(&[ring], 0.0).unwrap(),
                floor_msl_ft: if agl {
                    oa_airspace::core::model::ALT_UNKNOWN
                } else {
                    1_000
                },
                ceiling_msl_ft: 5_000,
                agl: crate::probe_cycle::AglLimits {
                    floor_ft: agl.then_some(500),
                    ceiling_ft: None,
                    terrain_ft: None,
                },
                schedule: crate::probe_cycle::SuaSchedule::Continuous,
                sua_id: None,
                controller: None,
            }
        };
        crate::runtime::regional_set_sua_volumes(
            &mut runtime,
            vec![
                volume("INSIDE", 410_000_000, true),
                volume("MSL", 410_000_000, false),
                volume("EDGE", 414_800_000, true),
            ],
        )
        .unwrap();
        crate::runtime::regional_enable_msaw(&mut runtime, data).unwrap();
        assert_eq!(
            crate::runtime::regional_sua_altitude_notes(&runtime),
            vec![
                (
                    "INSIDE".to_string(),
                    "AGL limit, terrain under the volume spans 328 to 329 ft".to_string()
                ),
                (
                    "EDGE".to_string(),
                    "AGL limit, no terrain loaded under the volume".to_string()
                ),
            ]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    // Mutation killed: use the per-cycle MSAW input limit instead of its retained open-alert cap
    // when reserving the shared rendered marker family.
    // REQ: OA-REG-011, OA-DSP-078
    #[test]
    fn rendered_attachment_uses_retained_open_capacity_not_cycle_track_limit() {
        let attach_with_open_limit = |open_limit| {
            let (mut data, root) = development_provider_data();
            data.settings.msaw.max_tracks = 128;
            data.settings.msaw.max_open = open_limit;
            data.settings.msaw.track_budget = 129;
            let service = regional_msaw_new(data, 129).expect("bounded 129-row MSAW service");
            let model = crate::cli::synthetic_model().expect("public synthetic model");
            let snapshot = oa_airspace::core::snapshot::encode(&model).expect("model encoding");
            let mut profile = crate::runtime::RegionalRunProfile::recorded_peak_rendered();
            profile.max_flights = 128;
            let runtime = crate::runtime::regional_new_with_profile(
                model,
                oa_sha256::sha256(&snapshot),
                *b"ZAU1",
                crate::surveillance::SurveillanceConfig {
                    centre_lat_e7: 410_000_000,
                    centre_lon_e7: -870_000_000,
                    range_nm: 180.0,
                },
                profile,
            )
            .expect("bounded rendered profile");
            std::fs::remove_dir_all(root).expect("remove synthetic provider fixture");
            (runtime, service)
        };

        let (mut fits, service) = attach_with_open_limit(128);
        assert!(crate::runtime::regional_attach_msaw(&mut fits, service).is_ok());
        let mut frame = None;
        for second in 1..=4 {
            frame = Some(
                crate::runtime::regional_step(&mut fits, &bulk_receipt(second, 128))
                    .expect("accepted retained-open limit processes its real confirmation scans"),
            );
        }
        let frame = frame.expect("four provider scans produce a confirmed frame");
        assert!(frame.surveillance.raster_rendered);
        assert_eq!(frame.surveillance.tracks.len(), 128);
        let accepted_msaw = frame.surveillance.msaw.as_ref().unwrap();
        assert_eq!(accepted_msaw.submitted_rows, 128);
        assert!(accepted_msaw.evaluation_attempted);

        let (mut exceeds, service) = attach_with_open_limit(129);
        let error = crate::runtime::regional_attach_msaw(&mut exceeds, service)
            .expect_err("129 retained alerts exceed the presenter family limit");
        assert!(error.contains("open-alert capacity 129 exceeds composed profile allowance 128"));
        let next = crate::runtime::regional_step(&mut exceeds, &receipt(1, None))
            .expect("refused attachment leaves the runtime usable for its first frame");
        assert_eq!(next.sequence, 1);
    }

    // Kills the fixed 512-cycle MSAW bridge limit.
    // REQ: OA-REG-011
    #[test]
    fn selected_profile_may_run_more_than_default_bridge_cycles() {
        let selected_cycles = crate::surveillance::MAX_FRAMES + 1;
        let mut service = regional_msaw_synthetic_for_profile(1, selected_cycles).unwrap();
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        let row = track(15_000.0, 0.0);
        for second in 1..=i64::try_from(selected_cycles).unwrap() {
            regional_msaw_cycle(
                &mut service,
                second * 1_000_000_000,
                &[row],
                &mut states,
                &mut inhibits,
            )
            .unwrap();
        }
        assert_eq!(service.cycles, selected_cycles);
    }

    // REQ: OA-REG-011
    #[test]
    fn horizontal_reports_cannot_refresh_barometric_altitude_freshness() {
        let mut runtime = regional(regional_msaw_synthetic(32).unwrap());
        crate::runtime::regional_step(&mut runtime, &receipt(1, Some(1500))).unwrap();
        let confirmed =
            crate::runtime::regional_step(&mut runtime, &receipt(2, Some(1490))).unwrap();
        assert_eq!(
            confirmed
                .surveillance
                .msaw
                .as_ref()
                .unwrap()
                .stats
                .unwrap()
                .alt_age_unknown,
            0
        );
        let last = crate::runtime::regional_step(&mut runtime, &receipt(40, None)).unwrap();
        assert_eq!(
            last.surveillance.track_measurement_seen_ns,
            Some(40_000_000_000)
        );
        assert!(
            last.surveillance
                .msaw
                .as_ref()
                .unwrap()
                .stats
                .unwrap()
                .alt_stale
                > 0
        );
        assert!(crate::runtime::regional_pixels(&runtime).is_ok());
    }

    // An airborne aircraft without altitude is a track, and MSAW counts it as not monitored for
    // altitude: it is never skipped silently and it feeds the altitude-loss share degrade.
    // REQ: OA-REG-011, OA-MSAW-003, OA-MSAW-069
    #[test]
    fn a_track_without_altitude_is_counted_unmonitored_and_degrades_the_net() {
        let mut runtime = regional(regional_msaw_synthetic(32).unwrap());
        crate::runtime::regional_step(&mut runtime, &receipt(1, None)).unwrap();
        let frame = crate::runtime::regional_step(&mut runtime, &receipt(2, None)).unwrap();
        // One aircraft, two altitude-less reports: one confirmed track with no altitude.
        let surveillance = &frame.surveillance;
        assert_eq!(surveillance.tracks.len(), 1);
        assert_eq!(surveillance.tracks[0].altitude_ft, i32::MIN);
        // The tracker has no baro evidence, so MSAW has no altitude source for it: 1 row.
        assert_eq!(surveillance.msaw_altitude_source_unknown, 1);
        // The scope draws the symbol only: 1 symbol-only target, no data block.
        let traffic = surveillance.traffic_stats.expect("scope rendered");
        assert_eq!(traffic.symbol_only_targets, 1);
        assert_eq!(traffic.altitude_only_blocks + traffic.full_blocks, 0);
        let msaw = surveillance.msaw.as_ref().unwrap();
        let stats = msaw.stats.unwrap();
        // Submitted 1 row; alt_ft is NaN, so it is counted as alt_missing, not dropped.
        assert_eq!(msaw.submitted_rows, 1);
        assert_eq!(stats.alt_missing, 1);
        assert!(msaw
            .skipped
            .iter()
            .any(|skip| skip.addr == 0xabc101 && skip.why == oa_msaw::SkipWhy::AltitudeMissing));
        // airborne = 1 row - 0 ground - 0 bad - 0 over capacity = 1; lost = 1 missing + 0 stale.
        // 1 > share * 1 for any share below 1, so the net reads degraded for missing input.
        assert_eq!(stats.alt_loss, 1);
        assert!(matches!(
            msaw.report,
            NetReport::Degraded {
                reason: oa_safety::net::Reason::InputMissing,
                ..
            }
        ));
    }

    #[test]
    fn msaw_alert_state_survives_mode_withholding_and_recovers_with_fresh_track_data() {
        let mut runtime = regional(regional_msaw_synthetic(32).unwrap());
        crate::runtime::regional_step(&mut runtime, &receipt(1, Some(1500))).unwrap();
        let active = crate::runtime::regional_step(&mut runtime, &receipt(2, Some(1490))).unwrap();
        let active_msaw = active.surveillance.msaw.as_ref().unwrap();
        assert_eq!(
            active.surveillance.msaw_product,
            crate::surveillance::ProductAvailability::Available
        );
        assert!(!active_msaw.open.is_empty());
        let alert_start = active_msaw.open[0].start_ns;

        let outage = crate::runtime::regional_step(
            &mut runtime,
            &crate::ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: 3_000_000_000,
                source_clock_regressions: 0,
                events: vec![crate::NormalizedEvent {
                    receipt_ns: 3_000_000_000,
                    input_receipt_ns: 3_000_000_000,
                    source_ns: 3_000_000_000,
                    sequence: 3,
                    source_message_id: None,
                    source: crate::SourceKind::Surveillance,
                    identity: crate::Identity {
                        flight_gufi: 0,
                        aircraft_address: 0,
                    },
                    centre: *b"ZAU1",
                    kind: crate::EventKind::FeedState {
                        available: false,
                        reason: 0,
                    },
                }],
            },
        )
        .unwrap();
        assert_eq!(
            outage.surveillance.msaw_product,
            crate::surveillance::ProductAvailability::Withheld(
                crate::surveillance::ProductUnavailableReason::SurveillanceFeedUnavailable
            )
        );
        assert!(outage.surveillance.withheld_msaw_records > 0);
        let retained_msaw = outage.surveillance.msaw.as_ref().unwrap();
        assert!(retained_msaw
            .open
            .iter()
            .chain(&retained_msaw.closed)
            .any(|alert| alert.start_ns == alert_start));

        let recovered =
            crate::runtime::regional_step(&mut runtime, &receipt(4, Some(1490))).unwrap();
        assert_eq!(
            recovered.surveillance.msaw_product,
            crate::surveillance::ProductAvailability::Available
        );
    }

    // Kills hardcoded-airborne MSAW projection and GroundUnknown filter/health refresh.
    // REQ: OA-REG-011
    #[test]
    fn explicit_ground_reaches_msaw_and_newer_position_is_ground_unknown() {
        let address_a = 0xabc101;
        let address_b = 0xabc102;
        let mut runtime = regional(regional_msaw_synthetic(32).unwrap());
        let airborne = seed_descending_pair(&mut runtime);
        let prior = airborne.surveillance.msaw.as_ref().unwrap();
        let prior_alert = prior
            .open
            .iter()
            .find(|alert| alert.addr == address_a)
            .expect("descending synthetic track opened an MSAW alert");
        let prior_start = prior_alert.start_ns;
        let prior_target_start = prior
            .open
            .iter()
            .find(|alert| alert.addr == address_b)
            .expect("second descending synthetic track opened an MSAW alert")
            .start_ns;
        let grounded = ground_descending_pair(&mut runtime);
        let msaw = grounded.surveillance.msaw.as_ref().unwrap();
        let stats = msaw.stats.unwrap();
        assert!(
            msaw.evaluation_attempted
                && stats.ground_excluded > 0
                && grounded.surveillance.ca_stats.ground_excluded > 0
        );
        assert!(msaw
            .skipped
            .iter()
            .any(|row| { row.addr == address_b && row.why == oa_msaw::SkipWhy::GroundExcluded }));
        assert!(msaw
            .open
            .iter()
            .any(|alert| { alert.addr == address_a && alert.start_ns == prior_start }));
        assert!(msaw
            .open
            .iter()
            .any(|alert| alert.addr == address_b && alert.start_ns == prior_target_start));
        assert!(msaw.closed.is_empty());

        let grounded_tracks = grounded.surveillance.tracks.clone();
        let tracker_applied = grounded.surveillance.tracker_stats.applied;
        let transport_seen = grounded.surveillance.track_transport_seen_ns;
        let measurement_seen = grounded.surveillance.track_measurement_seen_ns;
        let mut unknown = position_for_address(4, address_b, None, None, 8);
        unknown.identity.flight_gufi = 0;
        unknown.kind = crate::EventKind::GroundUnknown;
        let newer_position = crate::runtime::regional_step(
            &mut runtime,
            &crate::ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: 4_000_000_000,
                source_clock_regressions: 0,
                events: vec![unknown],
            },
        )
        .unwrap();
        let msaw = newer_position.surveillance.msaw.as_ref().unwrap();
        let stats = msaw.stats.unwrap();
        assert!(stats.ground_unknown > 0 && stats.evaluated > 0 && msaw.planned_points > 0);
        assert_eq!(
            newer_position.surveillance.tracker_stats.applied,
            tracker_applied
        );
        assert_eq!(
            newer_position.surveillance.track_transport_seen_ns,
            transport_seen
        );
        assert_eq!(
            newer_position.surveillance.track_measurement_seen_ns,
            measurement_seen
        );
        for address in [address_a, address_b] {
            let prior = grounded_tracks
                .iter()
                .find(|track| track.address == address)
                .unwrap();
            let current = newer_position
                .surveillance
                .tracks
                .iter()
                .find(|track| track.address == address)
                .expect("GroundUnknown retains both accepted tracker rows");
            assert_eq!(current.newest_source_ns, prior.newest_source_ns);
            assert_eq!(
                (current.lat_e7, current.lon_e7),
                (prior.lat_e7, prior.lon_e7)
            );
        }
        assert_eq!(newer_position.surveillance.ca_stats.ground_excluded, 0);
        assert!(ca_pair_is_open(&newer_position, address_a, address_b));
        assert!(
            msaw.open.iter().any(|alert| alert.addr == address_b)
                && msaw
                    .open
                    .iter()
                    .any(|alert| alert.addr == address_a && alert.start_ns == prior_start)
        );

        let mut reverse_tie = ground_receipt(5, &[address_b]);
        reverse_tie.events.push(position_for_address(
            5,
            address_b,
            Some(1480),
            Some(-600),
            10,
        ));
        reverse_tie.events.push(position_for_address(
            5,
            address_a,
            Some(1480),
            Some(-600),
            11,
        ));
        let tied = crate::runtime::regional_step(&mut runtime, &reverse_tie).unwrap();
        let tied_msaw = tied.surveillance.msaw.as_ref().unwrap();
        assert!(tied_msaw.stats.unwrap().ground_unknown > 0);
        assert_eq!(tied.surveillance.ca_stats.ground_excluded, 0);
        assert!(ca_pair_is_open(&tied, address_a, address_b));

        crate::runtime::regional_step(&mut runtime, &ground_receipt(6, &[address_a])).unwrap();
        let final_frame = keep_msaw_peer_healthy(&mut runtime, address_b);
        assert!(final_frame.surveillance.ca_stats.ground_excluded > 0);
        let msaw = final_frame.surveillance.msaw.as_ref().unwrap();
        assert!(
            !msaw.open.iter().any(|alert| alert.addr == address_a),
            "address A remained open: report={:?}, stats={:?}, tracker={:?}, ground={:?}",
            msaw.report,
            msaw.stats,
            final_frame.surveillance.tracker_stats,
            (
                final_frame.surveillance.ground_transitions_applied,
                final_frame.surveillance.ground_transitions_stale,
                final_frame.surveillance.ground_transitions_unmatched,
            ),
        );
        assert!(msaw.closed.iter().any(|alert| {
            alert.addr == address_a
                && alert.start_ns == prior_start
                && alert.end_reason == oa_msaw::END_CLEAR
        }));
    }

    // Kills rejected newer POS retaining ground classification or rewriting the accepted filter.
    // REQ: OA-REG-002
    #[test]
    fn rejected_newer_position_clears_ground_without_rewriting_filter() {
        let address_a = 0xabc101;
        let address_b = 0xabc102;
        let mut runtime = regional(regional_msaw_synthetic(32).unwrap());
        seed_descending_pair(&mut runtime);
        let grounded = ground_descending_pair(&mut runtime);
        let before = *grounded
            .surveillance
            .tracks
            .iter()
            .find(|track| track.address == address_b)
            .expect("grounded target retains its accepted tracker row");

        let mut jump_batch = receipt(4, Some(1490));
        jump_batch.events = vec![far_position_for_address(4, address_b, 8)];
        let jump = crate::runtime::regional_step(&mut runtime, &jump_batch).unwrap();
        assert!(
            jump.surveillance.tracker_stats.jump_rejected
                > grounded.surveillance.tracker_stats.jump_rejected
        );
        assert_eq!(jump.surveillance.measurement_rejections, 1);
        assert_eq!(jump.surveillance.ca_stats.ground_excluded, 0);
        assert!(ca_pair_is_open(&jump, address_a, address_b));
        assert!(
            jump.surveillance
                .msaw
                .as_ref()
                .unwrap()
                .stats
                .unwrap()
                .ground_unknown
                > 0
        );
        let after = jump
            .surveillance
            .tracks
            .iter()
            .find(|track| track.address == address_b)
            .expect("rejected POS leaves the accepted tracker row present");
        assert_eq!(after.newest_source_ns, before.newest_source_ns);
        assert_eq!((after.lat_e7, after.lon_e7), (before.lat_e7, before.lon_e7));
    }

    // Kills treating address/flight identity as the ground epoch: an ordinary admitted ADS-B
    // source-1 row supersedes a prior source-0 ground row through the normalized consumer.
    // REQ: OA-REG-011
    #[test]
    fn later_adsb_source_position_supersedes_ground_through_normalized_consumers() {
        let base_ns = 1_893_456_780_000_000_000i64;
        let address = 0xabc101;
        let first = crate::recordings::test_support::valid_adsb_row(
            base_ns,
            address,
            410_000_000,
            -870_000_000,
        );
        let first = oa_adsb::Row {
            baro_alt_ft: 1_490,
            gs_dkt: 0,
            vrate_fpm: -600,
            ..first
        };
        let second_position = oa_adsb::Row {
            time_ns: base_ns + 1_000_000_000,
            ..first
        };
        let grounded = oa_adsb::Row {
            time_ns: base_ns + 2_000_000_000,
            source: 0,
            flags: oa_adsb::F_GROUND,
            baro_alt_ft: oa_adsb::NONE_I32,
            ..first
        };
        let later_source_position = oa_adsb::Row {
            time_ns: base_ns + 2_000_000_000,
            source: 1,
            ..first
        };
        let mut frames = [
            adsb_row_frame(base_ns, 1, first),
            adsb_row_frame(base_ns + 1_000_000_000, 2, second_position),
            adsb_row_frame(base_ns + 2_000_000_000, 3, grounded),
            adsb_row_frame(base_ns + 3_000_000_000, 4, later_source_position),
        ];
        for (frame, mono_ns) in frames.iter_mut().zip([1, 2, 3, 4]) {
            frame.mono_ns = Some(mono_ns);
        }
        let total_bytes = frames
            .iter()
            .map(|frame| frame.payload.len())
            .sum::<usize>();
        let adapted = crate::recordings::adapt_recorded_frames(
            &frames,
            crate::recordings_reader::RecordingCounts {
                total_decoded_bytes: u64::try_from(total_bytes).unwrap(),
                ..crate::recordings_reader::RecordingCounts::default()
            },
            8,
            *b"ZAU1",
        )
        .unwrap();
        let ground_index = adapted
            .events
            .iter()
            .position(|event| event.kind == crate::EventKind::Ground)
            .unwrap();
        let later_source_index = adapted
            .events
            .iter()
            .position(|event| {
                matches!(event.kind, crate::EventKind::Position { .. })
                    && event.source_ns == base_ns + 2_000_000_000
            })
            .unwrap();
        assert_eq!(adapted.provenance[ground_index].native_source[0], 0);
        assert_eq!(adapted.provenance[later_source_index].native_source[0], 1);
        assert_eq!(
            adapted.events[ground_index].source_ns,
            adapted.events[later_source_index].source_ns
        );
        assert!(
            adapted.events[ground_index].receipt_ns < adapted.events[later_source_index].receipt_ns
        );
        assert!(
            adapted.events[ground_index].sequence < adapted.events[later_source_index].sequence
        );

        let mut runtime = regional(regional_msaw_synthetic(32).unwrap());
        let mut last = None;
        let mut ground_frame = None;
        for receipt_ns in [
            base_ns,
            base_ns + 1_000_000_000,
            base_ns + 2_000_000_000,
            base_ns + 3_000_000_000,
        ] {
            let events = adapted
                .events
                .iter()
                .copied()
                .filter(|event| event.receipt_ns == receipt_ns)
                .collect();
            let frame = crate::runtime::regional_step(
                &mut runtime,
                &crate::ReceiptBatch {
                    route_text: Default::default(),
                    receipt_ns,
                    source_clock_regressions: 0,
                    events,
                },
            )
            .unwrap();
            if receipt_ns == base_ns + 2_000_000_000 {
                ground_frame = Some(frame);
            } else {
                last = Some(frame);
            }
        }
        let ground = ground_frame.unwrap();
        assert_eq!(ground.surveillance.ground_transitions_applied, 1);
        assert!(
            ground
                .surveillance
                .msaw
                .as_ref()
                .unwrap()
                .stats
                .unwrap()
                .ground_excluded
                > 0
        );
        let frame = last.unwrap();
        let stats = frame.surveillance.msaw.as_ref().unwrap().stats.unwrap();
        assert!(
            stats.ground_unknown > 0,
            "later source event did not clear ground: stats={stats:?} events={:?} provenance={:?} tracks={:?} tracker={:?} ground={:?}",
            adapted.events,
            adapted.provenance,
            frame.surveillance.tracks,
            frame.surveillance.tracker_stats,
            frame.surveillance.ca_stats,
        );
        assert_eq!(stats.ground_excluded, 0);
        assert!(frame.surveillance.tracks.iter().any(|track| {
            track.address == address && track.newest_source_ns == base_ns + 2_000_000_000
        }));
    }

    // REQ: OA-REG-012
    #[test]
    fn malformed_terrain_isolates_msaw_while_tracker_ca_and_scope_continue() {
        let directory =
            std::env::temp_dir().join(format!("oa-regional-bad-terrain-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        for name in [
            "USGS_1_n41w088.tif",
            "USGS_1_n41w087.tif",
            "USGS_1_n42w088.tif",
            "USGS_1_n42w087.tif",
        ] {
            std::fs::write(
                directory.join(name),
                b"intentionally malformed synthetic TIFF",
            )
            .unwrap();
        }
        let mut service = regional_msaw_synthetic(32).unwrap();
        service.synthetic = false;
        service.provenance_sha256 =
            oa_sha256::sha256(b"deliberately malformed public synthetic terrain");
        // Setup refuses the malformed tiles by name, before any cycle.
        // The adapted area reaches the tile of cell 40 N, 88 W; a malformed tile no area reaches is
        // refused and counted, and does not stop the start (see the floors tests).
        let mut floors = Floors::new(Some(directory.clone()), None, None);
        floors.set_areas(vec![(floors::Area::Box(40.2, 40.8, -87.8, -87.2), 500)]);
        let refused = floors.prepare_terrain().err().unwrap();
        assert!(refused.contains("USGS_1_n41w088.tif"), "{refused}");
        // Floors that were never prepared fail every cycle by name: a step reads no tile.
        service.floors = Some(floors);
        let mut runtime = regional_on_preset(service);
        crate::runtime::regional_step(&mut runtime, &receipt(1, Some(1500))).unwrap();
        let frame = crate::runtime::regional_step(&mut runtime, &receipt(2, Some(1490))).unwrap();
        assert_eq!(frame.surveillance.tracks.len(), 1);
        assert_eq!(frame.surveillance.ca_stats.tracks, 1);
        assert_eq!(frame.surveillance.displayed, 1);
        let msaw = frame.surveillance.msaw.as_ref().unwrap();
        // The floor service failed (its terrain was not read at setup): the reason is the cycle
        // failure, not a missing input, and the kind of the error is the floor's.
        assert_eq!(
            msaw.report,
            NetReport::Unavailable {
                reason: oa_safety::net::Reason::CycleFailed
            }
        );
        assert_eq!(msaw.failure_kind, Some(CycleErrorKind::Floor));
        assert!(msaw.stats.is_none());
        assert!(
            msaw.failure
                .contains("terrain tiles were not read at setup"),
            "{}",
            msaw.failure
        );
        assert!(frame
            .surveillance
            .warnings
            .iter()
            .any(|line| line.starts_with("MSAW UNAVAILABLE")));
        assert!(crate::runtime::regional_pixels(&runtime).is_ok());
        let continued =
            crate::runtime::regional_step(&mut runtime, &receipt(3, Some(1480))).unwrap();
        assert_eq!(continued.surveillance.tracks.len(), 1);
        let msaw = continued.surveillance.msaw.unwrap();
        assert!(!msaw.evaluation_attempted);
        assert!(msaw.stats.is_none());
        std::fs::remove_dir_all(directory).unwrap();
    }
    const DOF_HEADER_LINES: &str = "LATITUDE     LONGITUDE     OBSTACLE             AGL   AMSL LT ACC MAR FAA          ACTION\r\n\
OAS#      V CO ST CITY             DEG MIN SEC  DEG MIN SEC   TYPE                 HT    HT     H V IND STUDY           JDATE\r\n\
-------------------------------------------------------------------------------------------------------------------------------\r\n";
    const DOF_GOOD_LINE: &str = "01-001307 O US AL DAUPHIN ISLAND   30 10 45.00N 088 04 39.00W RIG                1 00236 00236 R 5 D M 1990ASO01578OE C 2014138 ";

    /// A DOF file with currency date `currency` (`MM/DD/YY`), `good` obstacle lines and `bad`
    /// lines whose latitude is not a number (each one is refused by the parser).
    fn dof_text(currency: &str, good: usize, bad: usize) -> Vec<u8> {
        let mut text = format!("  CURRENCY DATE = {currency}\r\n{DOF_HEADER_LINES}");
        for _ in 0..good {
            text.push_str(DOF_GOOD_LINE);
            text.push_str("\r\n");
        }
        for _ in 0..bad {
            let mut line = DOF_GOOD_LINE.to_string();
            line.replace_range(35..47, "0A 00 00.00N");
            text.push_str(&line);
            text.push_str("\r\n");
        }
        text.into_bytes()
    }

    /// The service of the development configuration over DOF files with the given contents, and
    /// the number of obstacle lines the loader says it refused.
    fn provider_with_dofs(files: &[Vec<u8>]) -> (RegionalMsaw, PathBuf, u64) {
        provider_with_dofs_and_areas(files, 0)
    }

    /// [`provider_with_dofs`] where the loader reported `refused_areas` clearance areas refused.
    fn provider_with_dofs_and_areas(
        files: &[Vec<u8>],
        refused_areas: u64,
    ) -> (RegionalMsaw, PathBuf, u64) {
        use crate::msaw_provider::regional::{
            load_regional_data, RegionalDataLimits, RegionalDataPaths, WeatherAdmission,
        };
        let fixture_id = NEXT_PROVIDER_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "oa-regional-msaw-dof-{}-{fixture_id}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("tiles")).unwrap();
        let config = root.join("dev.cfg");
        let config_text = include_str!("../../oa-msaw/testdata/dev.cfg")
            .replace("alert_log_capacity = 262144", "alert_log_capacity = 4096")
            .replace("skip_log_capacity = 262144", "skip_log_capacity = 4096");
        std::fs::write(&config, config_text).unwrap();
        let mut dof_files = Vec::new();
        for (i, bytes) in files.iter().enumerate() {
            let path = root.join(format!("DOF{i}.DAT"));
            std::fs::write(&path, bytes).unwrap();
            dof_files.push(path);
        }
        let mut data = load_regional_data(
            &RegionalDataPaths {
                config,
                terrain_dir: Some(root.join("tiles")),
                dof_files,
                metar_files: Vec::new(),
                chart: None,
                cifp: None,
            },
            RegionalDataLimits::default(),
            WeatherAdmission { cutoff_ms: 0 },
        )
        .unwrap();
        let rejected = data.provenance.dof_rejected_lines;
        assert_eq!(data.provenance.gtm_areas_refused, 0);
        data.provenance.gtm_areas_refused = refused_areas;
        (regional_msaw_new(data, 4).unwrap(), root, rejected)
    }

    /// The service of the development configuration over a terrain directory holding the given
    /// tile files, each unreadable (so each is refused at setup, none being needed), with the
    /// loader's provenance of the terrain tiles.
    fn provider_with_bad_tiles(
        files: &[Vec<u8>],
        tiles: &[&str],
    ) -> (
        RegionalMsaw,
        PathBuf,
        Vec<(String, &'static str)>,
        Vec<String>,
    ) {
        use crate::msaw_provider::regional::{
            load_regional_data, RegionalDataLimits, RegionalDataPaths, WeatherAdmission,
        };
        let fixture_id = NEXT_PROVIDER_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "oa-regional-msaw-tiles-{}-{fixture_id}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("tiles")).unwrap();
        for name in tiles {
            std::fs::write(root.join("tiles").join(name), b"not a tiff").unwrap();
        }
        let config = root.join("dev.cfg");
        let config_text = include_str!("../../oa-msaw/testdata/dev.cfg")
            .replace("alert_log_capacity = 262144", "alert_log_capacity = 4096")
            .replace("skip_log_capacity = 262144", "skip_log_capacity = 4096");
        std::fs::write(&config, config_text).unwrap();
        let mut dof_files = Vec::new();
        for (i, bytes) in files.iter().enumerate() {
            let path = root.join(format!("DOF{i}.DAT"));
            std::fs::write(&path, bytes).unwrap();
            dof_files.push(path);
        }
        let data = load_regional_data(
            &RegionalDataPaths {
                config,
                terrain_dir: Some(root.join("tiles")),
                dof_files,
                metar_files: Vec::new(),
                chart: None,
                cifp: None,
            },
            RegionalDataLimits::default(),
            WeatherAdmission { cutoff_ms: 0 },
        )
        .unwrap();
        let refused = data.provenance.terrain_tiles_refused.clone();
        let missing = data.provenance.terrain_tiles_missing.clone();
        (regional_msaw_new(data, 4).unwrap(), root, refused, missing)
    }

    /// 2026-09-27, the currency date of `dof_text("09/27/26", ..)`, as days since the epoch: 56
    /// years of 365 days and 14 leap days (1972 to 2024) to 2026-01-01 is 20454, plus 243 days
    /// to 1 September and 26.
    const EFFECTIVE_DAY: i64 = 20_723;

    /// One empty cycle at `t_ns`; the status of the MSAW net then.
    fn msaw_status_at(
        service: &mut RegionalMsaw,
        states: &mut StateTable,
        t_ns: i64,
    ) -> oa_safety::net::NetStatus {
        let mut inhibits = oa_safety::inhibit::inhibits_new();
        regional_msaw_cycle(service, t_ns, &[], states, &mut inhibits).unwrap();
        oa_safety::net::net_status(states, &inhibits, NetId::Msaw, t_ns)
    }

    fn degraded(reason: Reason, count: u32) -> oa_safety::net::NetState {
        oa_safety::net::NetState::Degraded {
            reason,
            area: oa_safety::net::Area::Whole,
            count,
        }
    }

    // REQ: OA-DOF-011
    #[test]
    fn a_partly_rejected_obstacle_file_degrades_msaw_for_the_whole_session() {
        let day = (EFFECTIVE_DAY + 1) * DAY_NS;
        // No line refused: the net runs. (Three good lines, none bad.)
        let (mut service, root, rejected) = provider_with_dofs(&[dof_text("09/27/26", 3, 0)]);
        assert_eq!(rejected, 0);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let status = msaw_status_at(&mut service, &mut states, day);
        assert_eq!(status.state, oa_safety::net::NetState::Running);
        assert!(status.also.is_empty());
        std::fs::remove_dir_all(root).unwrap();
        // One line refused: degraded for the whole session, naming the one line, on every cycle.
        let (mut service, root, rejected) = provider_with_dofs(&[dof_text("09/27/26", 3, 1)]);
        assert_eq!(rejected, 1);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        for k in 0..3 {
            let status = msaw_status_at(&mut service, &mut states, day + k * 1_000_000_000);
            assert_eq!(
                status.state,
                degraded(Reason::ObstacleRejected, 1),
                "cycle {k}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
        // Two files, 2 and 3 lines refused: the count is the 5 lines of both.
        let (mut service, root, rejected) =
            provider_with_dofs(&[dof_text("09/27/26", 1, 2), dof_text("09/27/26", 1, 3)]);
        assert_eq!(rejected, 5);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let status = msaw_status_at(&mut service, &mut states, day);
        assert_eq!(status.state, degraded(Reason::ObstacleRejected, 5));
        std::fs::remove_dir_all(root).unwrap();
    }

    // REQ: OA-REG-101
    #[test]
    fn terrain_tiles_refused_at_setup_show_as_a_standing_notice_counted_at_zero_one_and_many() {
        let day = (EFFECTIVE_DAY + 1) * DAY_NS;
        let files = [dof_text("09/27/26", 1, 0)];
        // None refused: the provenance is empty and the net runs.
        let (mut service, root, refused, _) = provider_with_bad_tiles(&files, &[]);
        assert!(refused.is_empty());
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let status = msaw_status_at(&mut service, &mut states, day);
        assert_eq!(status.state, oa_safety::net::NetState::Running);
        assert_eq!(status.also.count(Reason::TerrainNotLoaded), 0);
        std::fs::remove_dir_all(root).unwrap();
        // One refused: the start goes ahead, the tile is named, and the notice stands on every cycle.
        let (mut service, root, refused, _) =
            provider_with_bad_tiles(&files, &["USGS_1_n41w088.tif"]);
        assert_eq!(refused, [("USGS_1_n41w088.tif".to_string(), "unreadable")]);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        for k in 0..3 {
            let status = msaw_status_at(&mut service, &mut states, day + k * 1_000_000_000);
            assert_eq!(
                status.state,
                degraded(Reason::TerrainNotLoaded, 1),
                "cycle {k}"
            );
        }
        // The count carries through a checkpoint copy of the service.
        assert_eq!(
            checkpoint_clone(&service).unwrap().terrain_tiles_not_loaded,
            1
        );
        std::fs::remove_dir_all(root).unwrap();
        // Three refused: the count is shown, and beside refused obstacle lines both show.
        let files = [dof_text("09/27/26", 1, 2)];
        let (mut service, root, refused, _) = provider_with_bad_tiles(
            &files,
            &[
                "USGS_1_n41w088.tif",
                "USGS_1_n42w088.tif",
                "USGS_1_n43w088.tif",
            ],
        );
        assert_eq!(refused.len(), 3);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let status = msaw_status_at(&mut service, &mut states, day);
        assert_eq!(status.state, degraded(Reason::ObstacleRejected, 2));
        assert_eq!(status.also.count(Reason::TerrainNotLoaded), 3);
        std::fs::remove_dir_all(root).unwrap();
    }

    // REQ: OA-MSAW-091
    #[test]
    fn a_refused_clearance_area_degrades_msaw_for_the_whole_session_and_none_does_not() {
        let day = (EFFECTIVE_DAY + 1) * DAY_NS;
        let files = [dof_text("09/27/26", 1, 0)];
        // None refused: the net runs.
        let (mut service, root, _) = provider_with_dofs_and_areas(&files, 0);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let status = msaw_status_at(&mut service, &mut states, day);
        assert_eq!(status.state, oa_safety::net::NetState::Running);
        assert!(status.also.is_empty());
        std::fs::remove_dir_all(root).unwrap();
        // One refused: degraded, naming the one area, on every cycle.
        let (mut service, root, _) = provider_with_dofs_and_areas(&files, 1);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        for k in 0..3 {
            let status = msaw_status_at(&mut service, &mut states, day + k * 1_000_000_000);
            assert_eq!(status.state, degraded(Reason::InputMissing, 1), "cycle {k}");
        }
        // The count carries through a checkpoint copy of the service.
        let copy = checkpoint_clone(&service).unwrap();
        assert_eq!(copy.gtm_areas_refused, 1);
        std::fs::remove_dir_all(root).unwrap();
        // Several refused: the count is shown. Beside refused obstacle lines both show.
        let files = [dof_text("09/27/26", 1, 2)];
        let (mut service, root, _) = provider_with_dofs_and_areas(&files, 3);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let status = msaw_status_at(&mut service, &mut states, day);
        assert_eq!(status.state, degraded(Reason::InputMissing, 3));
        assert_eq!(status.also.count(Reason::ObstacleRejected), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_area_shortfall_saturates_to_a_count() {
        let max = u64::from(u32::MAX);
        assert_eq!(area_shortfall(0), 0);
        assert_eq!(area_shortfall(1), 1);
        assert_eq!(area_shortfall(max - 1), u32::MAX - 1);
        assert_eq!(area_shortfall(max), u32::MAX);
        assert_eq!(area_shortfall(max + 1), u32::MAX);
        assert_eq!(area_shortfall(u64::MAX), u32::MAX);
    }

    // REQ: OA-DOF-013
    #[test]
    fn an_obstacle_file_is_out_of_date_the_day_after_56_days_and_before_it_is_in_force() {
        let out_of_date = degraded(Reason::ObstacleOutOfDate, 1);
        let check = |t_ns: i64, state: oa_safety::net::NetState| {
            let (mut service, root, _) = provider_with_dofs(&[dof_text("09/27/26", 1, 0)]);
            let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
            let status = msaw_status_at(&mut service, &mut states, t_ns);
            assert_eq!(status.state, state, "t = {t_ns}");
            std::fs::remove_dir_all(root).unwrap();
        };
        let running = oa_safety::net::NetState::Running;
        let first_of = |day: i64| day * DAY_NS;
        // The day before the effective date, to the last nanosecond: not yet in force. The
        // effective day from its first nanosecond: current.
        check(first_of(EFFECTIVE_DAY) - 1, out_of_date);
        check(first_of(EFFECTIVE_DAY), running);
        // Day 56 after it is current to its last nanosecond; day 57 is out of date from its first.
        check(first_of(EFFECTIVE_DAY + 56) + 1, running);
        check(first_of(EFFECTIVE_DAY + 57) - 1, running);
        check(first_of(EFFECTIVE_DAY + 57), out_of_date);
        check(first_of(EFFECTIVE_DAY + 57) + 1, out_of_date);
        // Once out of date it stays so for the session, with the other net state beside it.
        let (mut service, root, _) = provider_with_dofs(&[dof_text("09/27/26", 1, 0)]);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let day57 = first_of(EFFECTIVE_DAY + 57);
        assert_eq!(
            msaw_status_at(&mut service, &mut states, day57).state,
            out_of_date
        );
        let later = msaw_status_at(&mut service, &mut states, day57 + 1_000_000_000);
        assert_eq!(later.state, out_of_date);
        std::fs::remove_dir_all(root).unwrap();
        // Two files, one current (effective 2026-11-22, day 56 after the first) and one not: one
        // file is out of date, and a file refused lines and out of date show together.
        let (mut service, root, _) =
            provider_with_dofs(&[dof_text("09/27/26", 1, 1), dof_text("11/22/26", 1, 0)]);
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let status = msaw_status_at(&mut service, &mut states, first_of(EFFECTIVE_DAY + 57));
        assert_eq!(status.state, degraded(Reason::ObstacleRejected, 1));
        assert_eq!(status.also.count(Reason::ObstacleOutOfDate), 1);
        assert_eq!(status.also.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    // REQ: OA-DOF-013
    #[test]
    fn the_shortfalls_of_the_obstacle_data_are_counted_by_file_and_saturate() {
        let c = |year, month, day| oa_dof::Currency { year, month, day };
        let eff = c(2026, 9, 27);
        let later = c(2026, 11, 22);
        let day = |d: i64| d * DAY_NS;
        // No files: nothing out of date.
        assert_eq!(
            obstacle_data_shortfalls(0, &[], day(EFFECTIVE_DAY + 1000)),
            (0, 0)
        );
        // Both files current at the first file's day 56 (the second is effective that day).
        assert_eq!(
            obstacle_data_shortfalls(0, &[eff, later], day(EFFECTIVE_DAY + 56)),
            (0, 0)
        );
        // At day 57 the first is out of date; at the second's day 57 both are.
        assert_eq!(
            obstacle_data_shortfalls(0, &[eff, later], day(EFFECTIVE_DAY + 57)),
            (0, 1)
        );
        assert_eq!(
            obstacle_data_shortfalls(0, &[eff, later], day(EFFECTIVE_DAY + 56 + 57)),
            (0, 2)
        );
        // The second is not yet in force the day before its date (day 55 of the first).
        assert_eq!(
            obstacle_data_shortfalls(0, &[eff, later], day(EFFECTIVE_DAY + 55)),
            (0, 1)
        );
        // Negative times fall on the day before the epoch: the file is not yet in force.
        assert_eq!(obstacle_data_shortfalls(0, &[eff], -1), (0, 1));
        // The refused-line count is shown to what a count holds.
        let max = u64::from(u32::MAX);
        assert_eq!(obstacle_data_shortfalls(max - 1, &[], 0), (u32::MAX - 1, 0));
        assert_eq!(obstacle_data_shortfalls(max, &[], 0), (u32::MAX, 0));
        assert_eq!(obstacle_data_shortfalls(max + 1, &[], 0), (u32::MAX, 0));
        assert_eq!(obstacle_data_shortfalls(u64::MAX, &[], 0), (u32::MAX, 0));
    }
    // REQ: OA-MSAW-083, OA-DOF-011
    #[test]
    fn refused_weather_shows_beside_refused_obstacle_lines_not_instead_of_them() {
        let (mut service, root, rejected) = provider_with_dofs(&[dof_text("09/27/26", 2, 1)]);
        assert_eq!(rejected, 1);
        // 2 refused METAR records and 1 disagreeing altimeter: weather doubt 3.
        service.qnh.stats.metar_refused = 2;
        service.qnh.stats.altim_disagree = 1;
        let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
        let t_ns = (EFFECTIVE_DAY + 1) * DAY_NS;
        let status = msaw_status_at(&mut service, &mut states, t_ns);
        // The lower reason code is named first; the other is beside it with its own count.
        assert_eq!(status.state, degraded(Reason::AltimeterRefused, 3));
        assert_eq!(status.also.count(Reason::ObstacleRejected), 1);
        assert_eq!(status.also.len(), 1);
        // It stays on the next cycle even though the report of that cycle is running again.
        let next = msaw_status_at(&mut service, &mut states, t_ns + 1_000_000_000);
        assert_eq!(next.state, degraded(Reason::AltimeterRefused, 3));
        assert_eq!(next.also.count(Reason::ObstacleRejected), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
