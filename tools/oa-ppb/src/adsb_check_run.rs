//! Runs the session's ADS-B position check (OA-REG-105) over a capture: the session's fusion is
//! fed the capture's plots and ADS-B reports a second at a time, as [`crate::run`] does, once with
//! the check's record off and once with it on, and the second step of each pass is timed. The
//! check is the regional session's own engine, fed what the fusion applied. Shell (B1, B3); the
//! data file is read, never copied, and the report quotes no row of it beyond the aircraft
//! addresses of the suspects, which are public ADS-B identifiers of a public docket.
use crate::reader::{AdsReport, Capture};
use crate::run::{adsb_measurement, session_fusion_with, site_plots};
use crate::sites::SiteFit;
use oa_regional_session::adsb_check::{site_bias, AdsbCheck, AdsbCheckFrame, EVENT_ROOM};
use oa_regional_session::interference::{Area, AreaKind};
use oa_track::fusion::{
    fusion_adsb, fusion_advance, fusion_check_events, fusion_check_events_lost,
    fusion_clear_check_events, fusion_enable_check_events, fusion_finish, fusion_plots_for_sensor,
    fusion_registration, CheckEvent, FusionError,
};
use oa_track::radar::{polar_of, radar_geom, RadarSite};
use oa_track::{output_clear, output_new_with_meas, to_e7};
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write;
use std::time::Instant;

const NS: i64 = 1_000_000_000;
/// Rows the fusion's own output buffer holds between two advances (as [`crate::run`]).
const STEP_OUT_ROWS: usize = 1 << 18;
/// Events kept for each aircraft, to show what led to its becoming a suspect.
const CONTEXT: usize = 24;

/// What one pass took, in nanoseconds a second-step, and what the check made of it.
pub struct Pass {
    pub steps: u64,
    pub total_ns: u128,
    /// Of `total_ns`, what the check itself took (feeding the fusion's record and advancing).
    pub check_ns: u128,
    /// Sorted time of each second-step.
    pub step_ns: Vec<u64>,
    pub frame: Option<AdsbCheckFrame>,
    pub fusion_events_lost: u64,
    pub suspects: Vec<Suspect>,
    pub areas: Vec<(i64, Area)>,
    /// Each radar's registration at the end of the pass, as text.
    pub registration: Vec<String>,
}

/// One aircraft that became a suspect: when, and what the fusion applied for it just before.
pub struct Suspect {
    pub address: u32,
    pub step_s: i64,
    pub context: Vec<CheckEvent>,
}

impl Pass {
    fn percentile(&self, per_mille: usize) -> u64 {
        let n = self.step_ns.len();
        if n == 0 {
            return 0;
        }
        let at = (n.saturating_mul(per_mille) / 1000).min(n - 1);
        self.step_ns.get(at).copied().unwrap_or(0)
    }
}

/// Gives the position check what the fusion of `radars` radars applied in its step to `until`.
fn check_step(c: &mut AdsbCheck, f: &oa_track::fusion::Fusion, radars: usize, until: i64) {
    for i in 0..radars {
        let bias = fusion_registration(f, i).and_then(|(state, _)| site_bias(state));
        c.set_registration(i, bias);
    }
    c.feed(
        fusion_check_events(f),
        fusion_check_events_lost(f),
        &|address, radar| oa_track::fusion::fusion_last_plot_ns(f, address, radar),
    );
    c.advance(until);
}

