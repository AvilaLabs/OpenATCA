//! Shared synthetic worlds for the network-profile scale tests: a grid of sites, straight
//! flights over it and their plots. Included by `tests/network_scale.rs` and by the in-crate
//! prefilter oracle test.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_geo::aeqd::{frame_new, unproject, Frame};
use oa_sensorsim::prng::Rng;
use oa_track::fusion::{fusion_advance, fusion_plots_for_sensor};
use oa_track::fusion::{fusion_config, fusion_new_network, fusion_tracker_config, Fusion};
use oa_track::fusion_params::MAX_RADARS;
use oa_track::radar::{polar_of, radar_geom, RadarPlot, RadarSite, FT_M, NONE_CODE};
use oa_track::{output_new, TrackOutput, DEFAULT_CONFIG, NO_ADDR};
use std::collections::BTreeSet;

pub const NS: i64 = 1_000_000_000;
/// En route radar rotation period, 12 s (FAA ARSR-4 is 12 s; the repo's en route profile).
pub const PERIOD_NS: i64 = 12 * NS;
/// Site spacing of the generated grid: the contiguous US is about 8.1 million km2 and 543 sites
/// give 14,900 km2 each, a 122 km square.
pub const SPACING_M: f64 = 122_000.0;
/// Detection range of a site in these tests, 150 km. GUESS: between the spacing and the 370 km
/// instrumented range of a long-range radar, so every point is covered by several sites.
pub const RANGE_M: f64 = 150_000.0;
/// Plots nearer than this are not generated (the cone above the antenna). GUESS, 10 km.
pub const MIN_RANGE_M: f64 = 10_000.0;
/// Grid centre, near the middle of the contiguous US.
pub const CENTRE: (f64, f64) = (39.0, -98.0);
/// Range and azimuth noise of a plot, matching the sites' declared sigmas.
pub const SIGMA_RANGE_M: f64 = 70.0;
pub const SIGMA_AZ_DEG: f64 = 0.08;

pub struct World {
    pub sites: Vec<RadarSite>,
    /// Site positions in the plane of `frame`, metres.
    pub xy: Vec<(f64, f64)>,
    pub frame: Frame,
    pub cols: usize,
}

/// `n` sites on a `cols`-wide grid, sensor ids 1.. in row-major order, so a unit is eight
/// consecutive sites of one row (or the end of one row and the start of the next).
pub fn world(n: usize, cols: usize) -> World {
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

pub fn unit_of(site: usize) -> usize {
    site / MAX_RADARS
}

/// A straight flight in the plane, alive from `t0_s` to `t1_s`.
#[derive(Clone, Copy)]
pub struct Flight {
    pub x0: f64,
    pub y0: f64,
    pub vx: f64,
    pub vy: f64,
    pub alt_ft: i32,
    pub t0_s: f64,
    pub t1_s: f64,
}

impl Flight {
    pub fn at(&self, t_s: f64) -> (f64, f64) {
        (self.x0 + self.vx * t_s, self.y0 + self.vy * t_s)
    }
}

/// Plots of one site for the flights, with noise, in time order. `lost(site, t_ns)` drops plots.
pub fn site_plots(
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

thread_local! {
    static VARIANT: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

thread_local! {
    static FORENSICS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Turns the association forensics of this thread's test fusions on or off.
pub fn set_forensics(on: bool) {
    FORENSICS.with(|c| c.set(on));
}

/// Sets this thread's hold-release variant (`None` falls back to `OA_HOLD_VARIANT`).
pub fn set_variant(v: Option<u8>) {
    VARIANT.with(|c| c.set(v));
}

/// The hold-release rule the test fusions use: this thread's, else `OA_HOLD_VARIANT`, else 0
/// (the design). Test-only: no product setting reads it.
pub fn variant() -> u8 {
    VARIANT.with(std::cell::Cell::get).unwrap_or_else(|| {
        std::env::var("OA_HOLD_VARIANT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    })
}

pub fn network_fusion(sites: &[RadarSite], log: bool, max_tracks: usize) -> Fusion {
    let mut tc = fusion_tracker_config(&DEFAULT_CONFIG, sites);
    tc.out_capacity = 1 << 18;
    tc.max_tracks = max_tracks;
    let mut cfg = fusion_config(tc);
    cfg.registration = false;
    cfg.log_assign = log;
    cfg.hold_release = variant();
    cfg.association_forensics = FORENSICS.with(std::cell::Cell::get);
    fusion_new_network(&cfg, sites).unwrap()
}

/// A crossing flight: over site `a`, then over site `b` (a neighbour in another unit), flying
/// 0.75 spacing before `a` to 0.75 spacing past `b`. A lateral offset keeps it off the antenna.
pub fn crossing(
    w: &World,
    a: usize,
    b: usize,
    alt_ft: i32,
    speed_mps: f64,
    lateral_m: f64,
) -> Flight {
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
pub fn boundary_pairs(w: &World, cap: usize) -> Vec<(usize, usize)> {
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
pub fn alt_of(k: usize) -> i32 {
    10_000 + 1_000 * (k % 30) as i32
}

/// Per flight, the (time, site) of each plot it made.
pub type Seen = Vec<Vec<(i64, usize)>>;

/// The plots of every site for the flights (seeded noise), and per flight the (time, site) of each.
pub fn world_plots(
    w: &World,
    flights: &[Flight],
    lost: &dyn Fn(usize, i64) -> bool,
) -> (Vec<Vec<RadarPlot>>, Seen) {
    let mut rng = Rng::from_seed(0x5CA1E);
    let mut seen: Vec<Vec<(i64, usize)>> = vec![Vec::new(); flights.len()];
    let plots = (0..w.sites.len())
        .map(|si| site_plots(w, si, flights, &mut rng, lost, &mut seen))
        .collect();
    (plots, seen)
}

/// Offers the plots to the fusion a second at a time and advances it, up to `t_end_s`.
pub fn drive(
    f: &mut Fusion,
    w: &World,
    plots: &[Vec<RadarPlot>],
    t_end_s: i64,
    out: &mut TrackOutput,
) {
    let mut next = vec![0usize; plots.len()];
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
                    f,
                    w.sites[si].sensor,
                    &list[from..to]
                ));
            }
            next[si] = to;
        }
        fusion_advance(f, until, out);
    }
}

/// A fresh output buffer of the size the tests use.
pub fn big_output() -> TrackOutput {
    output_new(1 << 18)
}
