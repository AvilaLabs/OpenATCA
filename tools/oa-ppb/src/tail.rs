//! What the high values of the radars-split statistic on tracks of one aircraft are made of
//! (OA-TRK-431, OA-TRK-477). Shell (B1, B3).
//!
//! On a run as recorded, every second in which a pair of radars on a track was judged on one
//! path with its calibration in use and the statistic, in the detector's own units, at or over
//! [`TAIL_STAT`] is a tail second. Each is set against the capture's ADS-B reports, which the
//! tracker never saw: every applied plot of the track that is clearly one ADS-B aircraft's is
//! compared with that aircraft's position at the plot's time, in the plot's own range and
//! azimuth, less the median error of its radar over the whole capture. The offset between the
//! two radars is then the sum of four terms, and a second is put down to the largest:
//!
//! * a range error both radars share (the aircraft's own: a transponder's reply delay
//!   lengthens every radar's range alike),
//! * a range error the two do not share,
//! * the azimuth error of the lower site, and of the higher.
//!
//! Beside that each second is marked when the track turns, climbs or descends fast, is steep
//! above a radar, holds plots of two ADS-B aircraft, has another aircraft within a mile, or
//! lies along the course (a time stamp). The report quotes no row and names no aircraft.

use crate::plane::PlaneMap;
use crate::reader::Capture;
use crate::run::{RunResult, ViewRow};
use crate::sites::SiteFit;
use crate::split_score::{TruthIndex, DEFAULT_SPLIT};
use oa_track::radar::{polar_of, radar_geom, RadarGeom, FT_M, NONE_ALT};
use oa_track::radar_split::{PairKind, SPLIT_RAISE_CHI2};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;

const NS: i64 = 1_000_000_000;
/// `oa_track::fusion::HOW_UNAPPLIED`.
const HOW_UNAPPLIED: u8 = 0x80;
/// A second is in the tail at this statistic or more (a chi-square of two degrees of freedom is
/// over it once in 20).
pub const TAIL_STAT: f64 = 6.0;
/// The plots of a radar that say what it made of the aircraft at a second: those applied within
/// this before it, ns.
const WINDOW_NS: i64 = 45 * NS;
/// Every which second outside the tail is looked at, for the shares to compare with.
const BASE_EVERY: usize = 23;

/// One applied plot against the ADS-B aircraft it is clearly of. Plain data (A1).
#[derive(Debug, Clone, Copy)]
struct PlotErr {
    t: i64,
    site: u8,
    aircraft: u32,
    /// Range and across-range error, metres, and the plot's azimuth from the radar, radians.
    range_m: f64,
    across_m: f64,
    az: f64,
    /// The slant range, metres, and the tangent of the elevation.
    rho_m: f64,
    steep: f64,
    /// The error along the aircraft's course over its speed, seconds (0 when it is slow).
    lag_s: f64,
    own_height: bool,
}

/// What a tail second is put down to. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Cause {
    TwoAircraft,
    SharedRange,
    UnsharedRange,
    Azimuth,
    NoTruth,
}

const CAUSES: [(Cause, &str); 5] = [
    (
        Cause::TwoAircraft,
        "plots of two ADS-B aircraft on the track",
    ),
    (
        Cause::SharedRange,
        "a range error both radars share (the aircraft's own)",
    ),
    (Cause::UnsharedRange, "a range error of one radar"),
    (Cause::Azimuth, "an azimuth error of one radar"),
    (
        Cause::NoTruth,
        "no ADS-B aircraft on both radars' plots to say",
    ),
];

/// The marks a second can carry beside its cause.
const MARKS: [&str; 8] = [
    "the track turns 10 degrees or more in 30 s",
    "climbs or descends 1,000 ft/min or more",
    "10 degrees or more above one of the two radars",
    "another ADS-B aircraft within 1 NM",
    "a plot with no height of its own among them",
    "the offset lies within 30 degrees of the course",
    "the pair's offset is steady over the track's life",
    "one of the two radars 100 km or more away",
];

/// What one second was found to be. Plain data (A1).
#[derive(Debug, Clone, Copy)]
struct Verdict {
    cause: Cause,
    marks: [bool; MARKS.len()],
    /// The shared range error, metres, when the cause was worked out.
    shared_m: Option<f64>,
}