fn run_pass(
    cap: &Capture,
    fits: &[SiteFit],
    with_check: bool,
    registration: bool,
) -> Result<Pass, FusionError> {
    let sites: Vec<RadarSite> = fits.iter().map(|f| f.site).collect();
    let plots = site_plots(cap, fits, false);
    let mut ads: Vec<&AdsReport> = cap.ads.iter().collect();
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
    let mut f = session_fusion_with(&sites, registration)?;
    let mut check = None;
    if with_check {
        fusion_enable_check_events(&mut f, EVENT_ROOM);
        // The sites as the fusion holds them (the session's profile), by source ordinal.
        let list: Vec<RadarSite> = sites
            .iter()
            .map(oa_regional_session::radar_fusion::session_site)
            .collect();
        check = Some(AdsbCheck::new(list));
    }
    let mut step = output_new_with_meas(STEP_OUT_ROWS);
    let mut next = vec![0usize; plots.len()];
    let mut next_ads = 0usize;
    let mut pass = Pass {
        steps: 0,
        total_ns: 0,
        check_ns: 0,
        step_ns: Vec::new(),
        frame: None,
        fusion_events_lost: 0,
        suspects: Vec::new(),
        areas: Vec::new(),
        registration: Vec::new(),
    };
    let mut recent: BTreeMap<u32, VecDeque<CheckEvent>> = BTreeMap::new();
    let mut flagged_before: Vec<u32> = Vec::new();
    let mut seen_areas: Vec<(i32, i32, AreaKind)> = Vec::new();
    let start_sec = first.div_euclid(NS);
    let end_sec = last.div_euclid(NS) + 2;
    for sec in start_sec..=end_sec {
        let until = sec.saturating_mul(NS);
        let t0 = Instant::now();
        while let Some(a) = ads.get(next_ads).filter(|a| a.time_ns < until) {
            if let Some(m) = adsb_measurement(a) {
                fusion_adsb(&mut f, &m);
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
                fusion_plots_for_sensor(&mut f, sensor, slice);
            }
            if let Some(n) = next.get_mut(si) {
                *n = to;
            }
        }
        fusion_advance(&mut f, until, &mut step);
        if let Some(c) = check.as_mut() {
            let t1 = Instant::now();
            check_step(c, &f, fits.len(), until);
            pass.check_ns += t1.elapsed().as_nanos();
        }
        let spent = t0.elapsed().as_nanos();
        pass.total_ns += spent;
        pass.step_ns.push(u64::try_from(spent).unwrap_or(u64::MAX));
        pass.steps += 1;
        // Not timed: the context kept for the report.
        if let Some(c) = check.as_ref() {
            for e in fusion_check_events(&f) {
                let key = match e {
                    CheckEvent::Adsb(m) => m.addr,
                    CheckEvent::Plot { key, .. } => *key,
                    CheckEvent::Lone { .. } => continue,
                };
                let q = recent.entry(key).or_default();
                if q.len() == CONTEXT {
                    q.pop_front();
                }
                q.push_back(*e);
            }
            let now = c.flagged();
            for a in now
                .iter()
                .filter(|a| flagged_before.binary_search(a).is_err())
            {
                pass.suspects.push(Suspect {
                    address: *a,
                    step_s: sec,
                    context: recent
                        .get(a)
                        .map(|q| q.iter().copied().collect())
                        .unwrap_or_default(),
                });
            }
            flagged_before.clear();
            flagged_before.extend_from_slice(now);
            for a in c.areas() {
                let k = (a.lat_cell, a.lon_cell, a.kind);
                if !seen_areas.contains(&k) {
                    seen_areas.push(k);
                    pass.areas.push((sec, *a));
                }
            }
        }
        fusion_clear_check_events(&mut f);
        output_clear(&mut step);
    }
    fusion_finish(
        &mut f,
        end_sec.saturating_add(1).saturating_mul(NS),
        &mut step,
    );
    pass.fusion_events_lost = fusion_check_events_lost(&f);
    for i in 0..fits.len() {
        if let Some((state, _)) = fusion_registration(&f, i) {
            pass.registration.push(format!(
                "radar {i}\tused {}\trange {:+.1} m (sigma {:.1})\taz {:+.4} deg (sigma {:.4})\tsuspect {}\tnot_converging {}\testablished {}",
                state.used,
                state.range_m,
                state.var_range_m2.max(0.0).sqrt(),
                state.az_deg,
                state.var_az_deg2.max(0.0).sqrt(),
                state.suspect,
                state.not_converging,
                site_bias(state).is_some()
            ));
        }
    }
    pass.frame = check.as_ref().map(AdsbCheck::frame);
    pass.step_ns.sort_unstable();
    // The areas as they stand at the end are the check's own list; the ones seen along the way
    // keep the step they began.
    Ok(pass)
}

/// One line of timing for each pass that was run.
fn pass_lines(s: &mut String, passes: [(&str, Option<&Pass>); 3]) {
    for (label, p) in passes {
        let Some(p) = p else { continue };
        let _ = writeln!(
            s,
            "pass {label}\tsteps {}\ttotal {:.3} s\tmean {:.1} us\tp50 {:.1} us\tp99 {:.1} us\tp99.9 {:.1} us\tmax {:.1} us",
            p.steps,
            p.total_ns as f64 / 1e9,
            p.total_ns as f64 / 1e3 / p.steps.max(1) as f64,
            p.percentile(500) as f64 / 1e3,
            p.percentile(990) as f64 / 1e3,
            p.percentile(999) as f64 / 1e3,
            p.step_ns.last().copied().unwrap_or(0) as f64 / 1e3,
        );
    }
}

