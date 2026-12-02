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

use oa_geo::aeqd::{frame_new, unproject, Frame};
use oa_sensorsim::prng::Rng;
use oa_track::fusion::{
    fusion_adsb, fusion_advance, fusion_assign_log, fusion_config, fusion_finish,
    fusion_network_owned_bytes, fusion_new_network, fusion_plots_for_sensor, fusion_stats,
    fusion_tracker, fusion_tracker_config, fusion_tracker_stats, Fusion,
};
use oa_track::fusion_params::{
    BUCKET_EVENTS_MAX, MAX_BUCKET_PLOTS, MAX_NETWORK_RADARS, MAX_PENDING, MAX_RADARS,
    MAX_RADAR_NETWORK_UNITS, NETWORK_BUCKET_EVENTS_MAX,
};
use oa_track::radar::{polar_of, radar_geom, RadarPlot, RadarSite, FT_M, NONE_CODE};
use oa_track::{
    output_new, tracker_live, Measurement, DEFAULT_CONFIG, M_HAS_VEL, NO_ADDR, NO_IDENT,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

/// The 543-site fusions reserve about 7 GB each; the tests that build one take turns.
static HEAVY: Mutex<()> = Mutex::new(());

const NS: i64 = 1_000_000_000;
/// En route radar rotation period, 12 s (FAA ARSR-4 is 12 s; the repo's en route profile).
const PERIOD_NS: i64 = 12 * NS;
/// Site spacing of the generated grid: the contiguous US is about 8.1 million km2 and 543 sites
/// give 14,900 km2 each, a 122 km square.
const SPACING_M: f64 = 122_000.0;
/// Detection range of a site in these tests, 150 km. GUESS: between the spacing and the 370 km
/// instrumented range of a long-range radar, so every point is covered by several sites.
const RANGE_M: f64 = 150_000.0;
/// Plots nearer than this are not generated (the cone above the antenna). GUESS, 10 km.
const MIN_RANGE_M: f64 = 10_000.0;
/// Grid centre, near the middle of the contiguous US.
const CENTRE: (f64, f64) = (39.0, -98.0);
/// Range and azimuth noise of a plot, matching the sites' declared sigmas.
const SIGMA_RANGE_M: f64 = 70.0;
const SIGMA_AZ_DEG: f64 = 0.08;

struct World {
    sites: Vec<RadarSite>,
    /// Site positions in the plane of `frame`, metres.
    xy: Vec<(f64, f64)>,
    frame: Frame,
    cols: usize,
}

/// `n` sites on a `cols`-wide grid, sensor ids 1.. in row-major order, so a unit is eight
/// consecutive sites of one row (or the end of one row and the start of the next).
fn world(n: usize, cols: usize) -> World {
    let rows = n.div_ceil(cols);
    let frame = frame_new(CENTRE.0, CENTRE.1);
    let mut sites = Vec::new();
    let mut xy = Vec::new();
    for i in 0..n {
        let (r, c) = (i / cols, i % cols);
        let x = (c as f64 - (cols as f64 - 1.0) / 2.0) * SPACING_M;
        let y = (r as f64 - (rows as f64 - 1.0) / 2.0) * SPACING_M;
        let (lat, lon) = unproject(&frame, x, y).unwrap();
        sites.push(RadarSite {
            lat_deg: lat,
            lon_deg: lon,
            height_m: 300.0,
            sigma_range_m: SIGMA_RANGE_M,
            sigma_az_deg: SIGMA_AZ_DEG,
            range_quantum_m: 0.0,
            alt_quantum_ft: 100,
            period_ns: PERIOD_NS,
            // Distinct phases so the sites do not all scan at once.
            epoch_ns: (i as i64 * 1_000_003_979) % PERIOD_NS,
            sensor: (i + 1) as u16,
        });
        xy.push((x, y));
    }
    World {
        sites,
        xy,
        frame,
        cols,
    }
}

fn unit_of(site: usize) -> usize {
    site / MAX_RADARS
}

/// A straight flight in the plane, alive from `t0_s` to `t1_s`.
#[derive(Clone, Copy)]
struct Flight {
    x0: f64,
    y0: f64,
    vx: f64,
    vy: f64,
    alt_ft: i32,
    t0_s: f64,
    t1_s: f64,
}

impl Flight {
    fn at(&self, t_s: f64) -> (f64, f64) {
        (self.x0 + self.vx * t_s, self.y0 + self.vy * t_s)
    }
}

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

/// Plots of one site for the flights, with noise, in time order. `lost(site, t_ns)` drops plots.
fn site_plots(
    w: &World,
    si: usize,
    flights: &[Flight],
    rng: &mut Rng,
    lost: &dyn Fn(usize, i64) -> bool,
    seen: &mut [Vec<(i64, usize)>],
) -> Vec<RadarPlot> {
    let site = &w.sites[si];
    let g = radar_geom(site);
    let mut v = Vec::new();
    for (fi, fl) in flights.iter().enumerate() {
        let h = f64::from(fl.alt_ft) * FT_M;
        // Scans of this site whose start lies in the flight's life.
        let k0 = ((fl.t0_s * 1e9) as i64 - site.epoch_ns).div_euclid(PERIOD_NS) + 1;
        let k1 = ((fl.t1_s * 1e9) as i64 - site.epoch_ns).div_euclid(PERIOD_NS);
        for k in k0..=k1 {
            let base = site.epoch_ns + k * PERIOD_NS;
            let pos = |t_ns: i64| {
                let (x, y) = fl.at(t_ns as f64 / 1e9);
                let (lat, lon) = unproject(&w.frame, x, y).unwrap();
                polar_of(&g, lat, lon, h)
            };
            // The beam reaches the aircraft at its azimuth's share of the rotation.
            let (_, az0) = pos(base);
            let t_ns = base + (az0 / 360.0 * PERIOD_NS as f64) as i64;
            let (rho, az) = pos(t_ns);
            if !(MIN_RANGE_M..=RANGE_M).contains(&rho) || lost(si, t_ns) {
                continue;
            }
            seen[fi].push((t_ns, si));
            v.push(RadarPlot {
                time_ns: t_ns,
                range_m: rho + SIGMA_RANGE_M * rng.normal(),
                az_deg: (az + SIGMA_AZ_DEG * rng.normal()).rem_euclid(360.0),
                alt_ft: fl.alt_ft,
                addr: NO_ADDR,
                label: fi as u32,
                mode_a: NONE_CODE,
            });
        }
    }
    v.sort_by_key(|p| p.time_ns);
    v
}

fn network_fusion(sites: &[RadarSite], log: bool, max_tracks: usize) -> Fusion {
    let mut tc = fusion_tracker_config(&DEFAULT_CONFIG, sites);
    tc.out_capacity = 1 << 18;
    tc.max_tracks = max_tracks;
    let mut cfg = fusion_config(tc);
    cfg.registration = false;
    cfg.log_assign = log;
    fusion_new_network(&cfg, sites).unwrap()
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
    let mut rng = Rng::from_seed(0x5CA1E);
    let mut seen: Vec<Vec<(i64, usize)>> = vec![Vec::new(); flights.len()];
    let plots: Vec<Vec<RadarPlot>> = (0..w.sites.len())
        .map(|si| site_plots(w, si, flights, &mut rng, lost, &mut seen))
        .collect();
    let mut next = vec![0usize; plots.len()];
    let mut out = output_new(1 << 18);
    for sec in 1..=t_end_s {
        let until = sec * NS;
        for (si, list) in plots.iter().enumerate() {
            let from = next[si];
            let mut to = from;
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if to > from {
                assert!(fusion_plots_for_sensor(
                    &mut f,
                    w.sites[si].sensor,
                    &list[from..to]
                ));
            }
            next[si] = to;
        }
        fusion_advance(&mut f, until, &mut out);
    }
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

/// A crossing flight: over site `a`, then over site `b` (a neighbour in another unit), flying
/// 0.75 spacing before `a` to 0.75 spacing past `b`. A lateral offset keeps it off the antenna.
fn crossing(w: &World, a: usize, b: usize, alt_ft: i32, speed_mps: f64, lateral_m: f64) -> Flight {
    let (ax, ay) = w.xy[a];
    let (bx, by) = w.xy[b];
    let d = ((bx - ax).powi(2) + (by - ay).powi(2)).sqrt();
    let (ux, uy) = ((bx - ax) / d, (by - ay) / d);
    let (nx, ny) = (-uy, ux);
    let back = 0.75 * SPACING_M;
    let len = d + 2.0 * back;
    Flight {
        x0: ax - ux * back + nx * lateral_m,
        y0: ay - uy * back + ny * lateral_m,
        vx: ux * speed_mps,
        vy: uy * speed_mps,
        alt_ft,
        // Starts at 20 s so every site has begun scanning.
        t0_s: 20.0,
        t1_s: 20.0 + len / speed_mps,
    }
}

/// Neighbour pairs (east or north) whose sites are in different units, picked so the flights
/// stay clear of each other: at most one per row for east pairs, at most `cap` in all.
fn boundary_pairs(w: &World, cap: usize) -> Vec<(usize, usize)> {
    let n = w.sites.len();
    let mut pairs = Vec::new();
    let mut rows_used = BTreeSet::new();
    for a in 0..n {
        let b = a + 1;
        if b < n
            && b / w.cols == a / w.cols
            && unit_of(a) != unit_of(b)
            && rows_used.insert(a / w.cols)
        {
            pairs.push((a, b));
        }
    }
    pairs.truncate(cap);
    pairs
}

/// Altitude of flight `k`: 1,000 ft apart from 10,000 ft (GUESS: the RVSM-like separation keeps
/// flights whose paths meet apart; the tests of close pairs use one altitude on purpose).
fn alt_of(k: usize) -> i32 {
    10_000 + 1_000 * (k % 30) as i32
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

// REQ: OA-TRK-291
#[test]
fn the_network_event_capacity_covers_every_source_at_the_per_source_plot_limit() {
    assert_eq!(
        NETWORK_BUCKET_EVENTS_MAX,
        MAX_PENDING + MAX_NETWORK_RADARS * MAX_BUCKET_PLOTS
    );
    assert_eq!(
        BUCKET_EVENTS_MAX,
        MAX_PENDING + MAX_RADARS * MAX_BUCKET_PLOTS
    );
    assert_eq!(MAX_NETWORK_RADARS, 544);
}

// REQ: OA-TRK-291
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

// REQ: OA-TRK-291
#[test]
fn one_track_per_aircraft_across_unit_boundaries_at_120_sites() {
    // 12 columns x 10 rows = 120 sites = 15 units.
    clean_crossings(120, 12, 15, 12);
}

// REQ: OA-TRK-291
#[test]
fn one_track_per_aircraft_across_unit_boundaries_at_543_sites() {
    // 24 columns, 22 full rows and 15 sites: 543 sites = 68 units (67 of 8, one of 7), the
    // profile's ceiling of ceil(543 / 8).
    clean_crossings(543, 24, 68, 24);
}

// REQ: OA-TRK-053
#[test]
fn two_close_aircraft_keep_their_identities_across_a_boundary_at_120_sites() {
    close_pair(120, 12);
}

// REQ: OA-TRK-053
#[test]
fn two_close_aircraft_keep_their_identities_across_a_boundary_at_543_sites() {
    close_pair(543, 24);
}

// REQ: OA-TRK-082
#[test]
fn a_lost_sensor_or_unit_mid_crossing_keeps_one_track_at_120_sites() {
    sensor_lost(120, 12);
}

// REQ: OA-TRK-082
#[test]
fn a_lost_sensor_or_unit_mid_crossing_keeps_one_track_at_543_sites() {
    sensor_lost(543, 24);
}

fn adsb_at(addr: u32, t_ns: i64, lat: f64, lon: f64) -> Measurement {
    Measurement {
        toa_ns: t_ns,
        pos_cov_m2: [144.0, 0.0, 144.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7: (lat * 1e7).round() as i32,
        lon_e7: (lon * 1e7).round() as i32,
        alt_ft: 20_000,
        vrate_fpm: 0,
        addr,
        alt_quant_ft: 25,
        sensor: 7,
        ident: NO_IDENT,
        flags: M_HAS_VEL,
        category: 0,
        vel_lag_s: 0.0,
    }
}

/// Memory and time per scan with `aircraft` stationary ADS-B-seeded aircraft over the grid, each
/// seen by every site within range, for `rotations` rotations of every site.
fn measure(n_sites: usize, cols: usize, aircraft: usize, rotations: i64) {
    let w = world(n_sites, cols);
    let rows = n_sites.div_ceil(cols);
    let mut rng = Rng::from_seed(7);
    let at: Vec<(f64, f64)> = (0..aircraft)
        .map(|_| {
            (
                (rng.unit() - 0.5) * cols as f64 * SPACING_M,
                (rng.unit() - 0.5) * rows as f64 * SPACING_M,
            )
        })
        .collect();
    let mut f = network_fusion(&w.sites, false, 2 * aircraft);
    let owned = fusion_network_owned_bytes(&f);
    let mut out = output_new(1 << 18);
    for k in 0..4i64 {
        for (i, &(x, y)) in at.iter().enumerate() {
            let (lat, lon) = unproject(&w.frame, x, y).unwrap();
            fusion_adsb(&mut f, &adsb_at(0x10_0000 + i as u32, k * NS, lat, lon));
        }
    }
    fusion_advance(&mut f, 4 * NS, &mut out);
    // Plots: per site, the aircraft within range, once per rotation.
    let h = 20_000.0 * FT_M;
    let mut per_site: Vec<Vec<RadarPlot>> = Vec::new();
    for (si, site) in w.sites.iter().enumerate() {
        let g = radar_geom(site);
        let mut v = Vec::new();
        for (i, &(x, y)) in at.iter().enumerate() {
            let (sx, sy) = w.xy[si];
            if (x - sx).hypot(y - sy) > RANGE_M * 1.05 {
                continue;
            }
            let (lat, lon) = unproject(&w.frame, x, y).unwrap();
            let (rho, az) = polar_of(&g, lat, lon, h);
            if !(MIN_RANGE_M..=RANGE_M).contains(&rho) {
                continue;
            }
            for k in 1..=rotations {
                let t =
                    site.epoch_ns + (k + 1) * PERIOD_NS + (az / 360.0 * PERIOD_NS as f64) as i64;
                v.push(RadarPlot {
                    time_ns: t,
                    range_m: rho + SIGMA_RANGE_M * rng.normal(),
                    az_deg: (az + SIGMA_AZ_DEG * rng.normal()).rem_euclid(360.0),
                    alt_ft: 20_000,
                    addr: NO_ADDR,
                    label: i as u32,
                    mode_a: NONE_CODE,
                });
            }
        }
        v.sort_by_key(|p| p.time_ns);
        per_site.push(v);
    }
    let total: usize = per_site.iter().map(Vec::len).sum();
    let mut next = vec![0usize; per_site.len()];
    let t_end = (rotations + 3) * PERIOD_NS / NS + 1;
    let start = std::time::Instant::now();
    let mut worst = std::time::Duration::ZERO;
    for sec in 5..=t_end {
        let until = sec * NS;
        let step = std::time::Instant::now();
        for (si, list) in per_site.iter().enumerate() {
            let from = next[si];
            let mut to = from;
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if to > from {
                fusion_plots_for_sensor(&mut f, w.sites[si].sensor, &list[from..to]);
            }
            next[si] = to;
        }
        fusion_advance(&mut f, until, &mut out);
        worst = worst.max(step.elapsed());
    }
    let wall = start.elapsed();
    let st = fusion_stats(&f);
    let rss_mib = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
        })
        .map_or(f64::NAN, |kib| kib / 1024.0);
    let site_scans = n_sites as f64 * rotations as f64;
    println!(
        "R4A {n_sites} sites {} units, {aircraft} aircraft: reserved {} B ({:.1} MiB), {total} plots, \
         {:.3} s per rotation of the network ({:.3} ms per site scan), worst 1 s bucket call {:.1} ms, \
         peak RSS of the process {rss_mib:.0} MiB, live tracks {}, plots_in {} applied {} refused {}",
        st.network_units,
        owned,
        owned as f64 / 1_048_576.0,
        wall.as_secs_f64() / rotations as f64,
        wall.as_secs_f64() * 1e3 / site_scans,
        worst.as_secs_f64() * 1e3,
        tracker_live(fusion_tracker(&f)).len(),
        st.plots_in,
        st.applied_hard + st.applied_assoc,
        st.plots_refused,
    );
    assert_eq!(st.scratch_full, 0, "{st:?}");
    assert_eq!(tracker_live(fusion_tracker(&f)).len(), aircraft);
}

// REQ: OA-TRK-291
// Run: cargo test --release -p oa-track --test network_scale -- --ignored --nocapture
#[test]
#[ignore = "timing and memory measurement, release mode"]
fn memory_and_time_per_scan_with_7000_aircraft() {
    measure(120, 12, 7_000, 3);
    measure(543, 24, 7_000, 3);
}