/// The applied plots of every radar-only track against the ADS-B reports, by track in time
/// order, and each site's median range error (metres), azimuth error (radians) and lag
/// (seconds).
struct Errors {
    by_key: HashMap<u32, Vec<PlotErr>>,
    site_bias: HashMap<u8, (f64, f64, f64)>,
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// The difference of two angles in radians, within half a turn.
fn wrap(a: f64) -> f64 {
    let turn = 2.0 * std::f64::consts::PI;
    let r = oa_math::rem_euclid(a + turn / 2.0, turn);
    r - turn / 2.0
}

/// One plot of the capture against the ADS-B aircraft it is clearly of.
fn plot_err(
    (cap, map): (&Capture, &PlaneMap),
    truth: &TruthIndex,
    geoms: &HashMap<u8, (RadarGeom, f64, i64)>,
    label: u32,
) -> Option<PlotErr> {
    let p = cap.plots.get(label as usize)?;
    let (g, antenna_m, shift_ns) = geoms.get(&p.site)?;
    // The plot is of the aircraft where it was at the plot's time less the site's lag.
    let at_ns = p.time_ns + shift_ns;
    let plot = p.to_radar_plot(&crate::reader::Calib::default());
    // Which aircraft: by the place STARS gave the report, as the scorer does elsewhere.
    let pos = crate::split_score::plot_pos(cap, map, label)?.1;
    let aircraft = truth.of_plot(&DEFAULT_SPLIT, p.time_ns, pos, p.alt_ft)?;
    let (lat, lon, alt) = truth.at(aircraft, at_ns)?;
    let own_height = p.alt_ft != NONE_ALT;
    let h_ft = if own_height { p.alt_ft } else { alt };
    if h_ft == NONE_ALT {
        return None;
    }
    let h_m = f64::from(h_ft) * FT_M;
    let (rho, az_deg) = polar_of(g, lat, lon, h_m);
    let az = az_deg.to_radians();
    let range_m = plot.range_m - rho;
    let across_m = wrap(plot.az_deg.to_radians() - az) * rho;
    // The aircraft's course, from its reports three seconds either side.
    let (a, b) = (
        truth.at(aircraft, at_ns - 3 * NS)?,
        truth.at(aircraft, at_ns + 3 * NS)?,
    );
    let north = (b.0 - a.0).to_radians() * 6_371_008.8 / 6.0;
    let east = (b.1 - a.1).to_radians() * 6_371_008.8 * oa_math::cos(lat.to_radians()) / 6.0;
    let speed = oa_math::hypot(east, north);
    let (s, c) = (oa_math::sin(az), oa_math::cos(az));
    let e = (range_m * s + across_m * c, range_m * c - across_m * s);
    let lag_s = if speed > 30.0 {
        (e.0 * east + e.1 * north) / (speed * speed)
    } else {
        0.0
    };
    let above = h_m - antenna_m;
    Some(PlotErr {
        t: p.time_ns,
        site: p.site,
        aircraft,
        range_m,
        across_m,
        az,
        rho_m: rho,
        steep: above.abs() / rho,
        lag_s,
        own_height,
    })
}

fn errors(
    (cap, map): (&Capture, &PlaneMap),
    fits: &[SiteFit],
    res: &RunResult,
    truth: &TruthIndex,
) -> Errors {
    let mut geoms: HashMap<u8, (RadarGeom, f64, i64)> = fits
        .iter()
        .filter_map(|f| {
            let site = u8::try_from(f.site.sensor.checked_sub(1)?).ok()?;
            Some((site, (radar_geom(&f.site), f.site.height_m, 0)))
        })
        .collect();
    // First each site's median lag with no shift, then every error with the truth moved by it.
    let first = errors_pass((cap, map), res, truth, &geoms);
    for (site, g) in &mut geoms {
        let lag = first.site_bias.get(site).map_or(0.0, |b| b.2);
        g.2 = (lag * 1.0e9) as i64;
    }
    let mut errs = errors_pass((cap, map), res, truth, &geoms);
    // The lag reported for a site is the one taken off, plus what is left.
    for (site, b) in &mut errs.site_bias {
        b.2 += first.site_bias.get(site).map_or(0.0, |x| x.2);
    }
    errs
}

fn errors_pass(
    (cap, map): (&Capture, &PlaneMap),
    res: &RunResult,
    truth: &TruthIndex,
    geoms: &HashMap<u8, (RadarGeom, f64, i64)>,
) -> Errors {
    let mut by_key: HashMap<u32, Vec<PlotErr>> = HashMap::new();
    let mut per_site: HashMap<u8, [Vec<f64>; 3]> = HashMap::new();
    for &(_, key, label, _, how) in &res.assigned {
        if how & HOW_UNAPPLIED != 0 {
            continue;
        }
        let Some(e) = plot_err((cap, map), truth, geoms, label) else {
            continue;
        };
        let lists = per_site.entry(e.site).or_default();
        let [r, a, l] = lists;
        r.push(e.range_m);
        a.push(e.across_m / e.rho_m);
        l.push(e.lag_s);
        by_key.entry(key).or_default().push(e);
    }
    for v in by_key.values_mut() {
        v.sort_by_key(|e| e.t);
    }
    let site_bias = per_site
        .into_iter()
        .map(|(site, [mut r, mut a, mut l])| {
            (site, (median(&mut r), median(&mut a), median(&mut l)))
        })
        .collect();
    Errors { by_key, site_bias }
}

/// A radar's mean error over its plots of a window, less its site's median: range and across
/// range in metres, the unit vector to the aircraft (east, north), and whether any plot was
/// steep, far or without a height of its own.
#[derive(Debug, Clone, Copy)]
struct Side {
    range_m: f64,
    across_m: f64,
    u: (f64, f64),
    steep: bool,
    far: bool,
    borrowed_height: bool,
}

fn side(plots: &[&PlotErr], bias: (f64, f64, f64)) -> Option<Side> {
    let n = plots.len() as f64;
    if plots.len() < 2 {
        return None;
    }
    let mean = |f: &dyn Fn(&PlotErr) -> f64| plots.iter().map(|p| f(p)).sum::<f64>() / n;
    let az = plots.last()?.az;
    Some(Side {
        range_m: mean(&|p| p.range_m - bias.0),
        across_m: mean(&|p| p.across_m - bias.1 * p.rho_m),
        u: (oa_math::sin(az), oa_math::cos(az)),
        steep: plots.iter().any(|p| p.steep >= 0.176),
        far: plots.iter().any(|p| p.rho_m >= 100_000.0),
        borrowed_height: plots.iter().any(|p| !p.own_height),
    })
}

/// The track's course (radians) and vertical rate (ft/min) at `t`, from its newest row at or
/// before it.
fn row_at(res: &RunResult, rows: &[usize], t: i64) -> Option<(f64, f64)> {
    let out = &res.out;
    let k = rows.partition_point(|r| out.t_ns.get(*r).is_some_and(|rt| *rt <= t));
    let r = *rows.get(k.checked_sub(1)?)?;
    let (e, n) = (
        f64::from(*out.vel_east_mps.get(r)?),
        f64::from(*out.vel_north_mps.get(r)?),
    );
    Some((oa_math::atan2(e, n), f64::from(*out.vrate_fpm.get(r)?)))
}

/// What the second of `v` is, from the plots of its track ([`Errors`]) and the track's rows.
fn verdict(
    v: &ViewRow,
    (errs, truth): (&Errors, &TruthIndex),
    (res, rows): (&RunResult, &[usize]),
    steady: bool,
) -> Verdict {
    let t = (v.sec + 1) * NS;
    let mut marks = [false; MARKS.len()];
    let now = row_at(res, rows, t);
    let before = row_at(res, rows, t - 30 * NS);
    if let (Some(a), Some(b)) = (now, before) {
        marks[0] = wrap(a.0 - b.0).abs() >= 10f64.to_radians();
    }
    marks[1] = now.is_some_and(|a| a.1.abs() >= 1000.0);
    // The offset the detector judged against the course.
    if let Some(a) = now {
        let len = oa_math::hypot(v.view.resid[0], v.view.resid[1]);
        let along = v.view.resid[0] * oa_math::sin(a.0) + v.view.resid[1] * oa_math::cos(a.0);
        marks[5] = len > 1.0 && along.abs() / len >= 0.866;
    }
    marks[6] = steady;
    let all = errs.by_key.get(&v.key).map_or(&[][..], Vec::as_slice);
    let lo = all.partition_point(|e| e.t <= t - WINDOW_NS);
    let window: Vec<&PlotErr> = all
        .get(lo..)
        .unwrap_or(&[])
        .iter()
        .take_while(|e| e.t <= t)
        .collect();
    let aircraft: BTreeSet<u32> = window.iter().map(|e| e.aircraft).collect();
    let of =
        |site: u8| -> Vec<&PlotErr> { window.iter().filter(|e| e.site == site).copied().collect() };
    let bias = |site: u8| {
        errs.site_bias
            .get(&site)
            .copied()
            .unwrap_or((0.0, 0.0, 0.0))
    };
    let sides = (
        side(&of(v.sites.0), bias(v.sites.0)),
        side(&of(v.sites.1), bias(v.sites.1)),
    );
    if let Some(newest) = window.last() {
        let here = truth.at(newest.aircraft, t).map(|x| (x.0, x.1));
        marks[3] = here.is_some_and(|pos| truth.near(t, pos, 1852.0).len() >= 2);
    }
    if aircraft.len() >= 2 {
        return Verdict {
            cause: Cause::TwoAircraft,
            marks,
            shared_m: None,
        };
    }
    let (Some(a), Some(b)) = sides else {
        return Verdict {
            cause: Cause::NoTruth,
            marks,
            shared_m: None,
        };
    };
    marks[2] = a.steep || b.steep;
    marks[4] = a.borrowed_height || b.borrowed_height;
    marks[7] = a.far || b.far;
    // The offset of the lower site's plots from the higher's is the sum of these four.
    let shared = (a.range_m + b.range_m) / 2.0;
    let unshared = (a.range_m - b.range_m) / 2.0;
    let len = |x: f64, y: f64| oa_math::hypot(x, y);
    let terms = [
        (
            Cause::SharedRange,
            shared.abs() * len(a.u.0 - b.u.0, a.u.1 - b.u.1),
        ),
        (
            Cause::UnsharedRange,
            unshared.abs() * len(a.u.0 + b.u.0, a.u.1 + b.u.1),
        ),
        (Cause::Azimuth, a.across_m.abs()),
        (Cause::Azimuth, b.across_m.abs()),
    ];
    let mut cause = Cause::NoTruth;
    let mut most = -1.0;
    for (c, size) in terms {
        if size > most {
            (cause, most) = (c, size);
        }
    }
    Verdict {
        cause,
        marks,
        shared_m: Some(shared),
    }
}

/// What can be said of a second with no ADS-B report: how the offset lies and what the track is.
const SHAPES: [&str; 10] = [
    "the offset lies within 30 degrees of the line a range error shared by both radars gives",
    "... of across the beam of the lower site (its azimuth)",
    "... of across the beam of the higher site (its azimuth)",
    "... of along the beam of the lower site (its range)",
    "... of along the beam of the higher site (its range)",
    "the track is slower than 50 m/s",
    "every plot of the track in the last 45 s is a primary return",
    "two or more STARS tracks within 1 NM of it",
    "no STARS track within 1 NM of it",
    "no ADS-B aircraft within 1 NM of it",
];

/// The sites' places and each track's applied plots (time, label), for [`shape`].
struct Scene<'a> {
    cap: &'a Capture,
    sites: HashMap<u8, (f64, f64)>,
    applied: HashMap<u32, Vec<(i64, u32)>>,
}

