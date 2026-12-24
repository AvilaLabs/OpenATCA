//! Drives the network-profile fusion over a capture's plots, with or without its ADS-B reports.
//! Shell (B1, B3). The profile is the one `crates/oa-track/tests/network_capacity.rs` runs
//! (`capacity_fusion`): the network fusion, registration off, the radars-split detector flagging.

use crate::reader::{AdsReport, Calib, Capture, PpbPlot};
use crate::sites::SiteFit;
use oa_regional_session::radar_fusion::{session_fusion_config, session_site};
use oa_track::fusion::Untaken;
use oa_track::fusion::{
    fusion_adoptions, fusion_adsb, fusion_advance, fusion_assign_log, fusion_clear_adoptions,
    fusion_config, fusion_finish, fusion_new_network, fusion_plots_for_sensor,
    fusion_set_addr_adopt, fusion_stats, fusion_tracker_config, Fusion, FusionError, FusionStats,
};
use oa_track::radar::{RadarPlot, RadarSite};
use oa_track::{
    output_clear, output_new_with_meas, to_e7, Measurement, TrackOutput, DEFAULT_CONFIG, NONE_I32,
    NO_ADDR, NO_IDENT,
};
use std::collections::HashMap;

const NS: i64 = 1_000_000_000;
/// How often the run reads and empties the adoption record, in seconds.
const DRAIN_S: i64 = 60;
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
    /// The assignment log's rows: time, key, the plot's label, radar ordinal and how.
    pub assigned: Vec<(i64, u32, u32, u16, u8)>,
    /// The radars-split detector's counts.
    pub split: oa_track::fusion::SplitStats,
    /// Pairs of a plot and a track that the code rule refused ([`Tweaks::code_apart`]).
    pub code_apart_refused: u64,
    /// The detector's calibrations at the end of the run, each with its two radars (indexes in
    /// the capture's sensor list, lower first).
    pub cals: Vec<(u8, u8, oa_track::radar_split::PairCal)>,
    /// With [`Tweaks::views`]: every pair of radars on every track of the detector, each second.
    pub views: Vec<ViewRow>,
    /// With [`Tweaks::trace`]: what the association did with every plot.
    pub trace: Vec<TraceRow>,
    /// With [`Tweaks::hand_over`]: the primary returns the fusion handed over, and how many it
    /// had no room for.
    pub untaken: Vec<Untaken>,
    pub untaken_lost: u64,
    /// Each radar's time alignment at the end of the run, in site order (empty with it off).
    pub time_align: Vec<oa_track::fusion::TimeAlign>,
}

impl RunResult {
    /// The tracks that had taught the calibration of radars `a` and `b` (lower first) by the end
    /// of the run, or `None` when the detector held none for them.
    pub fn cal_tracks(&self, a: u8, b: u8) -> Option<u16> {
        let cal = self.cals.iter().find(|c| (c.0, c.1) == (a, b));
        cal.map(|c| c.2.tracks())
    }
}

/// What the association did with one plot (a row of the fusion's forensics record,
/// `oa_track::fusion::AssocForensics`): the plot's time and label, its radar's ordinal, the
/// action (`FORENSIC_*`), the track chosen and the next best with their costs (`u32::MAX` and
/// under zero when there is none), and whether the choice was ambiguous. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TraceRow {
    pub t_ns: i64,
    pub label: u32,
    pub radar: u16,
    pub action: u8,
    pub key: u32,
    pub cost: f64,
    pub other_key: u32,
    pub other_cost: f64,
    pub ambiguous: bool,
    pub forced: bool,
    pub incomplete: bool,
    /// The plot's range, metres, and height, feet, as the association had them.
    pub range_m: f64,
    pub alt_ft: i32,
}

/// Moves the fusion's forensics rows to `rows` and empties its record.
/// Moves what the fusion has handed over to `all`.
fn drain_untaken(f: &mut Fusion, all: &mut Vec<Untaken>) {
    all.extend_from_slice(oa_track::fusion::fusion_untaken(f));
    oa_track::fusion::fusion_clear_untaken(f);
}

fn drain_trace(f: &mut Fusion, rows: &mut Vec<TraceRow>) {
    let l = oa_track::fusion::fusion_forensics(f);
    for i in 0..l.t_ns.len() {
        let row = (|| {
            Some(TraceRow {
                t_ns: *l.t_ns.get(i)?,
                label: *l.label.get(i)?,
                radar: *l.radar.get(i)?,
                action: *l.action.get(i)?,
                key: *l.selected_key.get(i)?,
                cost: *l.selected_cost.get(i)?,
                other_key: *l.alternate_key.get(i)?,
                other_cost: *l.alternate_cost.get(i)?,
                ambiguous: *l.ambiguous.get(i)?,
                forced: *l.forced.get(i)?,
                incomplete: *l.incomplete.get(i)?,
                range_m: *l.plot_range_m.get(i)?,
                alt_ft: *l.plot_alt_ft.get(i)?,
            })
        })();
        rows.extend(row);
    }
    oa_track::fusion::fusion_clear_forensics(f);
}

