//! Measurement: can a per-track, per-radar history of "this radar could see the track and reported
//! nothing" tell a hidden second aircraft (OA-TRK-323, OA-TRK-429, OA-TRK-431) from the cases that
//! look alike? Two close aircraft with no Mode S address, each seen by one radar, can become one
//! track. The hidden aircraft appears for the first time beside another one: if radar B could have
//! seen the track's position for N scans and reported nothing there, plots that start landing
//! beside the track are evidence of a new aircraft whatever the position noise. This file builds
//! nothing in the product. It replays synthetic scenarios through the real fusion, reads its
//! assignment log, and keeps the history in a small record of its own.
//!
//! The reports are `#[ignore]`d for their size: run them in release mode with
//! `cargo test --release -p oa-track --test radar_history -- --ignored --nocapture`.
//!
//! Definitions (all in this file, none in the product):
//! * A is the first radar of the pair, B the second. A track is "A-born" if its first plot came
//!   from A. It is "confirmed" at its third plot (ASSUMPTION: the tracker's own confirmation rule
//!   was not read for this measurement).
//! * B "can see" the track at a scan if the scenario's coverage model says so. The test world has
//!   no coverage model for the tracker (see the report's coverage section), so each scenario
//!   supplies the truth, and the "unknown" variant counts every B scan as able to see.
//! * A B scan is silent if B emitted no plot at all in that scan. Every B plot in these scenarios
//!   lies within 1.5 NM of the track, so any plot would be inside a gate.
//! * An arrival is a B plot assigned to the track after confirmation. Its run is the number of
//!   consecutive able-to-see silent scans before it, counted from confirmation or from B's last
//!   plot on the track. The hidden case's arrival is the first B plot of aircraft 2 (label 1).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

mod network_world;

use network_world::*;
use oa_geo::aeqd::unproject;
use oa_sensorsim::prng::Rng;
use oa_track::fusion::{
    fusion_advance, fusion_assign_log, fusion_plots_for_sensor, fusion_set_radar_split,
    fusion_tracker,
};
use oa_track::radar::{polar_of, radar_geom, RadarPlot, FT_M, NONE_CODE};
use oa_track::{output_clear, tracker_live, NO_ADDR, O_RADARS_SPLIT};
use std::collections::BTreeMap;

const NM: f64 = 1852.0;
/// B's scans in a run: scan k at (10 + 12 k) s plus 0.1 s.
const SCANS: i64 = 24;
const RUN_S: i64 = 300;
/// The third A plot is at 10 + 12 * 2 = 34 s.
const CONFIRM_S: f64 = 34.0;
/// First scan of the outage in the outage cases (106 s, well after confirmation).
const OUTAGE_AT: i64 = 8;
/// The thresholds N the report tries.
const NS_TRIED: [u16; 9] = [1, 2, 3, 4, 5, 6, 8, 10, 12];
/// The threshold fixed from set 0 before the held-out set was run: the smallest tried N with no
/// arrival of that run among the look-alike runs of set 0 when the coverage is known. N = 3, the
/// smallest that separates the 30 s class, is the other point the held-out report is read at.
const CHOSEN_N: u16 = 8;

/// The record kept per (track, radar B) pair. Fixed size, plain data; the product would hold one
/// per track and radar that has the track inside its reach, at most `MAX_RADARS` (8) per track.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
#[repr(C)]
struct History {
    /// B's scan number last evaluated, so a scan is counted once.
    last_scan: u32,
    /// Consecutive scans B could see the track and reported nothing.
    silent_run: u16,
    /// B plots that have joined this track.
    joins: u16,
}

/// What B did in one scan, as far as one track is concerned.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Scan {
    /// B cannot see the track's position this scan; the run is left as it is.
    OutOfReach,
    /// B could see it and reported nothing.
    Silent,
    /// B reported plots but none joined this track.
    Elsewhere,
    /// B's plot joined the track.
    Joined,
}