impl<'a> Scene<'a> {
    fn new(cap: &'a Capture, fits: &[SiteFit], res: &RunResult) -> Self {
        let sites = fits
            .iter()
            .filter_map(|f| {
                let site = u8::try_from(f.site.sensor.checked_sub(1)?).ok()?;
                Some((site, (f.site.lat_deg, f.site.lon_deg)))
            })
            .collect();
        let mut applied: HashMap<u32, Vec<(i64, u32)>> = HashMap::new();
        for &(t, key, label, _, how) in &res.assigned {
            if how & HOW_UNAPPLIED == 0 {
                applied.entry(key).or_default().push((t, label));
            }
        }
        for v in applied.values_mut() {
            v.sort_unstable();
        }
        Scene {
            cap,
            sites,
            applied,
        }
    }
}

/// The track's place (degrees) and speed (m/s) at `t`, from its newest row at or before it.
fn place_at(res: &RunResult, rows: &[usize], t: i64) -> Option<((f64, f64), f64)> {
    let out = &res.out;
    let k = rows.partition_point(|r| out.t_ns.get(*r).is_some_and(|rt| *rt <= t));
    let r = *rows.get(k.checked_sub(1)?)?;
    let pos = (
        f64::from(*out.lat_e7.get(r)?) / 1.0e7,
        f64::from(*out.lon_e7.get(r)?) / 1.0e7,
    );
    let speed = oa_math::hypot(
        f64::from(*out.vel_east_mps.get(r)?),
        f64::from(*out.vel_north_mps.get(r)?),
    );
    Some((pos, speed))
}