pub(crate) fn adsb_measurement(r: &AdsReport) -> Option<Measurement> {
    let var = (ADSB_SIGMA_M * ADSB_SIGMA_M) as f32;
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
    cfg.registration = false;
    cfg.log_assign = true;
    fusion_new_network(&cfg, sites)
}

/// The fusion the regional session builds (`oa_regional_session::radar_fusion`): the sites given
/// the session's sensor profile, the session's fusion settings with registration off, and the
/// assignment log on, which is only a record. The tracker settings are those of
/// [`network_fusion`], so the table sizes do not differ between the two engines.
pub fn session_fusion(sites: &[RadarSite]) -> Result<Fusion, FusionError> {
    session_fusion_with(sites, false)
}

/// [`session_fusion`] with registration on or off, as the session's `--radar-registration`.
pub fn session_fusion_with(sites: &[RadarSite], registration: bool) -> Result<Fusion, FusionError> {
    session_fusion_traced(sites, registration, false)
}

/// [`session_fusion_with`], keeping the forensics record of the association when `trace`: the
/// record is written beside the decisions and none reads it.
fn session_fusion_traced(
    sites: &[RadarSite],
    registration: bool,
    trace: bool,
) -> Result<Fusion, FusionError> {
    let list: Vec<RadarSite> = sites.iter().map(session_site).collect();
    let mut base = DEFAULT_CONFIG;
    base.out_capacity = STEP_OUT_ROWS;
    base.max_tracks = MAX_TRACKS;
    let mut cfg = session_fusion_config(&base, &list, registration);
    cfg.log_assign = true;
    cfg.association_forensics = trace;
    fusion_new_network(&cfg, &list)
}

/// Which engine a run drives: the one of the offline cards, or the session's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Offline,
    Session,
}

