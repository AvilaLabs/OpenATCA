//! The network fusion profile at scale (R4a): about 120 sites in 15 work units and the 543-site
//! generated contiguous-US grid in 68 units. Synthetic aircraft cross work-unit boundaries and
//! must keep exactly one track each (no duplicate, no drop, no swap), also when two fly close
//! together and when a sensor, or a whole unit, is lost mid-crossing. An ignored release-mode test
//! measures the reserved memory and the time per scan with about 7,000 aircraft.
//!
//! A work unit is a group of `MAX_RADARS` (8) consecutive sites in physical-sensor-id order
//! (`fusion.rs`); the tracker is one shared table, so a "hand-off" between units is a change in
//! which units' sites supply the plots of one aircraft.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod network_world;

use network_world::*;
use oa_track::fusion::{
    fusion_advance, fusion_assign_log, fusion_config, fusion_finish, fusion_network_owned_bytes,
    fusion_new_network, fusion_plots_for_sensor, fusion_stats, fusion_tracker,
    fusion_tracker_config, fusion_tracker_stats, AssignLog, FusionStats,
};
use oa_track::fusion_params::{
    BUCKET_EVENTS_MAX, MAX_BUCKET_PLOTS, MAX_NETWORK_RADARS, MAX_PENDING, MAX_RADARS,
    MAX_RADAR_NETWORK_UNITS, NETWORK_BUCKET_EVENTS_MAX, NETWORK_PENDING_MAX,
    NETWORK_RADAR_PLOTS_MAX,
};
use oa_track::radar::{polar_of, radar_geom, RadarPlot, RadarSite, FT_M, NONE_CODE};
use oa_track::{output_new, tracker_live, TrackOutput, DEFAULT_CONFIG, NO_ADDR};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

thread_local! {
    /// Design B with the calibrated join and the may-be-two group (row w1-10), for the starvation
    /// tests that have a `b_on_` twin. Off unless that twin sets it; per test thread.
    static DESIGN_B: Cell<u8> = const { Cell::new(0) };
}

/// Turns design B and the may-be-two group on in `f` when the thread's switch is set.
fn design_b(f: &mut oa_track::fusion::Fusion) {
    let mode = DESIGN_B.with(Cell::get);
    // 4: mode 1 with the local tables eight times the shipped sizes (read when a table is made);
    // 5: the join after 3 observations one window apart; 6: after 2 observations one window apart.
    let knobs: [usize; 8] = match mode {
        4 => [32_768, 65_536, 2048, 2048, 32_768, 0, 0, 0],
        5 => [0, 0, 0, 0, 0, 3, 1, 0],
        6 => [0, 0, 0, 0, 0, 2, 1, 0],
        _ => [0; 8],
    };
    for (slot, v) in oa_track::fusion::LOCAL_SIZES.iter().zip(knobs) {
        slot.store(v, std::sync::atomic::Ordering::Relaxed);
    }
    if mode > 0 {
        oa_track::fusion::fusion_set_local_tracks(f, true, 400.0);
        oa_track::fusion::fusion_set_local_calibrated(f, 8, 0.25 * 1852.0);
        oa_track::fusion::fusion_set_local_maybe(f);
        // 2: the gate as well (a radar pair is split only while calibrated, with the table guard).
        oa_track::fusion::fusion_set_local_gated(f, mode == 2);
        // 3: plots fused unless the track is contested.
        oa_track::fusion::fusion_set_local_contested(f, mode == 3);
    }
}

/// The 543-site fusions reserve about 7 GB each; the tests that build one take turns.
static HEAVY: Mutex<()> = Mutex::new(());

struct Outcome {
    live: Vec<(u32, i64)>,
    started: u64,
    log: Vec<(u32, u32, u16)>,
    /// Per flight: the units whose sites supplied its plots in the first and last fifth.
    early_units: Vec<BTreeSet<usize>>,
    late_units: Vec<BTreeSet<usize>>,
    /// Per flight: the end of its life, ns.
    flight_end_ns: Vec<i64>,
    units: u8,
}

/// Runs the flights through the network profile for `t_end_s` seconds.
fn run_flights(
    w: &World,
    flights: &[Flight],
    t_end_s: i64,
    lost: &dyn Fn(usize, i64) -> bool,
) -> Outcome {
    let _turn = (w.sites.len() > 256).then(|| HEAVY.lock().unwrap_or_else(|e| e.into_inner()));
    let mut f = network_fusion(&w.sites, true, DEFAULT_CONFIG.max_tracks);
    let (plots, mut seen) = world_plots(w, flights, lost);
    let mut out = big_output();
    drive(&mut f, w, &plots, t_end_s, &mut out);
    // The tracks alive before the run is flushed.
    let live = tracker_live(fusion_tracker(&f));
    fusion_finish(&mut f, t_end_s * NS, &mut out);
    let stats = fusion_stats(&f);
    assert_eq!(stats.plots_source_refused, 0, "{stats:?}");
    assert_eq!(stats.pending_overflow, 0, "{stats:?}");
    assert_eq!(stats.scratch_full, 0, "{stats:?}");
    let al = fusion_assign_log(&f);
    let log = (0..al.key.len())
        .map(|i| (al.label[i], al.key[i], al.radar[i]))
        .collect();
    let (mut early, mut late) = (Vec::new(), Vec::new());
    for s in &mut seen {
        s.sort_unstable();
        let n = s.len();
        let fifth = (n / 5).max(1);
        early.push(s[..fifth].iter().map(|&(_, si)| unit_of(si)).collect());
        late.push(s[n - fifth..].iter().map(|&(_, si)| unit_of(si)).collect());
    }
    Outcome {
        live,
        started: fusion_tracker_stats(&f).started,
        log,
        early_units: early,
        late_units: late,
        flight_end_ns: flights.iter().map(|f| (f.t1_s * 1e9) as i64).collect(),
        units: stats.network_units,
    }
}