/// The [`SHAPES`] of the second of `v`, and the size of the offset, the two ranges (lower site
/// first) and the speed.
fn shape(
    v: &ViewRow,
    scene: &Scene,
    truth: &TruthIndex,
    (res, rows): (&RunResult, &[usize]),
) -> Option<([bool; SHAPES.len()], [f64; 4])> {
    let t = (v.sec + 1) * NS;
    let (pos, speed) = place_at(res, rows, t)?;
    // The vector (east, north, metres) from a site to the track.
    let from = |site: u8| {
        let s = scene.sites.get(&site)?;
        let north = (pos.0 - s.0).to_radians() * 6_371_008.8;
        let east = (pos.1 - s.1).to_radians() * 6_371_008.8 * oa_math::cos(pos.0.to_radians());
        Some((east, north))
    };
    let (a, b) = (from(v.sites.0)?, from(v.sites.1)?);
    let (ra, rb) = (oa_math::hypot(a.0, a.1), oa_math::hypot(b.0, b.1));
    if ra < 1.0 || rb < 1.0 {
        return None;
    }
    let (ua, ub) = ((a.0 / ra, a.1 / ra), (b.0 / rb, b.1 / rb));
    let r = (v.view.resid[0], v.view.resid[1]);
    let len = oa_math::hypot(r.0, r.1);
    let lies = |x: (f64, f64)| {
        let n = oa_math::hypot(x.0, x.1);
        n > 0.2 && len > 1.0 && (r.0 * x.0 + r.1 * x.1).abs() / (n * len) >= 0.866
    };
    let mut m = [false; SHAPES.len()];
    m[0] = lies((ua.0 - ub.0, ua.1 - ub.1));
    m[1] = lies((ua.1, -ua.0));
    m[2] = lies((ub.1, -ub.0));
    m[3] = lies(ua);
    m[4] = lies(ub);
    m[5] = speed < 50.0;
    let plots = scene.applied.get(&v.key).map_or(&[][..], Vec::as_slice);
    let lo = plots.partition_point(|x| x.0 <= t - WINDOW_NS);
    let mut window = plots
        .get(lo..)
        .unwrap_or(&[])
        .iter()
        .take_while(|x| x.0 <= t)
        .peekable();
    m[6] = window.peek().is_some()
        && window.all(|x| {
            scene.cap.plots.get(x.1 as usize).is_some_and(|p| {
                p.to_radar_plot(&crate::reader::Calib::default())
                    .primary_only
            })
        });
    let stars = crate::split_score::stars_near(&scene.cap.refs, t, pos, 1852.0).len();
    m[7] = stars >= 2;
    m[8] = stars == 0;
    m[9] = truth.near(t, pos, 1852.0).is_empty();
    Some((m, [len, ra, rb, speed]))
}

