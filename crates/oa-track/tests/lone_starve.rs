//! One aircraft with no radar error, seen by two radars: when a track of its own goes without a
//! plot, and why, from the association sidecar's own rows (row w1-10 follow-up). Synthetic only.
//! Report only: `cargo test --release -p oa-track --test lone_starve -- --ignored --nocapture`.
//! Environment: `GEOM` (near or far), `SEEDS` (comma list), `FIND` (a seed range `a-b` to search
//! for hidden runs instead), `END_S` (default 900), `WINDOW` (seconds of rows to print around each
//! gap, default 40).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::cast_precision_loss
)]

mod network_world;

use network_world::*;
use oa_geo::aeqd::{project, unproject};
use oa_sensorsim::prng::Rng;
use oa_track::fusion::{
    fusion_advance, fusion_assign_log, fusion_config, fusion_forensics, fusion_new_network,
    fusion_plots_for_sensor, fusion_stats, fusion_tracker, fusion_tracker_config,
};
use oa_track::radar::{polar_of, radar_geom, RadarPlot, FT_M, NONE_CODE};
use oa_track::{output_clear, tracker_live, tracker_predict, DEFAULT_CONFIG, NO_ADDR};

const NM: f64 = 1852.0;
const STALE_S: i64 = 36;
const COVER_FROM_S: i64 = 130;

fn truth(w: &World, pair: (usize, usize), t_s: f64) -> (f64, f64) {
    let x0 = (w.xy[pair.0].0 + w.xy[pair.1].0) / 2.0;
    let y0 = w.xy[pair.0].1 + 40_000.0;
    (x0 + 120.0 * t_s, y0)
}

/// The plots of the one aircraft, drawn as `radar_split.rs` draws a `single` cell with no error.
fn plots(w: &World, pair: (usize, usize), seed: u64, end_s: i64) -> Vec<Vec<RadarPlot>> {
    let mut rng = Rng::from_seed(seed);
    let radars = [pair.0, pair.1];
    let bias: Vec<(f64, f64)> = radars
        .iter()
        .map(|_| {
            (
                0.0 * (2.0 * rng.unit() - 1.0),
                0.0 * (2.0 * rng.unit() - 1.0),
            )
        })
        .collect();
    let mut out: Vec<Vec<RadarPlot>> = vec![Vec::new(); w.sites.len()];
    for (i, (&site, off)) in radars.iter().zip([0i64, NS / 10]).enumerate() {
        let g = radar_geom(&w.sites[site]);
        out[site] = (0..)
            .map(|k| (10 + 12 * k) * NS + off)
            .take_while(|t| *t <= end_s * NS)
            .map(|t_ns| {
                let (x, y) = truth(w, pair, t_ns as f64 / 1e9);
                let (lat, lon) = unproject(&w.frame, x, y).unwrap();
                let (rho, az) = polar_of(&g, lat, lon, 20_000.0 * FT_M);
                RadarPlot {
                    time_ns: t_ns,
                    range_m: rho + SIGMA_RANGE_M * rng.normal() + bias[i].0,
                    az_deg: (az + SIGMA_AZ_DEG * rng.normal() + bias[i].1).rem_euclid(360.0),
                    alt_ft: 20_000,
                    addr: NO_ADDR,
                    label: 0,
                    mode_a: NONE_CODE,
                }
            })
            .collect();
    }
    out
}

struct Hidden {
    gaps: Vec<(i64, i64)>,
    /// Seconds from 130 s with two or more fresh tracks within 1 NM of the aircraft, and the last.
    dup_s: i64,
    last_dup: i64,
    report: String,
}