/// Exactly one track per aircraft: no duplicate (a label on two keys), no swap or merge (a key on
/// two labels), none started twice, none dropped (alive and updated at the end).
fn assert_one_track_each(o: &Outcome, flights: usize) {
    let mut keys_of: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    let mut labels_of: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for &(label, key, _) in &o.log {
        keys_of.entry(label).or_default().insert(key);
        labels_of.entry(key).or_default().insert(label);
    }
    assert_eq!(keys_of.len(), flights, "aircraft that ever got a track");
    for (label, keys) in &keys_of {
        assert_eq!(keys.len(), 1, "aircraft {label} had tracks {keys:?}");
    }
    for (key, labels) in &labels_of {
        assert_eq!(labels.len(), 1, "track {key} carried aircraft {labels:?}");
    }
    assert_eq!(o.started as usize, flights, "tracks ever started");
    assert_eq!(o.live.len(), flights, "tracks alive at the end");
    for &(key, newest) in &o.live {
        // GUESS: a track still fed is updated within two rotations (24 s) of its aircraft's end.
        let label = *labels_of[&key].iter().next().unwrap() as usize;
        assert!(
            o.flight_end_ns[label] - newest <= 2 * PERIOD_NS,
            "track {key} went stale"
        );
    }
}

fn clean_crossings(n_sites: usize, cols: usize, units: u8, cap: usize) {
    let w = world(n_sites, cols);
    let pairs = boundary_pairs(&w, cap);
    assert!(pairs.len() >= 8);
    let flights: Vec<Flight> = pairs
        .iter()
        .enumerate()
        .map(|(k, &(a, b))| {
            crossing(
                &w,
                a,
                b,
                alt_of(k),
                220.0,
                10_000.0 + 3_000.0 * (k % 7) as f64,
            )
        })
        .collect();
    let t_end = flights.iter().map(|f| f.t1_s as i64).max().unwrap() + 5;
    let o = run_flights(&w, &flights, t_end, &|_, _| false);
    assert_eq!(o.units, units);
    for i in 0..flights.len() {
        assert_ne!(
            o.early_units[i], o.late_units[i],
            "flight {i} never changed units"
        );
    }
    if n_sites > 256 {
        // Source ordinals past a byte (the defect fixed with the 68-unit ceiling) carry plots.
        assert!(o.log.iter().any(|row| row.2 > 255));
    }
    assert_one_track_each(&o, flights.len());
}

/// Two aircraft side by side, 3 km apart (GUESS: 1.6 NM, near the 3 NM en route minimum), at one
/// altitude and nearly one speed, crossing a unit boundary together.
fn close_pair(n_sites: usize, cols: usize) {
    let w = world(n_sites, cols);
    let (a, b) = boundary_pairs(&w, 1)[0];
    let flights = [
        crossing(&w, a, b, 24_000, 220.0, 20_000.0),
        crossing(&w, a, b, 24_000, 232.0, 23_000.0),
    ];
    let t_end = flights.iter().map(|f| f.t1_s as i64).max().unwrap() + 5;
    let o = run_flights(&w, &flights, t_end, &|_, _| false);
    for i in 0..2 {
        assert_ne!(
            o.early_units[i], o.late_units[i],
            "flight {i} never changed units"
        );
    }
    assert_one_track_each(&o, 2);
}

/// One sensor (the nearest site of the leaving unit), then the whole leaving unit, is lost at the
/// middle of the crossing.
fn sensor_lost(n_sites: usize, cols: usize) {
    let w = world(n_sites, cols);
    let pairs = boundary_pairs(&w, 6);
    let flights: Vec<Flight> = pairs
        .iter()
        .enumerate()
        .map(|(k, &(a, b))| crossing(&w, a, b, alt_of(k), 220.0, 20_000.0))
        .collect();
    let mid_ns = |k: usize| ((flights[k].t0_s + flights[k].t1_s) / 2.0 * 1e9) as i64;
    let t_end = flights.iter().map(|f| f.t1_s as i64).max().unwrap() + 5;
    // One sensor: the leaving site of every flight stops at mid-flight.
    let lone: BTreeSet<usize> = pairs.iter().map(|&(a, _)| a).collect();
    let o = run_flights(&w, &flights, t_end, &|si, t| {
        lone.contains(&si)
            && pairs
                .iter()
                .enumerate()
                .any(|(k, &(a, _))| a == si && t >= mid_ns(k))
    });
    assert_one_track_each(&o, flights.len());
    // The whole leaving unit of every flight.
    let o = run_flights(&w, &flights, t_end, &|si, t| {
        pairs
            .iter()
            .enumerate()
            .any(|(k, &(a, _))| unit_of(si) == unit_of(a) && t >= mid_ns(k))
    });
    assert_one_track_each(&o, flights.len());
}

const _: () = assert!(MAX_NETWORK_RADARS >= 543);

// REQ: OA-TRK-291, OA-TRK-421
#[test]
fn the_network_event_capacity_covers_every_source_at_the_per_source_plot_limit() {
    assert_eq!(
        NETWORK_BUCKET_EVENTS_MAX,
        NETWORK_PENDING_MAX + MAX_NETWORK_RADARS * NETWORK_RADAR_PLOTS_MAX
    );
    assert_eq!(
        BUCKET_EVENTS_MAX,
        MAX_PENDING + MAX_RADARS * MAX_BUCKET_PLOTS
    );
    assert_eq!(MAX_NETWORK_RADARS, 544);
}

// REQ: OA-TRK-291, OA-TRK-419
#[test]
fn network_limits_fit_the_543_site_grid() {
    assert_eq!(MAX_RADAR_NETWORK_UNITS, 543usize.div_ceil(MAX_RADARS));
    let _turn = HEAVY.lock().unwrap_or_else(|e| e.into_inner());
    let w = world(MAX_NETWORK_RADARS, 32);
    let tc = fusion_tracker_config(&DEFAULT_CONFIG, &w.sites);
    assert!(fusion_new_network(&fusion_config(tc), &w.sites).is_ok());
    let w = world(MAX_NETWORK_RADARS + 1, 32);
    assert!(fusion_new_network(&fusion_config(tc), &w.sites).is_err());
}