/// Runs a capture three times: without the check, with it, without it again (the two without
/// show how much the machine's load moved the time), and returns the report text.
pub fn measure(
    name: &str,
    cap: &Capture,
    fits: &[SiteFit],
    registration: bool,
    quick: bool,
) -> Result<String, FusionError> {
    let base_a = if quick {
        None
    } else {
        Some(run_pass(cap, fits, false, registration)?)
    };
    let with = run_pass(cap, fits, true, registration)?;
    let base_b = if quick {
        None
    } else {
        Some(run_pass(cap, fits, false, registration)?)
    };
    let mut s = String::new();
    let _ = writeln!(s, "capture\t{name}");
    let _ = writeln!(
        s,
        "plots\t{}\tads reports\t{}\tradars\t{}",
        cap.plots.len(),
        cap.ads.len(),
        fits.len()
    );
    let _ = writeln!(
        s,
        "registration\t{}",
        if registration { "on" } else { "off" }
    );
    for r in &with.registration {
        let _ = writeln!(s, "{r}");
    }
    pass_lines(
        &mut s,
        [
            ("without (first)", base_a.as_ref()),
            ("with check", Some(&with)),
            ("without (last)", base_b.as_ref()),
        ],
    );
    let Some(frame) = &with.frame else {
        return Ok(s);
    };
    let _ = writeln!(
        s,
        "check alone\ttotal {:.3} s over {} steps\tmean {:.1} us a step",
        with.check_ns as f64 / 1e9,
        with.steps,
        with.check_ns as f64 / 1e3 / with.steps.max(1) as f64
    );
    let _ = writeln!(s, "check counts\t{:?}", frame.counts);
    let c = &frame.counts;
    let _ = writeln!(
        s,
        "coverage\taircraft with a result {}\twith results from 2 or more radars within 15 s {}\t({:.1} %)",
        c.aircraft_with_results,
        c.aircraft_with_two_radars,
        100.0 * c.aircraft_with_two_radars as f64 / c.aircraft_with_results.max(1) as f64
    );
    let _ = writeln!(s, "library refusals\t{:?}", frame.library);
    let _ = writeln!(
        s,
        "suspects at end\t{}\tstale suspects at end\t{}\tflagged\t{}\tsuspects begun\t{}\tfusion events lost\t{}",
        frame.suspects,
        frame.stale_suspects,
        frame.doubt.len(),
        frame.counts.suspects_begun,
        with.fusion_events_lost
    );
    let _ = writeln!(
        s,
        "areas seen\t{}\tareas at end\t{}\tunlisted\t{}\tgrid\t{:?}",
        with.areas.len(),
        frame.areas.len(),
        frame.areas_unlisted,
        frame.grid
    );
    for (sec, a) in &with.areas {
        let _ = writeln!(
            s,
            "area\tbegan at {}\t{:?}\t{:?}\tcorners {:?}",
            sec,
            a.kind,
            a,
            a.corners()
        );
    }
    let geoms: Vec<_> = fits
        .iter()
        .map(|f| radar_geom(&oa_regional_session::radar_fusion::session_site(&f.site)))
        .collect();
    for sus in &with.suspects {
        let _ = writeln!(
            s,
            "suspect\t{:06X}\tbecame at step {}",
            sus.address, sus.step_s
        );
        let mut last_report: Option<oa_track::Measurement> = None;
        for e in &sus.context {
            match e {
                CheckEvent::Adsb(m) => {
                    last_report = Some(*m);
                    let _ = writeln!(
                        s,
                        "  report\tt {:.1}\tlat {:.5}\tlon {:.5}\talt {}\tsigma {:.0} m",
                        m.toa_ns as f64 / 1e9,
                        f64::from(m.lat_e7) / 1e7,
                        f64::from(m.lon_e7) / 1e7,
                        m.alt_ft,
                        f64::from(m.pos_cov_m2[0]).sqrt()
                    );
                }
                CheckEvent::Lone { .. } => {}
                CheckEvent::Plot {
                    radar, how, plot, ..
                } => {
                    let mut line = format!(
                        "  plot\tt {:.1}\tradar {}\thow {}\trange {:.0} m\taz {:.3}\talt {}",
                        plot.time_ns as f64 / 1e9,
                        radar,
                        how,
                        plot.range_m,
                        plot.az_deg,
                        plot.alt_ft
                    );
                    if let (Some(m), Some(g)) = (last_report, geoms.get(usize::from(*radar))) {
                        let (r, az) = polar_of(
                            g,
                            f64::from(m.lat_e7) / 1e7,
                            f64::from(m.lon_e7) / 1e7,
                            f64::from(m.alt_ft) * 0.3048,
                        );
                        let mut d_az = plot.az_deg - az;
                        d_az -= 360.0 * (d_az / 360.0).round();
                        let _ = write!(
                            line,
                            "\tvs report age {:.1} s: range {:+.0} m, cross-range {:+.0} m",
                            (plot.time_ns - m.toa_ns) as f64 / 1e9,
                            plot.range_m - r,
                            d_az.to_radians() * plot.range_m
                        );
                    }
                    let _ = writeln!(s, "{line}");
                }
            }
        }
    }
    let _ = to_e7(0.0);
    Ok(s)
}