/// Plots of each fitted site as the tracker takes them, in time order.
pub fn site_plots(cap: &Capture, fits: &[SiteFit], calibrate: bool) -> Vec<Vec<RadarPlot>> {
    let ids: HashMap<u16, usize> = fits
        .iter()
        .enumerate()
        .map(|(i, f)| (f.site.sensor, i))
        .collect();
    let mut v: Vec<Vec<RadarPlot>> = vec![Vec::new(); fits.len()];
    for (n, p) in cap.plots.iter().enumerate() {
        let sensor = u16::from(p.site) + 1;
        let Some(&i) = ids.get(&sensor) else { continue };
        let cal = fits
            .get(i)
            .filter(|_| calibrate)
            .map_or(Calib::default(), |f| f.calib);
        if let Some(list) = v.get_mut(i) {
            // The label is the plot's place in the capture, so a scorer can find the plot of an
            // assignment; the fusion carries it and reads nothing from it.
            let mut plot = PpbPlot::to_radar_plot(p, &cal);
            plot.label = u32::try_from(n).unwrap_or(NO_ADDR);
            list.push(plot);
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
    run_engine(cap, fits, calibrate, with_ads, Engine::Offline)
}

/// [`run`] on the chosen engine. Both are fed the same plots and reports the same way, a second
/// at a time; the session engine differs in the fusion it builds ([`session_fusion`]).
pub fn run_engine(
    cap: &Capture,
    fits: &[SiteFit],
    calibrate: bool,
    with_ads: bool,
    engine: Engine,
) -> Result<RunResult, FusionError> {
    run_plots(
        cap,
        fits,
        &site_plots(cap, fits, calibrate),
        with_ads,
        engine,
    )
}

/// [`run_engine`] on plots already made, one list per fitted site in time order (the scorer of
/// the two-aircraft flag plants pairs in them, `crate::split_score`).
pub fn run_plots(
    cap: &Capture,
    fits: &[SiteFit],
    plots: &[Vec<RadarPlot>],
    with_ads: bool,
    engine: Engine,
) -> Result<RunResult, FusionError> {
    run_plots_with(
        cap,
        fits,
        (plots, None),
        (with_ads, engine),
        &Tweaks::default(),
    )
}

/// Settings of a run that are not the session's own, for measurement. A7.2: cold.
#[derive(Debug, Clone, Copy, Default)]
pub struct Tweaks {
    /// One threshold for every pair of radars in the radars-split detector (18.4), in place of
    /// the lower one near both radars.
    pub flat_threshold: bool,
    /// Keep a plot off a radar-only track by its Mode 3/A code (`fusion_set_code_apart`).
    pub code_apart: bool,
    /// Keep what the detector made of each pair of radars on each track, second by second
    /// ([`RunResult::views`]).
    pub views: bool,
    /// Keep what the association did with every plot ([`RunResult::trace`]; the session engine
    /// only).
    pub trace: bool,
    /// The fusion's own time alignment of the radars on (`fusion_set_time_align`).
    pub time_align: bool,
    /// Keep the primary returns the fusion hands over ([`RunResult::untaken`]).
    pub hand_over: bool,
}

/// What the radars-split detector made of one pair of radars on one track at the end of one
/// second of a run: the second, the track, whether its flag was up, its counts
/// (`TrackSplit::counts`), the two radars as sites of the capture and the detector's view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewRow {
    pub sec: i64,
    pub key: u32,
    pub active: bool,
    pub counts: (u8, u8, u8),
    pub sites: (u8, u8),
    pub view: oa_track::radar_split::PairView,
}

/// Adds to `rows` what the detector makes of each pair of radars on each track now.
fn note_views(f: &Fusion, fits: &[SiteFit], sec: i64, rows: &mut Vec<ViewRow>) {
    let site = |r: u16| {
        fits.get(usize::from(r))
            .and_then(|s| u8::try_from(s.site.sensor.checked_sub(1)?).ok())
    };
    oa_track::fusion::fusion_split_each(f, &mut |key, t, cals| {
        let blank = oa_track::radar_split::PairView {
            radars: (0, 0),
            plots: (0, 0),
            kind: oa_track::radar_split::PairKind::Few,
            chi2: 0.0,
            limit: 0.0,
            resid: [0.0; 2],
            cov: [0.0; 3],
            in_use: false,
        };
        let mut v = [blank; 6];
        let n = t.views(Some(cals), &mut v);
        for view in v.iter().take(n) {
            if let (Some(a), Some(b)) = (site(view.radars.0), site(view.radars.1)) {
                rows.push(ViewRow {
                    sec,
                    key,
                    active: t.is_active(),
                    counts: t.counts(),
                    sites: (a, b),
                    view: *view,
                });
            }
        }
    });
}

/// Gives `f` each site's plots before `until`, from where `next` stands, and moves `next` past
/// them; the plots the fusion took.
fn feed(
    f: &mut Fusion,
    fits: &[SiteFit],
    plots: &[Vec<RadarPlot>],
    next: &mut [usize],
    until: i64,
) -> u64 {
    let mut offered = 0u64;
    for ((si, list), from) in plots.iter().enumerate().zip(next.iter_mut()) {
        let mut to = *from;
        while list.get(to).is_some_and(|p| p.time_ns < until) {
            to += 1;
        }
        if to > *from {
            let sensor = fits.get(si).map_or(0, |s| s.site.sensor);
            let slice = list.get(*from..to).unwrap_or(&[]);
            if fusion_plots_for_sensor(f, sensor, slice) {
                offered += slice.len() as u64;
            }
        }
        *from = to;
    }
    offered
}

/// The detector's calibrations as [`RunResult::cals`] holds them.
fn cals_of(f: &Fusion, fits: &[SiteFit]) -> Vec<(u8, u8, oa_track::radar_split::PairCal)> {
    let header_site = |i: usize| {
        fits.get(i)
            .and_then(|f| u8::try_from(f.site.sensor.checked_sub(1)?).ok())
    };
    let mut cals = Vec::new();
    for x in 0..fits.len() {
        for y in x + 1..fits.len() {
            let cal = oa_track::fusion::fusion_split_cal(f, x, y);
            if let (Some(c), Some(a), Some(b)) = (cal, header_site(x), header_site(y)) {
                cals.push((a.min(b), a.max(b), c));
            }
        }
    }
    cals
}

/// The fusion of `engine` with `tweaks` set in it, keeping the association's forensics when
/// `trace`.
fn tweaked_fusion(
    sites: &[RadarSite],
    engine: Engine,
    tweaks: &Tweaks,
    trace: bool,
) -> Result<Fusion, FusionError> {
    let mut f = match engine {
        Engine::Offline => network_fusion(sites)?,
        Engine::Session => session_fusion_traced(sites, false, trace)?,
    };
    // The adoption is off by default: a run empties its record every `DRAIN_S` seconds.
    fusion_set_addr_adopt(&mut f, std::env::var_os("OA_PPB_ADOPT_OFF").is_none());
    if tweaks.flat_threshold {
        oa_track::fusion::fusion_set_split_near_chi2(
            &mut f,
            oa_track::radar_split::SPLIT_RAISE_CHI2,
        );
    }
    oa_track::fusion::fusion_set_code_apart(&mut f, tweaks.code_apart);
    oa_track::fusion::fusion_set_time_align(&mut f, tweaks.time_align);
    Ok(f)
}

/// A second fusion of a run, fed the capture's plots as recorded beside the run's own: the
/// run's detector is judged on the calibrations this one has learned ([`run_plots_with`]).
struct Recorded<'a> {
    f: Fusion,
    plots: &'a [Vec<RadarPlot>],
    next: Vec<usize>,
    step: TrackOutput,
}