// REQ: OA-TRK-291, OA-TRK-419
#[test]
fn one_track_per_aircraft_across_unit_boundaries_at_120_sites() {
    // 12 columns x 10 rows = 120 sites = 15 units.
    clean_crossings(120, 12, 15, 12);
}

// REQ: OA-TRK-291, OA-TRK-419
#[test]
fn one_track_per_aircraft_across_unit_boundaries_at_543_sites() {
    // 24 columns, 22 full rows and 15 sites: 543 sites = 68 units (67 of 8, one of 7), the
    // profile's ceiling of ceil(543 / 8).
    clean_crossings(543, 24, 68, 24);
}

// REQ: OA-TRK-053, OA-TRK-419
#[test]
fn two_close_aircraft_keep_their_identities_across_a_boundary_at_120_sites() {
    close_pair(120, 12);
}

// REQ: OA-TRK-053, OA-TRK-419
#[test]
fn two_close_aircraft_keep_their_identities_across_a_boundary_at_543_sites() {
    close_pair(543, 24);
}

// REQ: OA-TRK-082, OA-TRK-419
#[test]
fn a_lost_sensor_or_unit_mid_crossing_keeps_one_track_at_120_sites() {
    sensor_lost(120, 12);
}

// REQ: OA-TRK-082, OA-TRK-419
#[test]
fn a_lost_sensor_or_unit_mid_crossing_keeps_one_track_at_543_sites() {
    sensor_lost(543, 24);
}

/// The sites and the (time, site, plot) rows of the generated grid, in time order.
type RealPlots = (Vec<RadarSite>, Vec<(i64, usize, RadarPlot)>);

/// The generated 543-site grid's plots over the real 13 Nov 2026 hour (`oa-sensorsim --grid 70`,
/// files `sites.tsv` and `site-<sac>-<sic>.plots.csv`), read from the directory named by
/// `OPENATCA_R4_PLOTS_DIR`; `None` if it is unset.
fn real_grid(n_sites: usize) -> Option<RealPlots> {
    let dir = std::path::PathBuf::from(std::env::var_os("OPENATCA_R4_PLOTS_DIR")?);
    // seal-allow: an ignored measurement reads generated plot files from a directory the caller names.
    let tsv = std::fs::read_to_string(dir.join("sites.tsv")).unwrap();
    let mut sites = Vec::new();
    let mut names = Vec::new();
    for line in tsv.lines().skip(1).take(n_sites) {
        let c: Vec<&str> = line.split('\t').collect();
        let sensor = (sites.len() + 1) as u16;
        sites.push(RadarSite {
            lat_deg: c[3].parse().unwrap(),
            lon_deg: c[4].parse().unwrap(),
            height_m: c[5].parse().unwrap(),
            sigma_range_m: SIGMA_RANGE_M,
            sigma_az_deg: SIGMA_AZ_DEG,
            range_quantum_m: 0.0,
            alt_quantum_ft: 100,
            period_ns: (c[6].parse::<f64>().unwrap() * 1e9) as i64,
            // The clip window starts here and every simulated radar's first revolution with it.
            epoch_ns: 1_794_598_200_000_000_000,
            sensor,
        });
        names.push(format!("site-{}-{}", c[0], c[1]));
    }
    let mut plots = Vec::new();
    for (si, name) in names.iter().enumerate() {
        // seal-allow: an ignored measurement reads generated plot files from a directory the caller names.
        let csv = std::fs::read_to_string(dir.join(format!("{name}.plots.csv"))).unwrap();
        for line in csv.lines().skip(1) {
            let c: Vec<&str> = line.split(',').collect();
            let t: i64 = c[0].parse().unwrap();
            plots.push((
                t,
                si,
                RadarPlot {
                    time_ns: t,
                    range_m: c[3].parse().unwrap(),
                    az_deg: c[4].parse().unwrap(),
                    alt_ft: c[5].parse().unwrap_or(0),
                    addr: if c[7].is_empty() {
                        NO_ADDR
                    } else {
                        c[7].parse().unwrap()
                    },
                    label: c[8].parse().unwrap_or(NO_ADDR),
                    mode_a: if c[6].is_empty() {
                        NONE_CODE
                    } else {
                        u16::from_str_radix(c[6], 8).unwrap()
                    },
                },
            ));
        }
    }
    plots.sort_by_key(|p| (p.0, p.1));
    Some((sites, plots))
}

