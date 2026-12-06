//! Drives the network-profile fusion over a capture's plots, with or without its ADS-B reports.
//! Shell (B1, B3). The profile is the one `crates/oa-track/tests/network_capacity.rs` runs
//! (`capacity_fusion`): the network fusion, registration off, the radars-split detector flagging.

use crate::reader::{AdsReport, Calib, Capture, PpbPlot};
use crate::sites::SiteFit;
use oa_track::fusion::{
    fusion_adoptions, fusion_adsb, fusion_advance, fusion_assign_log, fusion_clear_adoptions,
    fusion_config, fusion_finish, fusion_new_network, fusion_plots_for_sensor, fusion_registration,
    fusion_set_addr_adopt, fusion_stats, fusion_tracker_config, Fusion, FusionError, FusionStats,
};
use oa_track::radar::{RadarPlot, RadarSite};
use oa_track::{
    output_clear, output_new_with_meas, to_e7, Measurement, TrackOutput, DEFAULT_CONFIG, NONE_I32,
    NO_IDENT,
};
use std::collections::HashMap;

const NS: i64 = 1_000_000_000;
/// How often the run reads and empties the adoption record, in seconds.
const DRAIN_S: i64 = 60;
/// How far the advance trails the newest plot with registration on: 3 s of time offset and a second.
const HOLD_NS: i64 = 4 * NS;
/// Rows the fusion's own output buffer holds between two advances.
const STEP_OUT_ROWS: usize = 1 << 18;
/// Tracks the table holds, as the capacity runs (`capacity_fusion`).
pub const MAX_TRACKS: usize = 12_288;
/// Sensor identifier given to the ADS-B reports.
pub const ADSB_SENSOR: u16 = 1000;
/// Position sigma given to an ADS-B report, metres: the file's latitude and longitude are whole
/// seconds (31 m), so a uniform error of that width, rounded up.
pub const ADSB_SIGMA_M: f64 = 20.0;

/// What a run produced. A7.2: cold, one per run.
pub struct RunResult {
    /// Every row the fusion wrote, in order.
    pub out: TrackOutput,
    /// Plot to radar: the radar ordinal (index in `sites`) of the plot a row's newest applied
    /// measurement came from, by `(time ns, key)`.
    pub plot_radar: HashMap<(i64, u32), u16>,
    pub assign_logged: usize,
    pub stats: FusionStats,
    pub radar_plots_offered: u64,
    pub adsb_offered: u64,
    pub first_ns: i64,
    pub last_ns: i64,
    /// Every address adoption and retirement the fusion recorded.
    pub adoptions: Vec<oa_track::fusion::AdoptRecord>,
    /// Each radar's registration estimate at the end (all zero with registration off).
    pub registration: Vec<RegSummary>,
}

/// A radar's registration estimate and what the estimator did. Plain data (A1).
#[derive(Debug, Clone, Copy, Default)]
pub struct RegSummary {
    pub range_m: f64,
    pub az_deg: f64,
    pub sigma_range_m: f64,
    pub sigma_az_deg: f64,
    pub used: u64,
    pub rejected: u64,
    pub building: u64,
    pub inconsistent: u64,
    pub resets: u64,
    pub suspect_events: u64,
    /// The time offset in use and the fit's own, seconds, the fit's standard deviation, the scope
    /// warning, and how often the range and azimuth estimates were cleared for the offset.
    pub time_s: f64,
    pub time_fit_s: f64,
    pub time_sigma_s: f64,
    pub warn: bool,
    pub time_restarts: u64,
}

fn adsb_measurement(r: &AdsReport) -> Option<Measurement> {
    // The file carries no NACp. The registration estimator takes a reference only when its
    // sigma is inside the NACp 9 bound (about 12 m), so a run with registration on says the
    // reports are that good (`OA_PPB_ADSB_SIGMA_M`, metres).
    let sigma = std::env::var("OA_PPB_ADSB_SIGMA_M")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(ADSB_SIGMA_M);
    let var = (sigma * sigma) as f32;
    Some(Measurement {
        toa_ns: r.time_ns,
        pos_cov_m2: [var, 0.0, var],
        vel_cov_m2s2: [0.0; 3],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7: to_e7(r.lat_deg)?,
        lon_e7: to_e7(r.lon_deg)?,
        alt_ft: if r.alt_ft == oa_track::radar::NONE_ALT {
            NONE_I32
        } else {
            r.alt_ft
        },
        vrate_fpm: NONE_I32,
        addr: r.icao,
        alt_quant_ft: 100,
        sensor: ADSB_SENSOR,
        ident: if r.mode_a == oa_track::radar::NONE_CODE {
            NO_IDENT
        } else {
            r.mode_a
        },
        flags: 0,
        category: 0,
        vel_lag_s: 0.0,
    })
}