/// [`run_plots`] with [`Tweaks`]. With `recorded` (the capture's plots as recorded, where
/// `plots` have pairs planted in them) the radars-split detector's calibrations are, from second
/// to second, those a fusion of the same settings learns from the recorded plots alone: a
/// planted pair teaches no pair of radars its own offset, however many are planted.
pub fn run_plots_with(
    cap: &Capture,
    fits: &[SiteFit],
    (plots, recorded): (&[Vec<RadarPlot>], Option<&[Vec<RadarPlot>]>),
    (with_ads, engine): (bool, Engine),
    tweaks: &Tweaks,
) -> Result<RunResult, FusionError> {
    let sites: Vec<RadarSite> = fits.iter().map(|f| f.site).collect();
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
    let mut f = tweaked_fusion(&sites, engine, tweaks, tweaks.trace)?;
    let mut recorded = match recorded {
        Some(plots) => Some(Recorded {
            f: tweaked_fusion(&sites, engine, tweaks, false)?,
            plots,
            next: vec![0; plots.len()],
            step: output_new_with_meas(STEP_OUT_ROWS),
        }),
        None => None,
    };
    if tweaks.hand_over {
        oa_track::fusion::fusion_enable_primary_handoff(&mut f);
    }
    let mut untaken = Vec::new();
    let (mut adopted, mut window_peak) = (Vec::new(), 0usize);
    let mut views = Vec::new();
    let mut trace = Vec::new();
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
                if let Some(r) = recorded.as_mut() {
                    fusion_adsb(&mut r.f, &m);
                }
                ads_offered += 1;
            }
            next_ads += 1;
        }
        if let Some(r) = recorded.as_mut() {
            feed(&mut r.f, fits, r.plots, &mut r.next, until);
            fusion_advance(&mut r.f, until, &mut r.step);
            output_clear(&mut r.step);
            if sec.rem_euclid(DRAIN_S) == 0 {
                fusion_clear_adoptions(&mut r.f);
            }
            oa_track::fusion::fusion_set_split_cals(
                &mut f,
                oa_track::fusion::fusion_split_cals(&r.f),
            );
        }
        offered += feed(&mut f, fits, plots, &mut next, until);
        fusion_advance(&mut f, until, &mut step);
        if tweaks.views {
            note_views(&f, fits, sec, &mut views);
        }
        if tweaks.trace {
            drain_trace(&mut f, &mut trace);
        }
        drain_untaken(&mut f, &mut untaken);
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
    if let Some(r) = recorded.as_mut() {
        fusion_finish(
            &mut r.f,
            end_sec.saturating_add(1).saturating_mul(NS),
            &mut r.step,
        );
        oa_track::fusion::fusion_set_split_cals(&mut f, oa_track::fusion::fusion_split_cals(&r.f));
    }
    if tweaks.trace {
        drain_trace(&mut f, &mut trace);
    }
    drain_untaken(&mut f, &mut untaken);
    window_peak = window_peak.max(fusion_adoptions(&f).len());
    adopted.extend_from_slice(fusion_adoptions(&f));
    let st = fusion_stats(&f);
    eprintln!(
        "adoption: taken {} retired {} two_or_more {} deferred {} pair_full {} log_full {} blocked {} retire_refused {}; peak pairs {} renames {} records per {} s {}",
        st.adopt_taken, st.adopt_retired, st.adopt_two_or_more, st.adopt_scan_deferred,
        st.adopt_pair_full, st.adopt_log_full, st.adopt_blocked, st.adopt_retire_refused, st.adopt_pairs_peak, st.adopt_renames_peak, DRAIN_S, window_peak
    );
    let log = fusion_assign_log(&f);
    let assigned = (0..log.t_ns.len())
        .filter_map(|i| {
            Some((
                *log.t_ns.get(i)?,
                *log.key.get(i)?,
                *log.label.get(i)?,
                *log.radar.get(i)?,
                *log.how.get(i)?,
            ))
        })
        .collect();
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
        assigned,
        split: oa_track::fusion::fusion_split_stats(&f),
        code_apart_refused: oa_track::fusion::fusion_code_apart_refused(&f),
        cals: cals_of(&f, fits),
        views,
        trace,
        untaken,
        untaken_lost: oa_track::fusion::fusion_untaken_lost(&f),
        time_align: oa_track::fusion::fusion_time_align(&f).to_vec(),
    })
}