fn run(geom: &str, seed: u64, end_s: i64, window: i64, verbose: bool) -> Hidden {
    let w = world(16, 8);
    let pair = if geom == "far" { (7, 8) } else { (8, 9) };
    let plots = plots(&w, pair, seed, end_s);
    let mut tc = fusion_tracker_config(&DEFAULT_CONFIG, &w.sites);
    tc.out_capacity = 1 << 18;
    tc.max_tracks = 4096;
    let mut cfg = fusion_config(tc);
    cfg.registration = false;
    cfg.log_assign = true;
    cfg.association_forensics = true;
    let mut f = fusion_new_network(&cfg, &w.sites).unwrap();
    let mut out = big_output();
    let mut next = vec![0usize; plots.len()];
    let mut gaps: Vec<(i64, i64)> = Vec::new();
    let (mut dup_s, mut last_dup) = (0i64, 0i64);
    let mut tracks = String::new();
    for sec in 1..=end_s + 3 {
        let until = sec * NS;
        for (si, list) in plots.iter().enumerate() {
            let mut to = next[si];
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if to > next[si] {
                assert!(fusion_plots_for_sensor(
                    &mut f,
                    w.sites[si].sensor,
                    &list[next[si]..to]
                ));
            }
            next[si] = to;
        }
        fusion_advance(&mut f, until, &mut out);
        output_clear(&mut out);
        if sec < 20 {
            continue;
        }
        // Each live track's distance to the aircraft at its last plot and the age of that plot.
        let mut ok = false;
        let mut fresh_near = 0;
        let mut line = format!("{sec}:");
        for (k, _) in tracker_live(fusion_tracker(&f)) {
            let Some((_, _, last)) = tracker_predict(fusion_tracker(&f), k, until) else {
                continue;
            };
            let Some((row, _, _)) = tracker_predict(fusion_tracker(&f), k, last) else {
                continue;
            };
            let p = project(
                &w.frame,
                f64::from(row.lat_e7) / 1e7,
                f64::from(row.lon_e7) / 1e7,
            );
            let t = truth(&w, pair, last as f64 / 1e9);
            let d = ((p.0 - t.0).powi(2) + (p.1 - t.1).powi(2)).sqrt();
            let age = (until - last) / NS;
            line += &format!(
                " [key {k} d {d:.0} age {age} sd {:.0}]",
                row.pos_cov_m2[0].sqrt()
            );
            ok |= age <= STALE_S && d <= NM;
            fresh_near += usize::from(age <= STALE_S && d <= NM);
        }
        if verbose {
            tracks += &line;
            tracks += "\n";
        }
        if sec >= COVER_FROM_S && fresh_near >= 2 {
            dup_s += 1;
            last_dup = sec;
        }
        if sec >= COVER_FROM_S && !ok {
            match gaps.last_mut() {
                Some(g) if g.0 + g.1 == sec => g.1 += 1,
                _ => gaps.push((sec, 1)),
            }
        }
    }
    let mut report = String::new();
    if verbose {
        let st = fusion_stats(&f);
        report += &format!(
            "seed {seed}: gaps {gaps:?}\nstats: applied_assoc {} held {} held_forced {} unassigned {} assoc_refused {} hold_evicted {} plots_in {}\n",
            st.applied_assoc, st.held, st.held_forced, st.unassigned, st.assoc_refused, st.hold_evicted, st.plots_in
        );
        let fo = fusion_forensics(&f);
        let name = |a: u8| match a {
            1 => "APPLIED",
            2 => "HELD",
            3 => "UNASSIGNED",
            4 => "REFUSED",
            5 => "MISMATCH",
            6 => "DEFERRED",
            7 => "INIT",
            _ => "?",
        };
        let log = fusion_assign_log(&f);
        let mut keys_by_t: std::collections::BTreeMap<(i64, u16), u32> = Default::default();
        for i in 0..log.key.len() {
            keys_by_t.insert((log.t_ns[i], 0), log.key[i]);
        }
        let _ = keys_by_t;
        report += "plot rows (t radar action selected cost alternate cost ambiguous hold_run held forced):\n";
        let mut shown = |lo: i64, hi: i64, report: &mut String| {
            for i in 0..fo.t_ns.len() {
                let ts = fo.t_ns[i] / NS;
                if ts >= lo && ts <= hi {
                    *report += &format!(
                        "  t {ts} r {} {} sel {} {:.2} alt {} {:.2} amb {} run {} held {} forced {} comp {}\n",
                        fo.radar[i],
                        name(fo.action[i]),
                        fo.selected_key[i] as i64,
                        fo.selected_cost[i],
                        fo.alternate_key[i] as i64,
                        fo.alternate_cost[i],
                        fo.ambiguous[i],
                        fo.hold_run[i],
                        fo.held[i],
                        fo.forced[i],
                        fo.component_size[i] as i64,
                    );
                }
            }
        };
        report += "first 60 s (birth):\n";
        shown(0, 60, &mut report);
        for &(s, n) in gaps.iter().take(2) {
            report += &format!("around gap {s}+{n}:\n");
            shown(s - STALE_S - window, s + n + 10, &mut report);
        }
        report += "tracks per second around the first gap and in the first 60 s:\n";
        let first = gaps.first().map_or(0, |g| g.0);
        for l in tracks.lines() {
            let s: i64 = l.split(':').next().unwrap().parse().unwrap();
            if s <= 60 || (s >= first - STALE_S - 10 && s <= first + 20 && s % 2 == 0) {
                report += l;
                report += "\n";
            }
        }
    }
    Hidden {
        gaps,
        dup_s,
        last_dup,
        report,
    }
}

#[test]
#[ignore = "diagnostic"]
fn lone_aircraft_gaps() {
    let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let geom = var("GEOM", "near");
    let end_s: i64 = var("END_S", "900").parse().unwrap();
    let window: i64 = var("WINDOW", "40").parse().unwrap();
    let mut msg = String::new();
    if let Ok(range) = std::env::var("FIND") {
        let (a, b) = range.split_once('-').unwrap();
        let (a, b): (u64, u64) = (a.parse().unwrap(), b.parse().unwrap());
        let mut hidden = Vec::new();
        let (mut dups, mut dup_runs, mut last) = (0i64, 0usize, 0i64);
        for seed in a..=b {
            let h = run(&geom, seed, end_s, window, false);
            if !h.gaps.is_empty() {
                hidden.push(seed);
            }
            dups += h.dup_s;
            dup_runs += usize::from(h.dup_s > 0);
            last += h.last_dup;
        }
        msg += &format!(
            "HIDDEN {geom} {a}-{b}: {} of {}: {hidden:?}\n",
            hidden.len(),
            b - a + 1
        );
    }
    if let Ok(list) = std::env::var("SEEDS") {
        for seed in list.split(',') {
            msg += &run(&geom, seed.parse().unwrap(), end_s, window, true).report;
            msg += "======\n";
        }
    }
    panic!("\n{msg}");
}