/// Appends every row of `src` to `dst`.
fn append(dst: &mut TrackOutput, src: &TrackOutput) {
    dst.t_ns.extend_from_slice(&src.t_ns);
    dst.addr.extend_from_slice(&src.addr);
    dst.ident.extend_from_slice(&src.ident);
    dst.ident_ns.extend_from_slice(&src.ident_ns);
    dst.ident_conflict.extend_from_slice(&src.ident_conflict);
    dst.lat_e7.extend_from_slice(&src.lat_e7);
    dst.lon_e7.extend_from_slice(&src.lon_e7);
    dst.vel_east_mps.extend_from_slice(&src.vel_east_mps);
    dst.vel_north_mps.extend_from_slice(&src.vel_north_mps);
    dst.pos_cov_m2.extend_from_slice(&src.pos_cov_m2);
    dst.vel_cov_m2s2.extend_from_slice(&src.vel_cov_m2s2);
    dst.turn_rate_rps.extend_from_slice(&src.turn_rate_rps);
    dst.alt_ft.extend_from_slice(&src.alt_ft);
    dst.alt_var_ft2.extend_from_slice(&src.alt_var_ft2);
    dst.vrate_fpm.extend_from_slice(&src.vrate_fpm);
    dst.vrate_var_fps2.extend_from_slice(&src.vrate_var_fps2);
    dst.mu_h.extend_from_slice(&src.mu_h);
    dst.mu_v.extend_from_slice(&src.mu_v);
    dst.flags.extend_from_slice(&src.flags);
    dst.meas_ns.extend_from_slice(&src.meas_ns);
    dst.capacity = dst.t_ns.len();
}

/// An empty output table that grows as rows are appended.
fn growing_output() -> TrackOutput {
    let mut o = output_new_with_meas(0);
    o.capacity = 0;
    o
}

/// The network fusion of the capacity runs.
pub fn network_fusion(sites: &[RadarSite]) -> Result<Fusion, FusionError> {
    let mut tc = fusion_tracker_config(&DEFAULT_CONFIG, sites);
    tc.out_capacity = STEP_OUT_ROWS;
    tc.max_tracks = MAX_TRACKS;
    let mut cfg = fusion_config(tc);
    // The capacity runs of the tests have registration off. A recording with ADS-B can turn it
    // on (`OA_PPB_REGISTRATION`), and then the ADS-B tracks are its references.
    cfg.registration = std::env::var_os("OA_PPB_REGISTRATION").is_some();
    // `OA_PPB_NO_TIME` leaves the radar's time offset out of the estimator: range and azimuth only.
    cfg.registration_time = std::env::var_os("OA_PPB_NO_TIME").is_none();
    cfg.log_assign = true;
    fusion_new_network(&cfg, sites)
}

/// Plots of each fitted site as the tracker takes them, in time order.
pub fn site_plots(cap: &Capture, fits: &[SiteFit], calibrate: bool) -> Vec<Vec<RadarPlot>> {
    let ids: HashMap<u16, usize> = fits
        .iter()
        .enumerate()
        .map(|(i, f)| (f.site.sensor, i))
        .collect();
    let mut v: Vec<Vec<RadarPlot>> = vec![Vec::new(); fits.len()];
    for p in &cap.plots {
        let sensor = u16::from(p.site) + 1;
        let Some(&i) = ids.get(&sensor) else { continue };
        let cal = fits
            .get(i)
            .filter(|_| calibrate)
            .map_or(Calib::default(), |f| f.calib);
        if let Some(list) = v.get_mut(i) {
            list.push(PpbPlot::to_radar_plot(p, &cal));
        }
    }
    for list in &mut v {
        list.sort_by_key(|p| p.time_ns);
    }
    v
}