/// Folds one scan into the record. Returns the run before the arrival when a plot joined.
fn step(h: &mut History, scan_no: u32, s: Scan) -> Option<u16> {
    if h.last_scan >= scan_no && h.last_scan != 0 {
        return None;
    }
    h.last_scan = scan_no;
    match s {
        Scan::OutOfReach => None,
        Scan::Silent => {
            h.silent_run = h.silent_run.saturating_add(1);
            None
        }
        Scan::Elsewhere => {
            h.silent_run = 0;
            None
        }
        Scan::Joined => {
            let run = h.silent_run;
            h.silent_run = 0;
            h.joins = h.joins.saturating_add(1);
            Some(run)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    /// Aircraft 2, `sep_m` north of aircraft 1, seen by B only, from the first B scan at or after
    /// `after_s` past confirmation. B could see aircraft 1's position all along.
    Hidden { sep_m: f64, after_s: f64 },
    /// One aircraft, seen by A all along and by B only from `from_s` (a range edge the aircraft
    /// crosses, modelled as a time: in the (7,8) geometry the aircraft moves away from B).
    Entering { from_s: f64 },
    /// One aircraft seen by both with B's detection probability `pd`.
    Both { pd: f64 },
    /// One aircraft seen by both, B out for `scans` scans from scan `OUTAGE_AT`.
    Outage { scans: i64 },
    /// One aircraft in an azimuth sector of B masked until `out_s` (the world models no terrain
    /// or horizon, so this is a masked sector).
    Shadow { out_s: f64 },
}

#[derive(Clone, Copy)]
struct Cell {
    case: Case,
    pair: (usize, usize),
}

fn near() -> (usize, usize) {
    (8, 9)
}

fn far() -> (usize, usize) {
    (7, 8)
}

fn seeds(set: u64) -> std::ops::RangeInclusive<u64> {
    1 + 1000 * set..=200 + 1000 * set
}

/// Aircraft `label`'s east-north position at `t_s`: label 0 flies east 40 km north of the first
/// radar, label 1 the same line `sep_m` further north.
fn truth(w: &World, c: &Cell, label: u32, t_s: f64) -> (f64, f64) {
    let x0 = (w.xy[c.pair.0].0 + w.xy[c.pair.1].0) / 2.0;
    let y0 = w.xy[c.pair.0].1 + 40_000.0;
    let north = match (label, c.case) {
        (1, Case::Hidden { sep_m, .. }) => sep_m,
        _ => 0.0,
    };
    (x0 + 120.0 * t_s, y0 + north)
}

fn scan_ns(k: i64) -> i64 {
    (10 + 12 * k) * NS + NS / 10
}

fn polar(w: &World, c: &Cell, site: usize, label: u32, t_s: f64) -> (f64, f64) {
    let g = radar_geom(&w.sites[site]);
    let (x, y) = truth(w, c, label, t_s);
    let (lat, lon) = unproject(&w.frame, x, y).unwrap();
    polar_of(&g, lat, lon, 20_000.0 * FT_M)
}

fn wrap180(d: f64) -> f64 {
    (d + 540.0).rem_euclid(360.0) - 180.0
}

/// What B does in scan `k` of this cell: (emits plots of aircraft 0, emits plots of aircraft 1,
/// B can see the track's position).
fn b_scan(w: &World, c: &Cell, k: i64, rng: &mut Rng) -> (bool, bool, bool) {
    let t = scan_ns(k) as f64 / 1e9;
    match c.case {
        Case::Hidden { after_s, .. } => {
            let first = (((CONFIRM_S + after_s - 10.0 - 0.1) / 12.0).ceil()) as i64;
            (false, k >= first, true)
        }
        Case::Entering { from_s } => (t >= from_s, false, t >= from_s),
        Case::Both { pd } => (rng.unit() < pd, false, true),
        Case::Outage { scans } => (!(OUTAGE_AT..OUTAGE_AT + scans).contains(&k), false, true),
        Case::Shadow { out_s } => {
            let edge = polar(w, c, c.pair.1, 0, out_s).1;
            let before = wrap180(polar(w, c, c.pair.1, 0, 0.0).1 - edge);
            let masked = wrap180(polar(w, c, c.pair.1, 0, t).1 - edge) * before > 0.0;
            (!masked, false, !masked)
        }
    }
}

fn plot(
    w: &World,
    c: &Cell,
    site: usize,
    label: u32,
    k: i64,
    off: i64,
    rng: &mut Rng,
) -> RadarPlot {
    let t_ns = scan_ns(k) - NS / 10 + off + i64::from(label) * 10_000_000;
    let (rho, az) = polar(w, c, site, label, t_ns as f64 / 1e9);
    RadarPlot {
        time_ns: t_ns,
        range_m: rho + SIGMA_RANGE_M * rng.normal(),
        az_deg: (az + SIGMA_AZ_DEG * rng.normal()).rem_euclid(360.0),
        alt_ft: 20_000,
        addr: NO_ADDR,
        label,
        mode_a: NONE_CODE,
    }
}

/// One arrival of a B plot on an A-born track.
#[derive(Clone, Copy)]
struct Arrival {
    /// Run with the scenario's coverage known to the history.
    run_known: u16,
    /// Run when every B scan counts as able to see.
    run_unknown: u16,
    /// B plots on the track before this one.
    joins_before: u16,
    label: u32,
}

#[derive(Default)]
struct Outcome {
    live: usize,
    arrivals: Vec<Arrival>,
    track_scans: u64,
    total_rows: usize,
    flagged_rows: usize,
    flagged: bool,
}

/// The history of every A-born track against B, from the assignment log.
fn arrivals(
    a_site: usize,
    b_site: usize,
    log: &oa_track::fusion::AssignLog,
    reach: &[bool],
    emitted: &[bool],
) -> Vec<Arrival> {
    let mut by_key: BTreeMap<u32, Vec<(i64, usize, u32)>> = BTreeMap::new();
    for i in 0..log.key.len() {
        by_key.entry(log.key[i]).or_default().push((
            log.t_ns[i],
            usize::from(log.radar[i]),
            log.label[i],
        ));
    }
    let mut out = Vec::new();
    for v in by_key.values_mut() {
        v.sort_unstable();
        if v.len() < 3 || v[0].1 != a_site {
            continue;
        }
        let conf = v[2].0;
        let mut known = History {
            joins: v.iter().filter(|e| e.1 == b_site && e.0 <= conf).count() as u16,
            ..History::default()
        };
        let mut unknown = known;
        for k in 0..SCANS {
            let tb = scan_ns(k);
            if tb <= conf {
                continue;
            }
            let joined = v
                .iter()
                .find(|e| e.1 == b_site && (e.0 - tb).abs() < 6 * NS);
            let s = |can: bool| {
                if joined.is_some() {
                    Scan::Joined
                } else if !can {
                    Scan::OutOfReach
                } else if emitted[k as usize] {
                    Scan::Elsewhere
                } else {
                    Scan::Silent
                }
            };
            let n = k as u32 + 1;
            let (rk, ru) = (
                step(&mut known, n, s(reach[k as usize])),
                step(&mut unknown, n, s(true)),
            );
            if let (Some(run_known), Some(run_unknown), Some(j)) = (rk, ru, joined) {
                out.push(Arrival {
                    run_known,
                    run_unknown,
                    joins_before: known.joins - 1,
                    label: j.2,
                });
            }
        }
    }
    out
}

/// One 300 s run of the cell with this seed, the position detector flagging only.
fn run(c: Cell, seed: u64) -> Outcome {
    let w = world(16, 8);
    let mut rng = Rng::from_seed(seed);
    let (a, b) = c.pair;
    let mut plots: Vec<Vec<RadarPlot>> = vec![Vec::new(); w.sites.len()];
    for k in 0..SCANS {
        plots[a].push(plot(&w, &c, a, 0, k, 0, &mut rng));
    }
    let mut reach = Vec::new();
    let mut emitted = Vec::new();
    for k in 0..SCANS {
        let (e0, e1, can) = b_scan(&w, &c, k, &mut rng);
        for (label, e) in [(0u32, e0), (1u32, e1)] {
            if e {
                plots[b].push(plot(&w, &c, b, label, k, NS / 10, &mut rng));
            }
        }
        reach.push(can);
        emitted.push(e0 || e1);
    }
    for list in &mut plots {
        list.sort_by_key(|p| p.time_ns);
    }
    let mut f = network_fusion(&w.sites, true, 4096);
    fusion_set_radar_split(&mut f, true, false);
    let mut out = big_output();
    let mut next = vec![0usize; plots.len()];
    let mut o = Outcome::default();
    for sec in 1..=RUN_S {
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
        for i in 0..out.addr.len() {
            o.total_rows += 1;
            let up = out.flags[i] & O_RADARS_SPLIT != 0;
            o.flagged_rows += usize::from(up);
            o.flagged |= up;
        }
        output_clear(&mut out);
        if sec >= 40 {
            o.track_scans += tracker_live(fusion_tracker(&f)).len() as u64;
        }
    }
    o.live = tracker_live(fusion_tracker(&f)).len();
    o.arrivals = arrivals(a, b, fusion_assign_log(&f), &reach, &emitted);
    o
}

/// The cells: hidden pairs and the look-alikes, near and far.
fn cells() -> Vec<(String, &'static str, Cell)> {
    let mut v = Vec::new();
    for (g, pair) in [("far (7,8)", far()), ("near (8,9)", near())] {
        for after in [12.0f64, 30.0, 120.0] {
            for m in [0.3, 0.5, 1.0, 1.5] {
                v.push((
                    format!("hidden {g} +{after:.0} s {m} NM"),
                    "hidden",
                    Cell {
                        case: Case::Hidden {
                            sep_m: m * NM,
                            after_s: after,
                        },
                        pair,
                    },
                ));
            }
        }
        for from in [100.0f64, 180.0] {
            v.push((
                format!("entering {g} at {from:.0} s"),
                "entering",
                Cell {
                    case: Case::Entering { from_s: from },
                    pair,
                },
            ));
            v.push((
                format!("shadow {g} out at {from:.0} s"),
                "shadow",
                Cell {
                    case: Case::Shadow { out_s: from },
                    pair,
                },
            ));
        }
        for pd in [0.9f64, 0.7] {
            v.push((
                format!("both {g} pd {pd}"),
                "both",
                Cell {
                    case: Case::Both { pd },
                    pair,
                },
            ));
        }
        for n in [3i64, 6] {
            v.push((
                format!("outage {g} {n} scans"),
                "outage",
                Cell {
                    case: Case::Outage { scans: n },
                    pair,
                },
            ));
        }
    }
    v
}

/// Run-length histogram text: counts of arrivals with run 0, 1, 2, ... capped at 12+.
fn hist(runs: &[u16]) -> String {
    let mut h = [0usize; 13];
    for &r in runs {
        h[usize::from(r).min(12)] += 1;
    }
    h.iter()
        .enumerate()
        .filter(|(_, &n)| n > 0)
        .map(|(r, n)| format!("{r}{}:{n}", if r == 12 { "+" } else { "" }))
        .collect::<Vec<_>>()
        .join(" ")
}

fn report(set: u64) -> String {
    let all = cells();
    let mut text = format!(
        "History record: {} bytes (align {}); per track and radar in reach, at most 8 radars per track.\nseed set {set}: seeds {:?}\n\n",
        std::mem::size_of::<History>(),
        std::mem::align_of::<History>(),
        seeds(set)
    );
    let results: Vec<Vec<Outcome>> = all
        .iter()
        .map(|(_, _, c)| seeds(set).map(|s| run(*c, s)).collect())
        .collect();
    text += "TABLE 1: hidden cells. hidden = live tracks at the end < 2; merge = a B plot of aircraft 2 joined an A-born track; run histogram is the silent run before that join (known = unknown here); detector = position detector's flag up at any time in a hidden run\n";
    for ((name, fam, _), outs) in all.iter().zip(&results) {
        if *fam != "hidden" {
            continue;
        }
        let hidden: Vec<&Outcome> = outs.iter().filter(|o| o.live < 2).collect();
        let runs: Vec<u16> = hidden
            .iter()
            .filter_map(|o| o.arrivals.iter().find(|a| a.label == 1))
            .map(|a| a.run_known)
            .collect();
        text += &format!(
            "{name}: {} runs; hidden {}; merge event in {}; run at join [{}]; detector flagged {}/{}\n",
            outs.len(),
            hidden.len(),
            runs.len(),
            hist(&runs),
            hidden.iter().filter(|o| o.flagged).count(),
            hidden.len()
        );
    }
    text += "\nTABLE 2: look-alike cells. arrivals by run (known coverage | coverage unknown to the history); track-scans from 40 s; detector rows flagged\n";
    for ((name, fam, _), outs) in all.iter().zip(&results) {
        if *fam == "hidden" {
            continue;
        }
        let kn: Vec<u16> = outs
            .iter()
            .flat_map(|o| o.arrivals.iter().map(|a| a.run_known))
            .collect();
        let un: Vec<u16> = outs
            .iter()
            .flat_map(|o| o.arrivals.iter().map(|a| a.run_unknown))
            .collect();
        text += &format!(
            "{name}: {} runs; arrivals {}; known [{}] | unknown [{}]; track-scans {}; detector flagged rows {}/{} in {} runs\n",
            outs.len(),
            kn.len(),
            hist(&kn),
            hist(&un),
            outs.iter().map(|o| o.track_scans).sum::<u64>(),
            outs.iter().map(|o| o.flagged_rows).sum::<usize>(),
            outs.iter().map(|o| o.total_rows).sum::<usize>(),
            outs.iter().filter(|o| o.flagged).count(),
        );
    }
    // The rule "run >= N at an arrival".
    text += "\nTABLE 3: rule 'B could see the track for N scans and was silent, then a plot joined', N tried. caught = share of hidden runs with a label-1 arrival of run >= N, by delay class and pooled; det = share the position detector flagged; either = caught by the rule or the detector. false = arrivals of run >= N per 1000 track-scans over the look-alike cells; any = share of look-alike runs with at least one such arrival.\n";
    let delay_of = |n: &str| -> &'static str {
        if n.contains("+12 s") {
            "+12 s"
        } else if n.contains("+30 s") {
            "+30 s"
        } else {
            "+120 s"
        }
    };
    for n in NS_TRIED {
        let mark = if n == CHOSEN_N { " <- chosen" } else { "" };
        text += &format!("N = {n}{mark}\n");
        for d in ["+12 s", "+30 s", "+120 s", "all"] {
            let (mut hid, mut caught, mut det, mut either) = (0, 0, 0, 0);
            for ((name, fam, _), outs) in all.iter().zip(&results) {
                if *fam != "hidden" || (d != "all" && delay_of(name) != d) {
                    continue;
                }
                for o in outs.iter().filter(|o| o.live < 2) {
                    hid += 1;
                    let c = o.arrivals.iter().any(|a| a.label == 1 && a.run_known >= n);
                    caught += usize::from(c);
                    det += usize::from(o.flagged);
                    either += usize::from(c || o.flagged);
                }
            }
            text += &format!(
                "  hidden {d}: {hid} hidden runs; rule caught {caught} = {:.1}%; detector {det} = {:.1}%; either {either} = {:.1}%\n",
                100.0 * caught as f64 / hid.max(1) as f64,
                100.0 * det as f64 / hid.max(1) as f64,
                100.0 * either as f64 / hid.max(1) as f64
            );
        }
        for (label, fams, unknown) in [
            ("both pd .9 / .7", &["both"][..], false),
            ("outage 3 / 6", &["outage"][..], false),
            ("entering, coverage known", &["entering"][..], false),
            ("entering, coverage unknown", &["entering"][..], true),
            ("shadow, coverage known", &["shadow"][..], false),
            ("shadow, coverage unknown", &["shadow"][..], true),
            (
                "all look-alikes, coverage known",
                &["both", "outage", "entering", "shadow"][..],
                false,
            ),
            (
                "all look-alikes, coverage unknown",
                &["both", "outage", "entering", "shadow"][..],
                true,
            ),
        ] {
            let (mut ts, mut ev, mut runs, mut any, mut dany, mut eany) =
                (0u64, 0usize, 0usize, 0usize, 0usize, 0usize);
            for ((_, fam, _), outs) in all.iter().zip(&results) {
                if !fams.contains(fam) {
                    continue;
                }
                for o in outs {
                    let e = o
                        .arrivals
                        .iter()
                        .filter(|a| (if unknown { a.run_unknown } else { a.run_known }) >= n)
                        .count();
                    ts += o.track_scans;
                    ev += e;
                    runs += 1;
                    any += usize::from(e > 0);
                    dany += usize::from(o.flagged);
                    eany += usize::from(e > 0 || o.flagged);
                }
            }
            text += &format!(
                "  false, {label}: {ev} arrivals / {ts} track-scans = {:.2} per 1000; runs with any {any}/{runs} = {:.1}%; detector runs with a flag {dany}/{runs}; either {eany}/{runs}\n",
                1000.0 * ev as f64 / ts.max(1) as f64,
                100.0 * any as f64 / runs.max(1) as f64
            );
        }
    }
    text += "\nTABLE 4: per hidden cell, hidden runs and the share caught at each N (rule), the detector, and either at the chosen N\n";
    for ((name, fam, _), outs) in all.iter().zip(&results) {
        if *fam != "hidden" {
            continue;
        }
        let hid: Vec<&Outcome> = outs.iter().filter(|o| o.live < 2).collect();
        let cols: Vec<String> = NS_TRIED
            .iter()
            .map(|&n| {
                format!(
                    "N{n}:{}",
                    hid.iter()
                        .filter(|o| o.arrivals.iter().any(|a| a.label == 1 && a.run_known >= n))
                        .count()
                )
            })
            .collect();
        let either = hid
            .iter()
            .filter(|o| {
                o.flagged
                    || o.arrivals
                        .iter()
                        .any(|a| a.label == 1 && a.run_known >= CHOSEN_N)
            })
            .count();
        text += &format!(
            "{name}: hidden {}; {}; detector {}; either at N{CHOSEN_N} {either}\n",
            hid.len(),
            cols.join(" "),
            hid.iter().filter(|o| o.flagged).count()
        );
    }
    text
}

/// Set 0, the seeds 1 to 200 the threshold was chosen on. Report only.
// REQ: OA-TRK-323, OA-TRK-429, OA-TRK-431
#[test]
#[ignore = "report: 200 seeds per cell, always fails to print"]
fn radar_history_report_set0() {
    panic!("{}", report(0));
}

/// Set 1, seeds 1001 to 1200, run once with the threshold fixed from set 0. Report only.
// REQ: OA-TRK-323, OA-TRK-429, OA-TRK-431
#[test]
#[ignore = "report: 200 seeds per cell, always fails to print"]
fn radar_history_report_set1_heldout() {
    panic!("{}", report(1));
}

// REQ: OA-TRK-323, OA-TRK-431
#[test]
fn the_history_record_is_eight_bytes_and_counts_silent_scans_once() {
    assert_eq!(std::mem::size_of::<History>(), 8);
    let mut h = History::default();
    assert_eq!(step(&mut h, 1, Scan::Silent), None);
    assert_eq!(step(&mut h, 1, Scan::Silent), None, "a scan counts once");
    assert_eq!(step(&mut h, 2, Scan::OutOfReach), None);
    assert_eq!(step(&mut h, 3, Scan::Silent), None);
    assert_eq!(step(&mut h, 4, Scan::Silent), None);
    assert_eq!(h.silent_run, 3);
    assert_eq!(step(&mut h, 5, Scan::Joined), Some(3));
    assert_eq!((h.silent_run, h.joins), (0, 1));
    assert_eq!(step(&mut h, 6, Scan::Silent), None);
    assert_eq!(step(&mut h, 7, Scan::Elsewhere), None);
    assert_eq!(h.silent_run, 0);
}

// REQ: OA-TRK-323, OA-TRK-431
#[test]
fn a_hidden_aircraft_starting_ten_scans_after_confirmation_arrives_after_a_run_of_ten() {
    // Far radars, 0.5 NM, 120 s after confirmation: the two aircraft merge in every seed.
    let c = Cell {
        case: Case::Hidden {
            sep_m: 0.5 * NM,
            after_s: 120.0,
        },
        pair: far(),
    };
    for seed in 1..=3 {
        let o = run(c, seed);
        assert_eq!(o.live, 1, "seed {seed}: merged");
        let a = o
            .arrivals
            .iter()
            .find(|a| a.label == 1)
            .expect("an arrival");
        assert_eq!(
            (a.run_known, a.run_unknown, a.joins_before),
            (10, 10, 0),
            "seed {seed}"
        );
    }
}

// REQ: OA-TRK-323, OA-TRK-431
#[test]
fn an_aircraft_seen_by_both_radars_every_scan_arrives_with_no_silent_scans() {
    let c = Cell {
        case: Case::Both { pd: 1.0 },
        pair: near(),
    };
    let o = run(c, 1);
    assert_eq!(o.live, 1);
    assert!(o
        .arrivals
        .iter()
        .all(|a| a.run_known == 0 && a.run_unknown == 0));
}