/// The counts of a set of seconds: by cause, by mark, the tracks, and the shared range errors.
#[derive(Default)]
struct Tally {
    seconds: usize,
    causes: BTreeMap<Cause, usize>,
    marks: [usize; MARKS.len()],
    keys: BTreeSet<u32>,
    shared: Vec<f64>,
    pairs: BTreeMap<(u8, u8), usize>,
    shapes: [usize; SHAPES.len()],
    shaped: usize,
    sizes: [Vec<f64>; 4],
}

impl Tally {
    fn add(&mut self, v: &ViewRow, x: &Verdict) {
        self.seconds += 1;
        *self.causes.entry(x.cause).or_insert(0) += 1;
        for (n, on) in self.marks.iter_mut().zip(x.marks) {
            *n += usize::from(on);
        }
        self.keys.insert(v.key);
        self.shared
            .extend(x.shared_m.filter(|_| x.cause == Cause::SharedRange));
        *self.pairs.entry(v.sites).or_insert(0) += 1;
    }

    fn add_shape(&mut self, (marks, sizes): &([bool; SHAPES.len()], [f64; 4])) {
        self.shaped += 1;
        for (n, on) in self.shapes.iter_mut().zip(marks) {
            *n += usize::from(*on);
        }
        for (list, x) in self.sizes.iter_mut().zip(sizes) {
            list.push(*x);
        }
    }

    fn render_shapes(&mut self, s: &mut String) {
        let pct = |n: usize| 100.0 * n as f64 / self.shaped.max(1) as f64;
        for (words, n) in SHAPES.iter().zip(self.shapes) {
            let _ = writeln!(s, "  shape: {:5.1} % {words}", pct(n));
        }
        let [len, ra, rb, speed] = &mut self.sizes;
        let _ = writeln!(
            s,
            "  medians: offset {:.0} m, the lower site {:.0} km away, the higher {:.0} km, speed {:.0} m/s",
            median(len),
            median(ra) / 1000.0,
            median(rb) / 1000.0,
            median(speed)
        );
    }

    fn render(&self, s: &mut String, name: &str) {
        let pct = |n: usize| 100.0 * n as f64 / self.seconds.max(1) as f64;
        let _ = writeln!(
            s,
            "{name}: {} track-seconds on {} tracks",
            self.seconds,
            self.keys.len()
        );
        for (c, words) in CAUSES {
            let n = self.causes.get(&c).copied().unwrap_or(0);
            let _ = writeln!(s, "  {:5.1} % {words} ({n} s)", pct(n));
        }
        for (words, n) in MARKS.iter().zip(self.marks) {
            let _ = writeln!(s, "  marked: {:5.1} % {words}", pct(n));
        }
        let mut sizes: Vec<f64> = self.shared.iter().map(|x| x.abs()).collect();
        let _ = writeln!(
            s,
            "  the shared range error where it is the cause: median {:.0} m",
            median(&mut sizes)
        );
        let mut pairs: Vec<(usize, (u8, u8))> = self.pairs.iter().map(|(k, n)| (*n, *k)).collect();
        pairs.sort_unstable_by(|a, b| b.cmp(a));
        let top: Vec<String> = pairs
            .iter()
            .take(6)
            .map(|(n, k)| format!("{}-{} {:.0} %", k.0, k.1, pct(*n)))
            .collect();
        let _ = writeln!(s, "  by pair of sites: {}", top.join(", "));
    }
}

/// Whether an aircraft's own range error is the same on every radar: for each aircraft with 20
/// plots or more from each of two sites or more, the mean range error (less the site's median)
/// by site. Printed: the aircraft, those whose sites all agree in sign with every mean at or over
/// 30 m, and the spread of the means between aircraft against the spread between one aircraft's
/// sites.
fn render_own_range(s: &mut String, errs: &Errors) {
    let mut by: OwnRange = BTreeMap::new();
    for e in errs.by_key.values().flatten() {
        let bias = errs.site_bias.get(&e.site).map_or(0.0, |b| b.0);
        let slot = by
            .entry(e.aircraft)
            .or_default()
            .entry(e.site)
            .or_insert((0.0, 0));
        slot.0 += e.range_m - bias;
        slot.1 += 1;
    }
    let (mut aircraft, mut agree) = (0usize, 0usize);
    let (mut between, mut within) = (Vec::new(), Vec::new());
    for sites in by.values() {
        let means: Vec<f64> = sites
            .values()
            .filter(|x| x.1 >= 20)
            .map(|x| x.0 / x.1 as f64)
            .collect();
        if means.len() < 2 {
            continue;
        }
        aircraft += 1;
        let mean = means.iter().sum::<f64>() / means.len() as f64;
        let all_big = means.iter().all(|m| m.abs() >= 30.0);
        let one_sign = means.iter().all(|m| (*m > 0.0) == (mean > 0.0));
        agree += usize::from(all_big && one_sign);
        between.push(mean.abs());
        within.extend(means.iter().map(|m| (m - mean).abs()));
    }
    let _ = writeln!(
        s,
        "an aircraft's own range error (20 plots or more from each of 2 sites or more): {aircraft} aircraft; every site 30 m or more off the same way on {agree}; the aircraft's mean is off by a median of {:.0} m, its sites differ from that mean by a median of {:.0} m",
        median(&mut between),
        median(&mut within),
    );
}