/// Memory and time with the real plots of the first `n_sites` sites, the first `seconds` of the
/// hour, one second per call. The first 60 s (tracks forming) are not in the time figures.
/// CPU time of this thread in nanoseconds (Linux), which does not count a busy machine's waits.
fn thread_cpu_ns() -> u64 {
    // seal-allow: a /proc file of this thread.
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

fn measure_real(n_sites: usize, seconds: i64) {
    let Some((sites, plots)) = real_grid(n_sites) else {
        println!("R4A: OPENATCA_R4_PLOTS_DIR is unset; nothing measured");
        return;
    };
    let mut f = network_fusion(&sites, false, 16_384);
    let owned = fusion_network_owned_bytes(&f);
    let start_ns = 1_794_598_200_000_000_000i64;
    let mut out = output_new(1 << 18);
    let mut next = 0usize;
    let mut per_site: Vec<Vec<RadarPlot>> = vec![Vec::new(); sites.len()];
    let (mut cpu_total, mut cpu_worst) = (0u64, 0u64);
    let (mut timed, mut worst, mut timed_s) =
        (std::time::Duration::ZERO, std::time::Duration::ZERO, 0i64);
    for sec in 1..=seconds {
        let until = start_ns + sec * NS;
        for v in &mut per_site {
            v.clear();
        }
        while next < plots.len() && plots[next].0 < until {
            per_site[plots[next].1].push(plots[next].2);
            next += 1;
        }
        let step = std::time::Instant::now();
        let cpu0 = thread_cpu_ns();
        for (si, v) in per_site.iter().enumerate() {
            if !v.is_empty() {
                fusion_plots_for_sensor(&mut f, sites[si].sensor, v);
            }
        }
        fusion_advance(&mut f, until, &mut out);
        let d = step.elapsed();
        let cpu = thread_cpu_ns().saturating_sub(cpu0);
        if sec > 60 {
            cpu_total += cpu;
            cpu_worst = cpu_worst.max(cpu);
            timed += d;
            timed_s += 1;
            worst = worst.max(d);
        }
    }
    // seal-allow: a /proc file of this process.
    let rss_mib = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
        })
        .map_or(f64::NAN, |kib| kib / 1024.0);
    let st = fusion_stats(&f);
    println!(
        "R4A {n_sites} sites {} units, {seconds} s of the hour, {} plots in: reserved {owned} B ({:.1} MiB), \
         peak RSS {rss_mib:.0} MiB, {:.3} s per 12 s rotation, worst 1 s call {:.1} ms, CPU {:.3} s per rotation, worst CPU call {:.1} ms, live tracks {}, \
         overflow {} refused {} scratch_full {} pending_peak {} pairs_peak {}",
        st.network_units,
        st.plots_in,
        owned as f64 / 1_048_576.0,
        timed.as_secs_f64() * 12.0 / timed_s.max(1) as f64,
        worst.as_secs_f64() * 1e3,
        cpu_total as f64 * 1e-9 * 12.0 / timed_s.max(1) as f64,
        cpu_worst as f64 * 1e-6,
        tracker_live(fusion_tracker(&f)).len(),
        st.bucket_plot_overflow,
        st.plots_refused,
        st.scratch_full,
        st.pending_peak,
        st.bucket_pairs_peak,
    );
}