/// Runs the fusion over the plots, adding the capture's ADS-B reports when `with_ads`.
pub fn run(
    cap: &Capture,
    fits: &[SiteFit],
    calibrate: bool,
    with_ads: bool,
) -> Result<RunResult, FusionError> {
    let sites: Vec<RadarSite> = fits.iter().map(|f| f.site).collect();
    let plots = site_plots(cap, fits, calibrate);
    let mut ads: Vec<&AdsReport> = if with_ads {
        cap.ads.iter().collect()
    } else {
        Vec::new()
    };
    ads.sort_by_key(|a| a.time_ns);
    let first = plots
        .iter()
        .filter_map(|l| l.first().map(|p| p.time_ns))
        .min()
        .unwrap_or(0);
    let last = plots
        .iter()
        .filter_map(|l| l.last().map(|p| p.time_ns))
        .max()
        .unwrap_or(0);
    let mut f = network_fusion(&sites)?;
    // With registration on a plot can be stamped earlier than it arrived (the time offset, at
    // most `REG_LIMIT_TIME_S`): the advance is held back by that and a second, as the consumer of
    // such a radar must.
    let hold_ns = if std::env::var_os("OA_PPB_REGISTRATION").is_some() {
        HOLD_NS
    } else {
        0
    };
    // The adoption is off by default: this run empties its record every `DRAIN_S` seconds.
    fusion_set_addr_adopt(&mut f, std::env::var_os("OA_PPB_ADOPT_OFF").is_none());
    let (mut adopted, mut window_peak) = (Vec::new(), 0usize);
    let mut step = output_new_with_meas(STEP_OUT_ROWS);
    let mut all = growing_output();
    let mut next = vec![0usize; plots.len()];
    let mut next_ads = 0usize;
    let (mut offered, mut ads_offered) = (0u64, 0u64);
    let start_sec = first.div_euclid(NS);
    let end_sec = last.div_euclid(NS) + 2;
    for sec in start_sec..=end_sec {
        let until = sec.saturating_mul(NS);
        while let Some(a) = ads.get(next_ads).filter(|a| a.time_ns < until) {
            if let Some(m) = adsb_measurement(a) {
                fusion_adsb(&mut f, &m);
                ads_offered += 1;
            }
            next_ads += 1;
        }
        for (si, list) in plots.iter().enumerate() {
            let from = next.get(si).copied().unwrap_or(0);
            let mut to = from;
            while list.get(to).is_some_and(|p| p.time_ns < until) {
                to += 1;
            }
            if to > from {
                let sensor = fits.get(si).map_or(0, |s| s.site.sensor);
                let slice = list.get(from..to).unwrap_or(&[]);
                if fusion_plots_for_sensor(&mut f, sensor, slice) {
                    offered += slice.len() as u64;
                }
            }
            if let Some(n) = next.get_mut(si) {
                *n = to;
            }
        }
        fusion_advance(&mut f, until.saturating_sub(hold_ns), &mut step);
        if sec.rem_euclid(DRAIN_S) == 0 {
            window_peak = window_peak.max(fusion_adoptions(&f).len());
            adopted.extend_from_slice(fusion_adoptions(&f));
            fusion_clear_adoptions(&mut f);
        }
        append(&mut all, &step);
        output_clear(&mut step);
    }
    fusion_finish(
        &mut f,
        end_sec.saturating_add(1).saturating_mul(NS),
        &mut step,
    );
    append(&mut all, &step);
    window_peak = window_peak.max(fusion_adoptions(&f).len());
    adopted.extend_from_slice(fusion_adoptions(&f));
    let st = fusion_stats(&f);
    eprintln!(
        "adoption: taken {} retired {} two_or_more {} deferred {} pair_full {} log_full {} blocked {} retire_refused {}; peak pairs {} renames {} records per {} s {}",
        st.adopt_taken, st.adopt_retired, st.adopt_two_or_more, st.adopt_scan_deferred,
        st.adopt_pair_full, st.adopt_log_full, st.adopt_blocked, st.adopt_retire_refused, st.adopt_pairs_peak, st.adopt_renames_peak, DRAIN_S, window_peak
    );
    let registration: Vec<RegSummary> = (0..sites.len())
        .map(|i| {
            fusion_registration(&f, i).map_or(RegSummary::default(), |(r, _)| RegSummary {
                range_m: r.range_m,
                az_deg: r.az_deg,
                sigma_range_m: r.var_range_m2.max(0.0).sqrt(),
                sigma_az_deg: r.var_az_deg2.max(0.0).sqrt(),
                used: r.used,
                rejected: r.rejected,
                building: r.building,
                inconsistent: r.inconsistent,
                resets: r.resets,
                suspect_events: r.suspect_events,
                time_s: r.time_s,
                time_fit_s: r.time_fit_s,
                time_sigma_s: r.time_sigma_s,
                warn: r.warn,
                time_restarts: r.time_restarts,
            })
        })
        .collect();
    let log = fusion_assign_log(&f);
    let mut plot_radar = HashMap::with_capacity(log.t_ns.len());
    for ((t, k), r) in log.t_ns.iter().zip(&log.key).zip(&log.radar) {
        plot_radar.insert((*t, *k), *r);
    }
    Ok(RunResult {
        out: all,
        assign_logged: log.t_ns.len(),
        plot_radar,
        stats: *fusion_stats(&f),
        radar_plots_offered: offered,
        adsb_offered: ads_offered,
        first_ns: first,
        last_ns: last,
        adoptions: adopted,
        registration,
    })
}