/// The ends of the range bands of [`render_bands`], km.
const BANDS_KM: [f64; 5] = [50.0, 100.0, 150.0, 200.0, 250.0];

/// What a radar's error is made of, by range: for each site and range band, over the ADS-B
/// aircraft with 10 plots or more of the site in the band, the spread between aircraft of
/// their mean azimuth error (thousandths of a degree) and mean range error (metres), each less
/// the site's median, as 1.4826 times the median of the absolute values and as the 95 % and
/// 99 % points of them; and the spread of one aircraft's plots about its own mean. The spread
/// between aircraft is what is left for a pair's calibration to be wrong by on one track.
fn render_bands(s: &mut String, errs: &Errors) {
    // Site, band and aircraft: count, sums of azimuth (0.001 degrees) and range, and of squares.
    let mut cells: BTreeMap<(u8, usize, u32), [f64; 7]> = BTreeMap::new();
    for e in errs.by_key.values().flatten() {
        let bias = errs
            .site_bias
            .get(&e.site)
            .copied()
            .unwrap_or((0.0, 0.0, 0.0));
        let band = BANDS_KM
            .iter()
            .take_while(|b| e.rho_m >= **b * 1000.0)
            .count();
        let az = (e.across_m / e.rho_m - bias.1).to_degrees() * 1000.0;
        let r = e.range_m - bias.0;
        let c = cells.entry((e.site, band, e.aircraft)).or_insert([0.0; 7]);
        let lag = e.lag_s;
        for (slot, x) in c
            .iter_mut()
            .zip([1.0, az, r, az * az, r * r, lag, lag * lag])
        {
            *slot += x;
        }
    }
    let mut bands: BTreeMap<(u8, usize), [Vec<f64>; 6]> = BTreeMap::new();
    for ((site, band, _), [n, az, r, az2, r2, lag, lag2]) in cells {
        if n < 10.0 {
            continue;
        }
        let (ma, mr) = (az / n, r / n);
        let sd = |sum2: f64, mean: f64| {
            let var = sum2 / n - mean * mean;
            if var > 0.0 {
                var.sqrt()
            } else {
                0.0
            }
        };
        let [a, b, c, d, e, f] = bands.entry((site, band)).or_default();
        a.push(ma.abs());
        b.push(mr.abs());
        c.push(sd(az2, ma));
        d.push(sd(r2, mr));
        e.push((lag / n).abs());
        f.push(sd(lag2, lag / n));
    }
    let at = |v: &mut [f64], share: f64| {
        v.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
        let i = ((v.len() as f64 * share) as usize).min(v.len().saturating_sub(1));
        v.get(i).copied().unwrap_or(0.0)
    };
    for ((site, band), [mut a, mut b, mut c, mut d, mut e, mut f]) in bands {
        let from = band.checked_sub(1).and_then(|i| BANDS_KM.get(i)).copied();
        let _ = writeln!(
            s,
            "site {site} from {:.0} km: {} aircraft; azimuth between aircraft {:.0} (95 % {:.0}, 99 % {:.0}), one aircraft's plots {:.0}, 0.001 degrees; range between aircraft {:.0} m (95 % {:.0}, 99 % {:.0}), one aircraft's plots {:.0} m; lag between aircraft {:.2} s (95 % {:.2}), one aircraft's plots {:.2} s",
            from.unwrap_or(0.0),
            a.len(),
            1.4826 * at(&mut a, 0.5),
            at(&mut a, 0.95),
            at(&mut a, 0.99),
            at(&mut c, 0.5),
            1.4826 * at(&mut b, 0.5),
            at(&mut b, 0.95),
            at(&mut b, 0.99),
            at(&mut d, 0.5),
            1.4826 * at(&mut e, 0.5),
            at(&mut e, 0.95),
            at(&mut f, 0.5),
        );
    }
}