// REQ: OA-TRK-291
// Run: OPENATCA_R4_PLOTS_DIR=<dir> cargo test --release -p oa-track --test network_scale \
//   -- --ignored --nocapture
#[test]
#[ignore = "timing and memory measurement over generated real-hour plots, release mode"]
fn memory_and_time_per_rotation_on_the_real_hour() {
    let seconds = std::env::var("OPENATCA_R4_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(150);
    let sizes = std::env::var("OPENATCA_R4_SITES").unwrap_or_else(|_| "120,543".into());
    for n in sizes.split(',') {
        measure_real(n.parse().unwrap(), seconds);
    }
}

/// An aircraft for the two-unit tests: radar `a` (site 7, unit 0) and radar `b` (site 8, unit 1)
/// each see it or not, with their own Mode A code, and `b` sees it at its own height.
#[derive(Clone, Copy)]
struct Craft {
    fl: Flight,
    seen_a: bool,
    seen_b: bool,
    code_a: u16,
    code_b: u16,
    alt_b_ft: i32,
}

fn craft(fl: Flight) -> Craft {
    Craft {
        fl,
        seen_a: true,
        seen_b: true,
        code_a: NONE_CODE,
        code_b: NONE_CODE,
        alt_b_ft: fl.alt_ft,
    }
}

/// A flight over the middle of sites 7 and 8, 40 km north of them, at 60 m/s east, 20,000 ft.
fn mid_flight(w: &World, north_m: f64) -> Flight {
    Flight {
        x0: (w.xy[7].0 + w.xy[8].0) / 2.0,
        y0: w.xy[7].1 + 40_000.0 + north_m,
        vx: 60.0,
        vy: 0.0,
        alt_ft: 20_000,
        t0_s: 0.0,
        t1_s: 100.0,
    }
}

struct TwoUnitRun {
    live: Vec<(u32, i64)>,
    assign: AssignLog,
    stats: FusionStats,
    out: TrackOutput,
}

/// Noiseless plots of `fl` from site `si` at `t_ns`.
fn plot_at(
    w: &World,
    si: usize,
    fl: &Flight,
    t_ns: i64,
    alt_ft: i32,
    code: u16,
    label: u32,
) -> RadarPlot {
    let (x, y) = fl.at(t_ns as f64 / 1e9);
    let (lat, lon) = oa_geo::aeqd::unproject(&w.frame, x, y).unwrap();
    let h = f64::from(alt_ft) * FT_M;
    let (rho, az) = polar_of(&radar_geom(&w.sites[si]), lat, lon, h);
    RadarPlot {
        time_ns: t_ns,
        range_m: rho,
        az_deg: az,
        alt_ft,
        addr: NO_ADDR,
        label,
        mode_a: code,
    }
}

/// The aircraft seen by sites 7 and 8 (units 0 and 1) every 12 s from 10 s, site 8 `b_offset_ns`
/// later, and nothing else, run to `t_end_s`.
fn two_unit_run(crafts: &[Craft], b_offset_ns: i64, t_end_s: i64) -> TwoUnitRun {
    two_unit_scans(crafts, b_offset_ns, t_end_s, 4)
}

/// [`two_unit_run`] with `scans` radar scans of each site instead of four.
fn two_unit_scans(crafts: &[Craft], b_offset_ns: i64, t_end_s: i64, scans: i64) -> TwoUnitRun {
    let w = world(16, 8);
    let (a, b) = (7usize, 8usize);
    assert_ne!(unit_of(a), unit_of(b));
    let mut plots: Vec<Vec<RadarPlot>> = vec![Vec::new(); w.sites.len()];
    for k in 0..scans {
        for (i, c) in crafts.iter().enumerate() {
            let t = (10 + 12 * k) * NS + i as i64 * 10_000_000;
            if c.seen_a {
                plots[a].push(plot_at(&w, a, &c.fl, t, c.fl.alt_ft, c.code_a, i as u32));
            }
            if c.seen_b {
                let tb = t + b_offset_ns;
                plots[b].push(plot_at(&w, b, &c.fl, tb, c.alt_b_ft, c.code_b, i as u32));
            }
        }
    }
    let mut f = network_fusion(&w.sites, true, 4096);
    design_b(&mut f);
    let mut out = big_output();
    drive(&mut f, &w, &plots, t_end_s, &mut out);
    TwoUnitRun {
        live: tracker_live(fusion_tracker(&f)),
        assign: fusion_assign_log(&f).clone(),
        stats: *fusion_stats(&f),
        out,
    }
}

// REQ: OA-TRK-291, OA-TRK-419
#[test]
fn two_unit_same_bucket_confirmation_keeps_both_hypotheses() {
    // RULESET E7: identity needs a full identifier; when it cannot be settled both candidates
    // are kept, and showing an aircraft twice is better than hiding one. Both are source-local
    // keys, not an aircraft address.
    let w = world(16, 8);
    let r = two_unit_run(&[craft(mid_flight(&w, 0.0))], NS / 10, 60);
    assert_eq!(r.live.len(), 2, "hypotheses of one aircraft: {:?}", r.live);
    assert!(
        r.live.iter().all(|l| l.0 >= oa_track::RADAR_KEY_BASE),
        "{:?}",
        r.live
    );
}

/// The same aircraft with the second radar two seconds later: its third plot falls in a later
/// bucket and is associated with the first radar's track, so there is one track.
// REQ: OA-TRK-291, OA-TRK-419
#[test]
fn two_unit_later_bucket_confirmation_is_associated_with_the_first_track() {
    let w = world(16, 8);
    let r = two_unit_run(&[craft(mid_flight(&w, 0.0))], 2 * NS, 60);
    assert_eq!(r.live.len(), 1, "tracks of one aircraft: {:?}", r.live);
}

/// Two real aircraft 3 km apart at one height, anonymous, radar A seeing only the first and radar
/// B only the second, both confirming in the bucket of 34 s: both have tracks at 47 s, one scan of
/// radar B (46.1 s) after the confirmation.
// REQ: OA-TRK-053, OA-TRK-419
#[test]
fn two_unit_close_aircraft_each_seen_by_one_radar_both_keep_tracks() {
    let w = world(16, 8);
    let mut first = craft(mid_flight(&w, 0.0));
    first.seen_b = false;
    let mut second = craft(mid_flight(&w, 3_000.0));
    second.seen_a = false;
    let r = two_unit_run(&[first, second], NS / 10, 47);
    assert_eq!(
        r.live.len(),
        2,
        "tracks at 47 s: {:?} {:?}",
        r.live,
        r.stats
    );
}

/// The same pair with both radars seeing both.
// REQ: OA-TRK-053, OA-TRK-419
#[test]
fn two_unit_close_aircraft_each_seen_by_both_radars_each_keep_a_track() {
    let w = world(16, 8);
    let crafts = [craft(mid_flight(&w, 0.0)), craft(mid_flight(&w, 3_000.0))];
    let r = two_unit_run(&crafts, NS / 10, 60);
    // Both radars start cold on both aircraft: two to four source hypotheses (RULESET E7 keeps
    // them), never fewer than one per aircraft.
    let n = r.live.len();
    assert_eq!(
        n.clamp(2, 4),
        n,
        "tracks at 60 s: {:?} {:?}",
        r.live,
        r.stats
    );
}

/// Two aircraft at one height crossing at one point at 34 s on opposite headings, A seeing one and
/// B the other: both have tracks.
// REQ: OA-TRK-053, OA-TRK-419
#[test]
fn two_unit_opposite_headings_crossing_at_one_point_keep_both_tracks() {
    let w = world(16, 8);
    let mut east = craft(mid_flight(&w, 0.0));
    east.seen_b = false;
    east.fl.x0 -= 60.0 * 34.0;
    let mut west = craft(mid_flight(&w, 0.0));
    west.seen_a = false;
    west.fl.vx = -60.0;
    west.fl.x0 += 60.0 * 34.1;
    let r = two_unit_run(&[east, west], NS / 10, 47);
    assert_eq!(r.live.len(), 2, "{:?}", r.live);
}

/// The run is a pure function of its input: twice gives equal rows, tracks and counters.
// REQ: OA-TRK-291, OA-TRK-419
#[test]
fn two_unit_run_replays_identically() {
    let w = world(16, 8);
    let crafts = [craft(mid_flight(&w, 0.0)), craft(mid_flight(&w, 3_000.0))];
    let (x, y) = (
        two_unit_run(&crafts, NS / 10, 60),
        two_unit_run(&crafts, NS / 10, 60),
    );
    assert_eq!(x.live, y.live);
    assert_eq!(x.stats, y.stats);
    assert_eq!(x.out, y.out);
}

/// A flight like [`mid_flight`] that lasts the long runs below.
fn long_flight(w: &World, north_m: f64) -> Flight {
    Flight {
        t1_s: 400.0,
        ..mid_flight(w, north_m)
    }
}

/// Per key: the longest time between two plots applied to it, the targets (scoring labels) whose
/// plots it took and how many plots it took, from the assignment log. `end_ns` closes the last gap.
fn key_gaps(r: &TwoUnitRun, end_ns: i64) -> BTreeMap<u32, (i64, BTreeSet<u32>, usize)> {
    let mut out: BTreeMap<u32, (i64, BTreeSet<u32>, usize, i64)> = BTreeMap::new();
    for i in 0..r.assign.key.len() {
        let e = out
            .entry(r.assign.key[i])
            .or_insert((0, BTreeSet::new(), 0, r.assign.t_ns[i]));
        e.0 = e.0.max(r.assign.t_ns[i] - e.3);
        e.3 = r.assign.t_ns[i];
        e.1.insert(r.assign.label[i]);
        e.2 += 1;
    }
    out.into_iter()
        .map(|(k, e)| (k, (e.0.max(end_ns - e.3), e.1, e.2)))
        .collect()
}

const FIVE_MINUTES_S: i64 = 300;
/// A track fed by one radar every 12 s and by the other too may go this long between plots: two
/// scans of one radar and a second of margin.
const TWIN_GAP_MAX_NS: i64 = 25 * NS;

/// One radar-only aircraft confirmed in the same bucket by radars of two units: two keys. Over
/// five minutes neither may go longer than two scans without a plot while both radars keep
/// reporting it.
// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit: a duplicate radar-only track starves; the noiseless repro has no alternating key, one twin takes every plot (gap 35.9 s, ghost 265.9 s); see the noisy test"]
fn starvation_twins_of_one_aircraft_are_not_starved_of_plots() {
    let w = world(16, 8);
    let r = two_unit_scans(&[craft(long_flight(&w, 0.0))], NS / 10, FIVE_MINUTES_S, 24);
    let gaps = key_gaps(&r, FIVE_MINUTES_S * NS);
    let text: Vec<String> = gaps
        .iter()
        .map(|(k, g)| {
            format!(
                "key {k}: longest gap {:.1} s over {} plots",
                g.0 as f64 / 1e9,
                g.2
            )
        })
        .collect();
    assert_eq!(gaps.len(), 2, "two keys: {text:?}");
    assert!(
        gaps.values().all(|g| g.0 <= TWIN_GAP_MAX_NS),
        "longest gap without a plot, limit {} s: {text:?}",
        TWIN_GAP_MAX_NS / NS
    );
}

/// Two real aircraft 100 m and 300 m apart, each seen by both radars, anonymous: every key keeps
/// plots of one aircraft only, each aircraft keeps a key, and no key is starved. This is the
/// guard against a rule that takes every plot.
// REQ: OA-TRK-076, OA-TRK-175
#[test]
#[ignore = "known limit: at 100 m a key takes plots of both aircraft (cross-assignment at close range, separate from the starvation)"]
fn starvation_close_real_aircraft_keep_their_own_plots_for_five_minutes() {
    for gap_m in [100.0, 300.0] {
        let w = world(16, 8);
        let crafts = [craft(long_flight(&w, 0.0)), craft(long_flight(&w, gap_m))];
        let r = two_unit_scans(&crafts, NS / 10, FIVE_MINUTES_S, 24);
        let gaps = key_gaps(&r, FIVE_MINUTES_S * NS);
        let text: Vec<String> = gaps
            .iter()
            .map(|(k, g)| {
                format!(
                    "key {k}: gap {:.1} s, targets {:?}, {} plots",
                    g.0 as f64 / 1e9,
                    g.1,
                    g.2
                )
            })
            .collect();
        assert!(
            gaps.values().all(|g| g.1.len() == 1),
            "a key took plots of both aircraft at {gap_m} m: {text:?}"
        );
        for label in 0..2u32 {
            assert!(
                gaps.values().any(|g| g.1.contains(&label) && g.2 > 8),
                "aircraft {label} lost its tracks at {gap_m} m: {text:?}"
            );
        }
        assert!(
            gaps.values().all(|g| g.0 <= TWIN_GAP_MAX_NS),
            "longest gap without a plot at {gap_m} m, limit {} s: {text:?}",
            TWIN_GAP_MAX_NS / NS
        );
    }
}

/// End of the noisy runs, s; the flights live from 20 s to this.
const NOISY_END_S: i64 = 320;

/// A radar-only aircraft at 20,000 ft flying east at 60 m/s from (`x`, `y`) in the 64-site grid:
/// near (45, 20) km five sites see it, staggered over the 12 s rotation by their epochs.
fn noisy_flight(x: f64, y: f64) -> Flight {
    Flight {
        x0: x,
        y0: y,
        vx: 60.0,
        vy: 0.0,
        alt_ft: 20_000,
        t0_s: 20.0,
        t1_s: NOISY_END_S as f64,
    }
}

/// The eight fixed start points (seeds) of the noisy runs.
fn noisy_start(seed: usize) -> (f64, f64) {
    (
        45_000.0 + 1_300.0 * seed as f64,
        20_000.0 + 900.0 * seed as f64,
    )
}

/// Start points scattered over the cell the five radars share, for the seed search of the twins.
fn scatter_start(seed: usize) -> (f64, f64) {
    let f = |m: f64| (seed as f64 * m).fract();
    (
        35_000.0 + 40_000.0 * f(0.618_034),
        10_000.0 + 40_000.0 * f(0.381_966),
    )
}

/// The first eight seeds (of the first 400) whose single noisy aircraft gets two or more keys:
/// the twins the defect needs. Key creation does not depend on the hold-release rule.
fn twin_seeds() -> Vec<usize> {
    (0..400)
        .filter(|&s| {
            let (x, y) = scatter_start(s);
            internal_gaps(&noisy_run(&[noisy_flight(x, y)]).assign).len() >= 2
        })
        .take(8)
        .collect()
}

struct Noisy {
    assign: AssignLog,
    held: u64,
    forced: u64,
}

/// The flights over the 64-site grid with the shared seeded plot noise, to the end of the run.
fn noisy_run(flights: &[Flight]) -> Noisy {
    let w = world(64, 8);
    let mut f = network_fusion(&w.sites, true, 4096);
    design_b(&mut f);
    let (plots, _) = world_plots(&w, flights, &|_, _| false);
    let mut out = big_output();
    drive(&mut f, &w, &plots, NOISY_END_S, &mut out);
    let stats = fusion_stats(&f);
    Noisy {
        assign: fusion_assign_log(&f).clone(),
        held: stats.held,
        forced: stats.held_forced,
    }
}

/// Per key: the longest time between two plots it took (not counting the time after its last),
/// the targets whose plots it took and how many.
fn internal_gaps(a: &AssignLog) -> BTreeMap<u32, (i64, BTreeSet<u32>, usize)> {
    let mut rows: BTreeMap<u32, Vec<(i64, u32)>> = BTreeMap::new();
    for i in 0..a.key.len() {
        rows.entry(a.key[i])
            .or_default()
            .push((a.t_ns[i], a.label[i]));
    }
    rows.into_iter()
        .map(|(k, mut r)| {
            r.sort_unstable();
            let gap = r.windows(2).map(|w| w[1].0 - w[0].0).fold(0, i64::max);
            (k, (gap, r.iter().map(|x| x.1).collect(), r.len()))
        })
        .collect()
}

/// Aircraft that took no plot in the last 36 s of the run.
fn hidden_at_end(a: &AssignLog, aircraft: u32) -> usize {
    (0..aircraft)
        .filter(|&l| {
            !(0..a.key.len()).any(|i| a.label[i] == l && a.t_ns[i] > (NOISY_END_S - 36) * NS)
        })
        .count()
}

/// One aircraft seen by five staggered radars with noise: neither twin key may go longer than two
/// scans between plots while the radars keep reporting it.
#[test]
#[ignore = "known limit: a duplicate radar-only track starves, one twin key goes up to 60 s without a plot (the hold, see assoc_finish)"]
fn starvation_noisy_twins_are_not_starved_of_plots() {
    for seed in twin_seeds() {
        let (x, y) = scatter_start(seed);
        let r = noisy_run(&[noisy_flight(x, y)]);
        let g = internal_gaps(&r.assign);
        let worst = g.values().map(|v| v.0).fold(0, i64::max);
        assert!(
            worst <= TWIN_GAP_MAX_NS,
            "seed {seed}: {} keys, longest gap {:.1} s, limit {} s",
            g.len(),
            worst as f64 / 1e9,
            TWIN_GAP_MAX_NS / NS
        );
    }
}

/// The three starvation tests with design B and the may-be-two group on, their limits unchanged.
/// The noisy one takes the seeds that have twins with it off, so both runs see the same seeds.
// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, design B and may-be-two on: run on GitHub with --ignored"]
fn b_on_twins_of_one_aircraft_are_not_starved_of_plots() {
    DESIGN_B.with(|d| d.set(1));
    starvation_twins_of_one_aircraft_are_not_starved_of_plots();
}

// REQ: OA-TRK-076, OA-TRK-175
#[test]
#[ignore = "known limit, design B and may-be-two on: run on GitHub with --ignored"]
fn b_on_close_real_aircraft_keep_their_own_plots_for_five_minutes() {
    DESIGN_B.with(|d| d.set(1));
    starvation_close_real_aircraft_keep_their_own_plots_for_five_minutes();
}

// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, design B and may-be-two on: run on GitHub with --ignored"]
fn b_on_noisy_twins_are_not_starved_of_plots() {
    let seeds = twin_seeds();
    DESIGN_B.with(|d| d.set(1));
    // Every seed is run and every failure listed, to compare with the run that stops at the first.
    let mut bad = Vec::new();
    for seed in seeds {
        let (x, y) = scatter_start(seed);
        let r = noisy_run(&[noisy_flight(x, y)]);
        let g = internal_gaps(&r.assign);
        let worst = g.values().map(|v| v.0).fold(0, i64::max);
        if worst > TWIN_GAP_MAX_NS {
            bad.push(format!(
                "seed {seed}: {} keys, longest gap {:.1} s, limit {} s",
                g.len(),
                worst as f64 / 1e9,
                TWIN_GAP_MAX_NS / NS
            ));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The noisy twin and pair runs: per seed the keys and their longest gaps for one aircraft; for
/// two aircraft 100 m, 300 m and 1 NM apart at one height the hidden aircraft, swapped keys,
/// longest gap, held and forced plots over 8 seeds. Always fails, to print.
#[test]
#[ignore = "report-only: the noisy twin and pair runs, always fails to print"]
fn noisy_twin_and_pair_report() {
    let mut all = String::new();
    {
        all += "one aircraft, gaps of each key (s) per seed:\n";
        let (mut worst, mut held, mut forced) = (0i64, 0u64, 0u64);
        let seeds = twin_seeds();
        all += &format!("seeds with two or more keys (of 400 searched): {seeds:?}\n");
        for seed in seeds {
            let (x, y) = scatter_start(seed);
            let r = noisy_run(&[noisy_flight(x, y)]);
            let g = internal_gaps(&r.assign);
            worst = worst.max(g.values().map(|v| v.0).fold(0, i64::max));
            held += r.held;
            forced += r.forced;
            let each: Vec<String> = g
                .values()
                .map(|v| format!("{:.0}({})", v.0 as f64 / 1e9, v.2))
                .collect();
            all += &format!("  seed {seed}: {} keys: {}\n", g.len(), each.join(" "));
        }
        all += &format!(
            "  longest {:.1} s, held {held}, forced {forced}\n",
            worst as f64 / 1e9
        );
        for gap_m in [100.0, 300.0, 1852.0] {
            let (mut hidden, mut swaps, mut worst, mut held, mut forced, mut keys) =
                (0usize, 0usize, 0i64, 0u64, 0u64, 0usize);
            for seed in 0..8 {
                let (x, y) = noisy_start(seed);
                let r = noisy_run(&[noisy_flight(x, y), noisy_flight(x, y + gap_m)]);
                let g = internal_gaps(&r.assign);
                hidden += hidden_at_end(&r.assign, 2);
                swaps += g.values().filter(|v| v.1.len() > 1).count();
                worst = worst.max(g.values().map(|v| v.0).fold(0, i64::max));
                held += r.held;
                forced += r.forced;
                keys += g.len();
            }
            all += &format!(
                "two aircraft {gap_m:.0} m apart: hidden {hidden} of 16, swapped keys {swaps}, longest gap {:.1} s, keys {keys}, held {held}, forced {forced}\n",
                worst as f64 / 1e9
            );
        }
    }
    panic!("{all}");
}

/// The same three with the gate on (`DESIGN_B` 2): no pair is calibrated in these worlds (no
/// addressed references), so nothing is split and they run as without local tracks.
// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, design B gated and may-be-two on: run on GitHub with --ignored"]
fn b_gated_twins_of_one_aircraft_are_not_starved_of_plots() {
    DESIGN_B.with(|d| d.set(2));
    starvation_twins_of_one_aircraft_are_not_starved_of_plots();
}

// REQ: OA-TRK-076, OA-TRK-175
#[test]
#[ignore = "known limit, design B gated and may-be-two on: run on GitHub with --ignored"]
fn b_gated_close_real_aircraft_keep_their_own_plots_for_five_minutes() {
    DESIGN_B.with(|d| d.set(2));
    starvation_close_real_aircraft_keep_their_own_plots_for_five_minutes();
}

// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, design B gated and may-be-two on: run on GitHub with --ignored"]
fn b_gated_noisy_twins_are_not_starved_of_plots() {
    let seeds = twin_seeds();
    DESIGN_B.with(|d| d.set(2));
    let mut bad = Vec::new();
    for seed in seeds {
        let (x, y) = scatter_start(seed);
        let r = noisy_run(&[noisy_flight(x, y)]);
        let g = internal_gaps(&r.assign);
        let worst = g.values().map(|v| v.0).fold(0, i64::max);
        if worst > TWIN_GAP_MAX_NS {
            bad.push(format!(
                "seed {seed}: {} keys, longest gap {:.1} s, limit {} s",
                g.len(),
                worst as f64 / 1e9,
                TWIN_GAP_MAX_NS / NS
            ));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The three starvation tests with plots fused unless the track is contested (`DESIGN_B` 3).
// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, contested gate and may-be-two on: run on GitHub with --ignored"]
fn b_contested_twins_of_one_aircraft_are_not_starved_of_plots() {
    DESIGN_B.with(|d| d.set(3));
    starvation_twins_of_one_aircraft_are_not_starved_of_plots();
}

// REQ: OA-TRK-076, OA-TRK-175
#[test]
#[ignore = "known limit, contested gate and may-be-two on: run on GitHub with --ignored"]
fn b_contested_close_real_aircraft_keep_their_own_plots_for_five_minutes() {
    DESIGN_B.with(|d| d.set(3));
    starvation_close_real_aircraft_keep_their_own_plots_for_five_minutes();
}

// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, contested gate and may-be-two on: run on GitHub with --ignored"]
fn b_contested_noisy_twins_are_not_starved_of_plots() {
    noisy_twins_with(3);
}

fn noisy_twins_with(mode: u8) {
    let seeds = twin_seeds();
    DESIGN_B.with(|d| d.set(mode));
    let mut bad = Vec::new();
    for seed in seeds {
        let (x, y) = scatter_start(seed);
        let r = noisy_run(&[noisy_flight(x, y)]);
        let g = internal_gaps(&r.assign);
        let worst = g.values().map(|v| v.0).fold(0, i64::max);
        if worst > TWIN_GAP_MAX_NS {
            bad.push(format!(
                "seed {seed}: {} keys, longest gap {:.1} s, limit {} s",
                g.len(),
                worst as f64 / 1e9,
                TWIN_GAP_MAX_NS / NS
            ));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The three starvation tests with mode 4's local tables eight times the shipped sizes.
// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, tables eight times the shipped sizes: run on GitHub with --ignored"]
fn b_sized_twins_of_one_aircraft_are_not_starved_of_plots() {
    DESIGN_B.with(|d| d.set(4));
    starvation_twins_of_one_aircraft_are_not_starved_of_plots();
}

// REQ: OA-TRK-076, OA-TRK-175
#[test]
#[ignore = "known limit, tables eight times the shipped sizes: run on GitHub with --ignored"]
fn b_sized_close_real_aircraft_keep_their_own_plots_for_five_minutes() {
    DESIGN_B.with(|d| d.set(4));
    starvation_close_real_aircraft_keep_their_own_plots_for_five_minutes();
}

// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, tables eight times the shipped sizes: run on GitHub with --ignored"]
fn b_sized_noisy_twins_are_not_starved_of_plots() {
    noisy_twins_with(4);
}

/// The three starvation tests with the join after 3 observations one window apart.
// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, 3 observations one window apart: run on GitHub with --ignored"]
fn b_p31_twins_of_one_aircraft_are_not_starved_of_plots() {
    DESIGN_B.with(|d| d.set(5));
    starvation_twins_of_one_aircraft_are_not_starved_of_plots();
}

// REQ: OA-TRK-076, OA-TRK-175
#[test]
#[ignore = "known limit, 3 observations one window apart: run on GitHub with --ignored"]
fn b_p31_close_real_aircraft_keep_their_own_plots_for_five_minutes() {
    DESIGN_B.with(|d| d.set(5));
    starvation_close_real_aircraft_keep_their_own_plots_for_five_minutes();
}

// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, 3 observations one window apart: run on GitHub with --ignored"]
fn b_p31_noisy_twins_are_not_starved_of_plots() {
    noisy_twins_with(5);
}

/// The three starvation tests with the join after 2 observations one window apart.
// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, 2 observations one window apart: run on GitHub with --ignored"]
fn b_p21_twins_of_one_aircraft_are_not_starved_of_plots() {
    DESIGN_B.with(|d| d.set(6));
    starvation_twins_of_one_aircraft_are_not_starved_of_plots();
}

// REQ: OA-TRK-076, OA-TRK-175
#[test]
#[ignore = "known limit, 2 observations one window apart: run on GitHub with --ignored"]
fn b_p21_close_real_aircraft_keep_their_own_plots_for_five_minutes() {
    DESIGN_B.with(|d| d.set(6));
    starvation_close_real_aircraft_keep_their_own_plots_for_five_minutes();
}

// REQ: OA-TRK-175, OA-TRK-291
#[test]
#[ignore = "known limit, 2 observations one window apart: run on GitHub with --ignored"]
fn b_p21_noisy_twins_are_not_starved_of_plots() {
    noisy_twins_with(6);
}