/// Whether a radar's azimuth error changes round the circle: for the three pairs of sites with
/// most judged seconds, and each site of the pair, the offset across that site's beam as an
/// angle at the site (thousandths of a degree; the sign is the lower site's plots clockwise of
/// the higher's as that site sees them), by the 30 degree sector the track lies in from it:
/// seconds, mean and standard deviation. A calibration holds one azimuth bias a radar, so a
/// mean that changes from sector to sector is error it cannot learn.
fn render_sectors(s: &mut String, res: &RunResult, scene: &Scene, rows: &HashMap<u32, Vec<usize>>) {
    let judged = |v: &&ViewRow| v.view.kind == PairKind::Joint && v.view.in_use;
    let mut count: BTreeMap<(u8, u8), usize> = BTreeMap::new();
    for v in res.views.iter().filter(judged) {
        *count.entry(v.sites).or_insert(0) += 1;
    }
    let mut pairs: Vec<(usize, (u8, u8))> = count.iter().map(|(k, n)| (*n, *k)).collect();
    pairs.sort_unstable_by(|a, b| b.cmp(a));
    for &(_, pair) in pairs.iter().take(3) {
        // Per site of the pair and sector: seconds, sum and sum of squares.
        let mut cells = [[(0usize, 0.0f64, 0.0f64); 12]; 2];
        let of_pair = res.views.iter().filter(judged).filter(|v| v.sites == pair);
        for v in of_pair.step_by(5) {
            let track = rows.get(&v.key).map_or(&[][..], Vec::as_slice);
            let Some((pos, _)) = place_at(res, track, (v.sec + 1) * NS) else {
                continue;
            };
            for (at, site) in [pair.0, pair.1].iter().enumerate() {
                let Some(x) = scene.sites.get(site) else {
                    continue;
                };
                let north = (pos.0 - x.0).to_radians() * 6_371_008.8;
                let east =
                    (pos.1 - x.1).to_radians() * 6_371_008.8 * oa_math::cos(pos.0.to_radians());
                let range = oa_math::hypot(east, north);
                if range < 1000.0 {
                    continue;
                }
                let across = (v.view.resid[0] * north - v.view.resid[1] * east) / range;
                let mdeg = (across / range).to_degrees() * 1000.0;
                let az = oa_math::rem_euclid(oa_math::atan2(east, north).to_degrees(), 360.0);
                let sector = ((az / 30.0) as usize).min(11);
                if let Some(c) = cells.get_mut(at).and_then(|r| r.get_mut(sector)) {
                    c.0 += 1;
                    c.1 += mdeg;
                    c.2 += mdeg * mdeg;
                }
            }
        }
        for (row, site) in cells.iter().zip([pair.0, pair.1]) {
            let text: Vec<String> = row
                .iter()
                .map(|c| {
                    let n = c.0.max(1) as f64;
                    let mean = c.1 / n;
                    let var = c.2 / n - mean * mean;
                    let sd = if var > 0.0 { var.sqrt() } else { 0.0 };
                    format!("{}:{:+.0}/{:.0}", c.0, mean, sd)
                })
                .collect();
            let _ = writeln!(
                s,
                "pair {}-{}, across the beam of site {site}, by sector from north (s:mean/sd, 0.001 degrees): {}",
                pair.0,
                pair.1,
                text.join(" ")
            );
        }
    }
}

/// A pair of sites on a track, and the sum of its offsets (east, north) with their count.
type PairOnTrack = (u32, (u8, u8));
type OffsetSum = (f64, f64, usize);
/// Each aircraft's range errors by site: their sum and count.
type OwnRange = BTreeMap<u32, BTreeMap<u8, (f64, usize)>>;

/// The report of the module text for a run as recorded with views kept.
pub fn render_tail((cap, map): (&Capture, &PlaneMap), fits: &[SiteFit], res: &RunResult) -> String {
    let truth = TruthIndex::new(&cap.ads);
    let errs = errors((cap, map), fits, res, &truth);
    let mut rows: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, key) in res.out.addr.iter().enumerate() {
        rows.entry(*key).or_default().push(i);
    }
    // The mean offset of each pair on each track over the track's life.
    let mut life: HashMap<PairOnTrack, OffsetSum> = HashMap::new();
    let judged = |v: &&ViewRow| v.view.kind == PairKind::Joint && v.view.in_use;
    for v in res.views.iter().filter(judged) {
        let x = life.entry((v.key, v.sites)).or_insert((0.0, 0.0, 0));
        x.0 += v.view.resid[0];
        x.1 += v.view.resid[1];
        x.2 += 1;
    }
    let scene = Scene::new(cap, fits, res);
    let (mut tail, mut base) = (Tally::default(), Tally::default());
    for (i, v) in res.views.iter().filter(judged).enumerate() {
        let stat = v.view.chi2 * v.view.limit / SPLIT_RAISE_CHI2;
        let in_tail = stat >= TAIL_STAT;
        if !in_tail && i % BASE_EVERY != 0 {
            continue;
        }
        let steady = life.get(&(v.key, v.sites)).is_some_and(|m| {
            let n = m.2.max(1) as f64;
            let mean = oa_math::hypot(m.0 / n, m.1 / n);
            m.2 >= 60 && mean >= 0.5 * oa_math::hypot(v.view.resid[0], v.view.resid[1])
        });
        let track = rows.get(&v.key).map_or(&[][..], Vec::as_slice);
        let x = verdict(v, (&errs, &truth), (res, track), steady);
        let side = if in_tail { &mut tail } else { &mut base };
        side.add(v, &x);
        if let Some(sh) = shape(v, &scene, &truth, (res, track)) {
            side.add_shape(&sh);
        }
    }
    let mut s = String::new();
    tail.render(
        &mut s,
        "one-aircraft tracks, calibration in use, statistic 6 or more",
    );
    tail.render_shapes(&mut s);
    base.render(&mut s, "for comparison, every 23rd second under 6");
    base.render_shapes(&mut s);
    render_own_range(&mut s, &errs);
    render_sectors(&mut s, res, &scene, &rows);
    render_bands(&mut s, &errs);
    let bias: BTreeMap<u8, (f64, f64, f64)> =
        errs.site_bias.iter().map(|(k, v)| (*k, *v)).collect();
    for (site, (r, a, l)) in bias {
        let _ = writeln!(
            s,
            "site {site}: median range error {r:.0} m, azimuth {:.3} degrees, lag {l:.2} s",
            a.to_degrees()
        );
    }
    s
}

/// Primary returns of the capture, for the question of tracks begun from them: how many of
/// the ADS-B aircraft had a stretch of 30 s or more in which every radar plot of them was a
/// primary return (plots at most 15 s apart), and how much of the primary returns no track
/// took lies in a cell of its radar (1/8 NM by 4 azimuth counts) that was hit again and again.
pub fn render_primary(
    (cap, map): (&Capture, &PlaneMap),
    fits: &[SiteFit],
    res: &RunResult,
) -> String {
    let truth = TruthIndex::new(&cap.ads);
    let used: BTreeSet<u8> = fits
        .iter()
        .filter_map(|f| u8::try_from(f.site.sensor.checked_sub(1)?).ok())
        .collect();
    let applied: BTreeSet<u32> = res
        .assigned
        .iter()
        .filter(|a| a.4 & HOW_UNAPPLIED == 0)
        .map(|a| a.2)
        .collect();
    // Each aircraft's plots: time and whether a primary return.
    let mut of: BTreeMap<u32, Vec<(i64, bool)>> = BTreeMap::new();
    let mut cells: HashMap<(u8, u32, u16), usize> = HashMap::new();
    let mut loose: Vec<(u8, u32, u16)> = Vec::new();
    for (n, p) in cap.plots.iter().enumerate() {
        if !used.contains(&p.site) {
            continue;
        }
        let label = u32::try_from(n).unwrap_or(u32::MAX);
        let primary = p
            .to_radar_plot(&crate::reader::Calib::default())
            .primary_only;
        let aircraft = crate::split_score::plot_pos(cap, map, label)
            .and_then(|(t, pos, alt, _)| truth.of_plot(&DEFAULT_SPLIT, t, pos, alt));
        if let Some(a) = aircraft {
            of.entry(a).or_default().push((p.time_ns, primary));
        }
        if primary && !applied.contains(&label) {
            let cell = (p.site, (p.range_nm * 8.0) as u32, p.acp / 4);
            *cells.entry(cell).or_insert(0) += 1;
            loose.push(cell);
        }
    }
    let (mut with, mut total_s, mut longest_s) = (0usize, 0i64, 0i64);
    for plots in of.values_mut() {
        plots.sort_unstable();
        let mut run: Option<(i64, i64)> = None;
        let mut any = false;
        let mut close = |run: Option<(i64, i64)>| {
            let len = run.map_or(0, |r| (r.1 - r.0) / NS);
            if len >= 30 {
                total_s += len;
                longest_s = longest_s.max(len);
                any = true;
            }
        };
        for &(t, primary) in plots.iter() {
            run = match (primary, run) {
                (true, Some((from, to))) if t - to <= 15 * NS => Some((from, t)),
                (true, was) => {
                    close(was);
                    Some((t, t))
                }
                (false, was) => {
                    close(was);
                    None
                }
            };
        }
        close(run);
        with += usize::from(any);
    }
    let mut s = String::new();
    let _ = writeln!(
        s,
        "primary returns: of {} ADS-B aircraft with radar plots, {with} had a stretch of 30 s or more with primary returns only; {total_s} s in all, longest {longest_s} s",
        of.len()
    );
    let share = |least: usize| {
        let n = loose
            .iter()
            .filter(|c| cells.get(*c).copied().unwrap_or(0) >= least)
            .count();
        100.0 * n as f64 / loose.len().max(1) as f64
    };
    let _ = writeln!(
        s,
        "primary returns no track took: {}; in a cell hit 5 times or more {:.1} %, 20 times or more {:.1} %, 100 times or more {:.1} %",
        loose.len(),
        share(5),
        share(20),
        share(100)
    );
    s
}
