//! The eligibility rule for a minimum below 5 NM (OA-CA-070, OA-CA-090, OA-CA-092) against a plain
//! reference model, on random inputs driven through the session: reports of two aircraft on one
//! address, plots from up to five radars, duplicates, bursts, late reports, reports below the bar,
//! silences, jumps, a filter restart, a change of address, a lost altitude, altitudes about
//! FL 230, the range limit and an area edge crossed, a radar down, a clock step, a full record
//! table and a second aircraft 4 NM away whose conflict alert shows the minimum really used, with
//! and without the radar fusion. The areas are of 3 NM and of 5 NM, overlapping, with altitude
//! bands, over a default of either, and the two aircraft may be at two altitudes, so that an edge
//! or a band may lie between them. Synthetic only.
//!
//! The model knows only what was sent, which aircraft the track's position is on, and the
//! requirement text. It keeps every report in a list and counts every one the tracker could have
//! applied, so it is never stricter than the engine may be: the engine must never give less than
//! 5 NM where the model says 5 NM, and may say 5 NM where the model allows less only for a reason
//! named here.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::*;
use crate::radar_fusion::RadarFusionOptions;
use crate::radar_input::{
    parse_sites, serialize_row, split, RadarFrames, RadarRow, RadarSites, RS2_HEADER,
    SITES_HEADER_KIND, SITES_TAG,
};
use crate::separation_mode::{Basis, SeparationSettings};
use oa_asterix::cat048::{Cat048, FlightLevel048, Polar, Trd048};
use oa_asterix::{encode_block, ms_to_time128, Block, SourceId};
use oa_track::radar::{polar_of, radar_geom};
use oa_track::source_contract::ReportKind;

const ADDRESS: u32 = 0x0040_0001;
/// The address the aircraft changes to.
const CHANGED: u32 = 0x0040_0002;
/// The second aircraft, 4 NM north of the first.
const WINGMAN: u32 = 0x0040_0003;
const MS: i64 = 1_000_000;
const NM: f64 = 1852.0;
/// Seconds of one case.
const SECONDS: i64 = 60;
/// Cases run.
const CASES: u64 = 1200;
/// Degrees of longitude a second at 200 m/s east, 41 degrees north.
const DEG_LON_PER_S: f64 = 200.0 / (111_320.0 * 0.7547);

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// Where trajectory `seg` is at `t_ns`: 0 the aircraft, 1 another on the same address 12 NM north,
/// 2 where the aircraft's reports jump to, 12 NM south, 3 the second aircraft, 4 NM north.
fn truth(seg: usize, t_ns: i64) -> (f64, f64) {
    let lat = [41.0, 41.2, 40.8, 41.0 + 4.0 / 60.0][seg];
    (lat, -87.0 + DEG_LON_PER_S * (t_ns as f64 / 1.0e9))
}

fn metres(a: (f64, f64), b: (f64, f64)) -> f64 {
    let p = |x: (f64, f64)| oa_geo::LatLon::new(x.0, x.1).unwrap();
    oa_geo::wgs84().inverse(p(a), p(b)).unwrap().distance_m
}

#[derive(Clone, Copy)]
struct Radar {
    at: (f64, f64),
    period_ms: i64,
    offset_ms: i64,
    mssr: bool,
}

struct Plot {
    radar: usize,
    seg: usize,
    address: u32,
    alt_ft: Option<i32>,
    time_ns: i64,
    receipt_ns: i64,
}

struct Report {
    /// The frame it arrives in.
    second: i64,
    seg: usize,
    address: u32,
    alt_ft: Option<i32>,
    source_ns: i64,
    good: bool,
    /// A report that only keeps the track alive: multilateration, never a basis.
    keep_alive: bool,
}

#[derive(Clone, Copy, Default)]
struct Knobs {
    other_reports: bool,
    other_plots: bool,
    late: bool,
    copies: bool,
    failing: bool,
    jump: bool,
    silence: bool,
    glitch: bool,
    rekey: bool,
    lost_altitude: bool,
    wrong_altitude: bool,
    feed_down: bool,
    clock_step: bool,
    crowd: bool,
}

impl Knobs {
    fn clean(self) -> bool {
        !(self.other_reports
            || self.other_plots
            || self.late
            || self.copies
            || self.failing
            || self.jump
            || self.silence
            || self.glitch
            || self.rekey
            || self.lost_altitude
            || self.wrong_altitude
            || self.feed_down
            || self.clock_step
            || self.crowd)
    }
}

/// One listed volume of a case: its box, degrees, its altitude band and its horizontal minimum,
/// metres.
#[derive(Clone, Copy, Debug)]
struct Listed {
    south: f64,
    north: f64,
    east: f64,
    lo_ft: i32,
    hi_ft: i32,
    h_m: u32,
}

/// The west edge of every listed volume, degrees.
const WEST: f64 = -88.0;

/// An area from 40 to 42 degrees north of every altitude flown.
fn whole_area(h_m: u32, east: f64) -> Listed {
    Listed {
        south: 40.0,
        north: 42.0,
        east,
        lo_ft: -2000,
        hi_ft: 60_000,
        h_m,
    }
}

impl Listed {
    /// Whether it is over a position, `slack` degrees of longitude past its east edge included.
    fn over(&self, (lat, lon): (f64, f64), slack: f64) -> bool {
        (self.south..=self.north).contains(&lat) && (WEST..=self.east + slack).contains(&lon)
    }
}

struct Case {
    fused: bool,
    basis: Basis,
    adsb_declared: bool,
    radars: Vec<Radar>,
    plots: Vec<Plot>,
    reports: Vec<Report>,
    knobs: Knobs,
    /// The altitude of the first aircraft and of the second.
    altitude_ft: i32,
    wing_ft: i32,
    /// The default volume's horizontal minimum, metres, and the listed volumes in their order.
    default_h_m: u32,
    volumes: Vec<Listed>,
    wingman: bool,
    /// The second from which a restart of the filter has certainly dropped what was applied before
    /// it, and the second of that event.
    restart: Option<(i64, i64)>,
    step_at: i64,
    down: (i64, i64),
}

impl Case {
    /// The altitude of the aircraft on trajectory `seg`.
    fn altitude_of(&self, seg: usize) -> i32 {
        altitude_on(seg, self.altitude_ft, self.wing_ft)
    }
}

fn altitude_on(seg: usize, altitude_ft: i32, wing_ft: i32) -> i32 {
    if seg == 3 {
        wing_ft
    } else {
        altitude_ft
    }
}

/// The default minimum and the listed volumes. Half the cases have one area of every altitude,
/// which may end where the aircraft fly out of it; the others up to three volumes, each of a part
/// of the latitudes or of the altitudes that may hold one aircraft of the two and not the other,
/// nor the midpoint. No edge is within 75 ft of an altitude flown or 1 NM of a latitude flown.
fn volumes_of(r: &mut Rng, cut: bool, altitude_ft: i32, wing_ft: i32) -> (u32, Vec<Listed>) {
    let east = if r.chance(30) { -86.93 } else { -86.0 };
    if !cut {
        let (default_h_m, area_h_m) = [
            (9260, 5556),
            (9260, 5556),
            (9260, 4000),
            (9260, 5000),
            (5556, 5556),
            (1300, 5556),
        ][r.below(6) as usize];
        return (default_h_m, vec![whole_area(area_h_m, east)]);
    }
    let default_h_m = [9260, 9260, 5556][r.below(3) as usize];
    let apart = wing_ft - altitude_ft;
    let mut volumes: Vec<Listed> = (0..1 + r.below(3))
        .map(|_| {
            let (south, north) = [
                (40.0, 42.0),
                (40.0, 42.0),
                (40.0, 41.02),
                (40.0, 41.05),
                (41.02, 42.0),
                (41.05, 42.0),
            ][r.below(6) as usize];
            let edge = altitude_ft
                + [
                    apart / 4,
                    apart * 3 / 4,
                    apart.min(0) - 200,
                    apart.max(0) + 200,
                ][r.below(4) as usize];
            // The aircraft at one altitude: an edge between them would be at it.
            let edge = if apart == 0 { altitude_ft + 200 } else { edge };
            let (lo_ft, hi_ft) =
                [(-2000, 60_000), (-2000, edge), (edge, 60_000)][r.below(3) as usize];
            Listed {
                south,
                north,
                east,
                lo_ft,
                hi_ft,
                h_m: [5556, 5556, 9260, 4000][r.below(4) as usize],
            }
        })
        .collect();
    // With 5 NM everywhere the mode is not in use and there is nothing to ask.
    if default_h_m == 9260 && volumes.iter().all(|v| v.h_m == 9260) {
        volumes[0].h_m = 5556;
    }
    (default_h_m, volumes)
}

fn knobs_of(r: &mut Rng, dirty: bool) -> Knobs {
    let pick = |r: &mut Rng, p| dirty && r.chance(p);
    Knobs {
        other_reports: pick(r, 25),
        other_plots: pick(r, 40),
        late: pick(r, 35),
        copies: pick(r, 35),
        failing: pick(r, 30),
        jump: pick(r, 20),
        silence: pick(r, 30),
        glitch: pick(r, 20),
        rekey: pick(r, 20),
        lost_altitude: pick(r, 25),
        wrong_altitude: pick(r, 20),
        feed_down: pick(r, 20),
        clock_step: pick(r, 15),
        crowd: pick(r, 15),
    }
}

fn radars_of(r: &mut Rng, fused: bool) -> Vec<Radar> {
    let count = if r.chance(20) { 5 } else { 1 + r.below(2) } as usize;
    let five = count == 5;
    (0..count)
        .map(|i| {
            let mssr = r.chance(30);
            // NM south of the aircraft's start.
            let away = [10.0, 25.0, 38.0, 39.9, 45.0, 55.0, 59.9]
                [if five { 0 } else { r.below(7) as usize }];
            Radar {
                at: (41.0 - away / 60.0, -87.0 - 0.02 * i as f64),
                period_ms: if five {
                    5000
                } else {
                    4000 + 1000 * r.below(3) as i64
                },
                // With the fusion an input timed before the second of the frame that brings it
                // is dropped as late (OA-TRK-088), so its radars turn on whole seconds.
                offset_ms: match (fused, five) {
                    (true, true) => 1000 + 1000 * i as i64,
                    (true, false) => 1000 * (1 + r.below(3) as i64),
                    (false, true) => 200 + 1000 * i as i64,
                    (false, false) => 200 + r.below(3000) as i64,
                },
                mssr,
            }
        })
        .collect()
}

/// The times at which things happen to the aircraft of a case.
#[derive(Clone, Copy)]
struct Flight {
    knobs: Knobs,
    jump_at: i64,
    quiet: (i64, i64),
    rekey_at: i64,
    lost_at: i64,
    altitude_ft: i32,
    wing_ft: i32,
}

impl Flight {
    fn silent(&self, s: i64) -> bool {
        self.knobs.silence && s >= self.quiet.0 && s < self.quiet.0 + self.quiet.1
    }
    fn main(&self, s: i64) -> usize {
        usize::from(self.knobs.jump && s >= self.jump_at) * 2
    }
    fn address(&self, s: i64) -> u32 {
        if self.knobs.rekey && s >= self.rekey_at {
            CHANGED
        } else {
            ADDRESS
        }
    }
    fn altitude(&self, s: i64, seg: usize) -> Option<i32> {
        (!(self.knobs.lost_altitude && s >= self.lost_at)).then_some(altitude_on(
            seg,
            self.altitude_ft,
            self.wing_ft,
        ))
    }
}

fn plots_of(
    r: &mut Rng,
    flight: &Flight,
    radars: &[Radar],
    fused: bool,
    wingman: bool,
) -> Vec<Plot> {
    let knobs = flight.knobs;
    let five = radars.len() == 5;
    let mut plots = Vec::new();
    for (i, radar) in radars.iter().enumerate() {
        let mut t = radar.offset_ms;
        while t <= SECONDS * 1000 {
            let s = t / 1000 + 1;
            let sent =
                (five || !flight.silent(s)) && r.chance(if knobs.clean() { 100 } else { 92 });
            let mut latency = if fused { 0 } else { 50 + r.below(300) as i64 };
            if knobs.late && r.chance(15) {
                latency += 1000 + r.below(7000) as i64;
            }
            let mut add = |time_ms: i64, seg, address, alt_ft| {
                plots.push(Plot {
                    radar: i,
                    seg,
                    address,
                    alt_ft,
                    time_ns: time_ms * MS,
                    receipt_ns: (time_ms + latency) * MS,
                });
            };
            if sent {
                let wrong = knobs.wrong_altitude && r.chance(40);
                let alt = flight
                    .altitude(s, flight.main(s))
                    .map(|a| a + if wrong { 3000 } else { 0 });
                add(t, flight.main(s), flight.address(s), alt);
                if knobs.copies && r.chance(25) {
                    add(t, flight.main(s), flight.address(s), alt);
                    add(t + 100, flight.main(s), flight.address(s), alt);
                    add(t + 200, flight.main(s), flight.address(s), alt);
                }
            }
            if knobs.other_plots && r.chance(70) {
                add(
                    if fused { t } else { t + 30 },
                    1,
                    flight.address(s),
                    flight.altitude(s, 1),
                );
            }
            if wingman {
                add(t, 3, WINGMAN, flight.altitude(s, 3));
            }
            t += radar.period_ms;
        }
    }
    plots
}

fn case(seed: u64) -> Case {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let fused = seed % 2 == 1;
    // A third of the cases are clean, so that eligibility is shown to be reached.
    let dirty = seed % 3 != 0;
    let knobs = knobs_of(&mut r, dirty);
    let altitude_ft = [20_000, 20_000, 22_900, 23_000, 23_100, 25_000][r.below(6) as usize];
    let cut = r.chance(50);
    let wing_ft = altitude_ft
        + if cut {
            [0, 300, 500, 800, -300, -500, -800][r.below(7) as usize]
        } else {
            0
        };
    let (default_h_m, volumes) = volumes_of(&mut r, cut, altitude_ft, wing_ft);
    let wingman = r.chance(if cut { 90 } else { 40 });
    // The second aircraft is then one no radar sees and no direct ADS-B reports, so that of the
    // pair only the first can be eligible.
    let bare = wingman && r.chance(40);
    let lost_at = 14 + r.below(20) as i64;
    let rekey_at = 14 + r.below(20) as i64;
    let glitch_at = 14 + r.below(20) as i64;
    let step_at = if knobs.clock_step {
        14 + r.below(25) as i64
    } else {
        i64::MAX
    };
    let down_from = 10 + r.below(20) as i64;
    let down = if knobs.feed_down {
        (down_from, down_from + 5 + r.below(20) as i64)
    } else {
        (i64::MAX, i64::MAX)
    };
    let radars = radars_of(&mut r, fused);
    let five = radars.len() == 5;
    let jump_at = 12 + r.below(20) as i64;
    let quiet = (10 + r.below(15) as i64, 4 + r.below(14) as i64);
    let adsb = !five && r.chance(70);
    let flight = Flight {
        knobs,
        jump_at,
        quiet,
        rekey_at,
        lost_at,
        altitude_ft,
        wing_ft,
    };
    let silent = |s| flight.silent(s);
    let main = |s| flight.main(s);
    let address = |s| flight.address(s);
    let altitude = |s, seg| flight.altitude(s, seg);
    // A run of reports displaced far enough, long enough, restarts a filter held by reports alone.
    let glitched = knobs.glitch && !knobs.late && !fused && adsb;
    let glitch = |s: i64| glitched && (glitch_at..glitch_at + 6).contains(&s);
    let mut reports = Vec::new();
    for s in 1..=SECONDS {
        let mut send = |r: &mut Rng, seg, address| {
            // And its reports are of the frame's own instant unless they are late.
            let mut age = if fused { 0 } else { 50 + r.below(800) as i64 };
            if knobs.late && r.chance(15) {
                age += 1000 + r.below(6000) as i64;
            }
            // Its copies may be timed up to 4 ms before it.
            let source_ns = (s * 1000 - age).max(10) * MS;
            let good = !(knobs.failing && r.chance(12));
            let report = |source_ns| Report {
                second: s,
                seg,
                address,
                alt_ft: altitude(s, seg),
                source_ns,
                good,
                keep_alive: false,
            };
            reports.push(report(source_ns));
            if knobs.copies && r.chance(20) {
                for k in 1..=4 {
                    reports.push(report(if fused {
                        source_ns - k * MS
                    } else {
                        source_ns + k * MS
                    }));
                }
            }
        };
        // No silence or chance loses a report of the run.
        if glitch(s) || (!silent(s) && (adsb || s <= 3) && r.chance(96)) {
            send(&mut r, if glitch(s) { 2 } else { main(s) }, address(s));
        }
        if knobs.other_reports && r.chance(25) {
            send(&mut r, 1, address(s));
        }
        if wingman && !bare && (adsb || s <= 3) {
            send(&mut r, 3, WINGMAN);
        }
        if bare {
            reports.push(Report {
                second: s,
                seg: 3,
                address: WINGMAN,
                alt_ft: altitude(s, 3),
                // With the fusion an input timed before the frame's second is dropped as late.
                source_ns: (s * 1000 - if fused { 0 } else { 100 }) * MS,
                good: true,
                keep_alive: true,
            });
        }
        // The track has to live for plots to be applied to it: without ADS-B, a report that is
        // no basis would do the same, so a failing one is not used.
        if !adsb && s > 3 && !silent(s) {
            let mut alive = vec![(main(s), address(s))];
            if wingman && !bare {
                alive.push((3, WINGMAN));
            }
            for (seg, address) in alive {
                reports.push(Report {
                    second: s,
                    seg,
                    address,
                    alt_ft: altitude(s, seg),
                    source_ns: (s * 1000 - 100) * MS,
                    good: true,
                    keep_alive: true,
                });
            }
        }
    }
    let mut plots = plots_of(&mut r, &flight, &radars, fused, wingman && !bare);
    plots.sort_by_key(|p| p.receipt_ns);
    Case {
        fused,
        basis: if r.chance(10) {
            Basis::Track
        } else {
            Basis::Radar
        },
        adsb_declared: r.chance(75),
        radars,
        plots,
        reports,
        knobs,
        altitude_ft,
        wing_ft,
        default_h_m,
        volumes,
        wingman,
        restart: glitched.then_some((glitch_at + 4, glitch_at)),
        step_at,
        down,
    }
}

fn site_bytes(radars: &[Radar]) -> Vec<u8> {
    let mut text = format!("{SITES_HEADER_KIND}\n");
    for (i, r) in radars.iter().enumerate() {
        text.push_str(&format!(
            "1\t{i}\tR{i}\t{:.5}\t{:.5}\t30.0\t{}\t200\t0.000\t0.00000\t{}\n",
            r.at.0,
            r.at.1,
            r.period_ms / 1000,
            if r.mssr { "mssr" } else { "" }
        ));
    }
    text.into_bytes()
}

fn plot_row(sites: &RadarSites, p: &Plot) -> RadarRow {
    let g = radar_geom(&sites.fusion_sites()[p.radar]);
    let (lat, lon) = truth(p.seg, p.time_ns);
    let height_m = f64::from(p.alt_ft.unwrap_or(20_000)) * 0.3048;
    let (range_m, az) = polar_of(&g, lat, lon, height_m);
    let row = &sites.rows()[p.radar];
    let rec = Cat048 {
        source: SourceId {
            sac: row.sac,
            sic: row.sic,
        },
        time_of_day: Some(ms_to_time128(u32::try_from(p.time_ns / MS).unwrap())),
        descriptor: Some(Trd048 {
            typ: 5,
            simulated: true,
            ..Trd048::default()
        }),
        polar: Some(Polar {
            rho: (range_m / 7.234375).round() as u16,
            theta: ((az / 360.0 * 65_536.0).round() as u32 % 65_536) as u16,
        }),
        address: Some(p.address),
        flight_level: p.alt_ft.map(|alt| FlightLevel048 {
            not_validated: false,
            garbled: false,
            raw: i16::try_from(alt / 25).unwrap(),
        }),
        ..Cat048::default()
    };
    RadarRow {
        receipt_ns: p.receipt_ns,
        sac: row.sac,
        sic: row.sic,
        block: encode_block(&Block::Cat048(vec![rec])).unwrap(),
    }
}

fn marker_row(sites: &RadarSites, radar: usize, t_ns: i64) -> RadarRow {
    let row = &sites.rows()[radar];
    let rec = oa_asterix::cat034::Cat034 {
        source: SourceId {
            sac: row.sac,
            sic: row.sic,
        },
        message_type: oa_asterix::cat034::NORTH_MARKER,
        time_of_day: Some(ms_to_time128(u32::try_from(t_ns / MS).unwrap())),
        sector: Some(0),
        ..Default::default()
    };
    RadarRow {
        receipt_ns: t_ns,
        sac: row.sac,
        sic: row.sic,
        block: encode_block(&Block::Cat034(vec![rec])).unwrap(),
    }
}

fn event(report: &Report, sequence: u64) -> NormalizedEvent {
    let mut e = position(
        report.second * SECOND_NS,
        report.source_ns,
        report.address,
        sequence,
    );
    e.identity.flight_gufi = u128::from(report.address);
    let (lat, lon) = truth(report.seg, report.source_ns);
    if let EventKind::Position {
        latitude_e7,
        longitude_e7,
        altitude_ft,
        vertical_rate_fpm,
        east_mmps,
        accuracy,
        ..
    } = &mut e.kind
    {
        *latitude_e7 = (lat * 1e7).round() as i32;
        *longitude_e7 = (lon * 1e7).round() as i32;
        *altitude_ft = report.alt_ft;
        *vertical_rate_fpm = report.alt_ft.map(|_| 0);
        *east_mmps = 200_000;
        *accuracy = crate::input::PositionAccuracy {
            low_quality: !report.good,
            kind: if report.keep_alive {
                ReportKind::Mlat
            } else {
                ReportKind::Direct
            },
            ..crate::input::PositionAccuracy::FIXED_10M
        };
    }
    e
}

fn preset_bytes_of(default_h_m: u32, volumes: &[Listed]) -> Vec<u8> {
    let mut text = format!(
        "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,{default_h_m},1000\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\n"
    );
    let e7 = |degrees: f64| (degrees * 1e7).round() as i64;
    for v in volumes {
        text.push_str(&format!(
            "volume=box,{},{},{},{},{},{},{},1000\n",
            e7(v.south),
            e7(v.north),
            e7(WEST),
            e7(v.east),
            v.lo_ft,
            v.hi_ft,
            v.h_m
        ));
    }
    text.into_bytes()
}

fn preset_session(fused: bool, sites: &RadarSites, bytes: &[u8]) -> Surveillance {
    let preset = oa_ca::ca_preset_parse(bytes, "ZAU").unwrap();
    let profile = SurveillanceProfile {
        render_scope: false,
        ..DEFAULT_SURVEILLANCE_PROFILE
    };
    let mut s = surveillance_new_with_profile_and_ca(
        test_model(),
        test_config(100.0),
        profile,
        Some((&preset, oa_sha256::sha256(bytes))),
    )
    .unwrap();
    if fused {
        let options = RadarFusionOptions {
            registration: false,
        };
        surveillance_attach_radar(&mut s, sites, [7; 32], options).unwrap();
    }
    s
}

/// A report the model holds as possibly applied: whose address, which trajectory, which radar
/// (none for ADS-B), its own time.
struct Held {
    address: u32,
    seg: usize,
    radar: Option<usize>,
    time_ns: i64,
}

/// Whether a minimum below 5 NM can apply where trajectory `seg` is at `now`, whatever its
/// altitude: anywhere when the default volume is below it, else inside a volume that is.
fn reduced_at(c: &Case, seg: usize, now: i64) -> bool {
    c.default_h_m < 9260
        || c.volumes
            .iter()
            .any(|v| v.h_m < 9260 && v.over(truth(seg, now), 0.001))
}

/// The minimum the volumes give one place, metres: the first of the list that holds it, else the
/// default's.
fn minimum_at(c: &Case, at: (f64, f64), altitude_ft: i32) -> u32 {
    c.volumes
        .iter()
        .find(|v| v.over(at, 0.0) && (v.lo_ft..=v.hi_ft).contains(&altitude_ft))
        .map_or(c.default_h_m, |v| v.h_m)
}

/// The minimum of the aircraft on trajectory `seg` alone, at its own position and altitude: 3 NM
/// is for an aircraft in the area (JO 7110.65BB 5-5-4), so each is asked for itself.
fn own_minimum(c: &Case, seg: usize, now: i64) -> u32 {
    minimum_at(c, truth(seg, now), c.altitude_of(seg))
}

/// The minimum of the point midway between the two aircraft, at their mean altitude: what a pair
/// must not be judged by alone.
fn minimum_between(c: &Case, now: i64) -> u32 {
    let (one, other) = (truth(0, now), truth(3, now));
    let middle = ((one.0 + other.0) / 2.0, (one.1 + other.1) / 2.0);
    minimum_at(c, middle, (c.altitude_ft + c.wing_ft) / 2)
}

/// Whether the aircraft, which fly east together, are at the east edge of a volume, where the
/// track may be on the other side of it.
fn at_an_edge(c: &Case, now: i64) -> bool {
    let (_, lon) = truth(0, now);
    c.volumes.iter().any(|v| (lon - v.east).abs() < 0.002)
}

/// What the requirement text allows at `now` for the track of `address` on trajectory `seg`, from
/// what was applied after `since`: `(by a radar, by ADS-B)`. `altitudes` holds the reports that
/// gave the track an altitude.
#[allow(clippy::too_many_arguments)]
fn model(
    c: &Case,
    held: &[Held],
    altitudes: &[Held],
    (address, seg): (u32, usize),
    since: i64,
    bad: i64,
    now: i64,
) -> (bool, bool) {
    if c.altitude_of(seg) > 23_000 || !reduced_at(c, seg, now) {
        return (false, false);
    }
    let altitude_within = |limit: i64| {
        altitudes.iter().any(|a| {
            a.address == address && a.seg == seg && a.time_ns > since && now - a.time_ns <= limit
        })
    };
    let of = |radar: Option<usize>, after: i64| {
        let mut times: Vec<i64> = held
            .iter()
            .filter(|h| {
                h.address == address && h.seg == seg && h.radar == radar && h.time_ns > after
            })
            .map(|h| h.time_ns)
            .collect();
        times.sort_unstable();
        times
    };
    let second = now / SECOND_NS;
    let by_radar = c.radars.iter().enumerate().any(|(i, radar)| {
        if i == 0 && (c.down.0..c.down.1).contains(&second) {
            return false;
        }
        let period = radar.period_ms * MS;
        let limit = if radar.mssr { 60.0 } else { 40.0 } * NM + 60.0;
        let in_range = |t: i64| c.basis == Basis::Track || metres(radar.at, truth(seg, t)) < limit;
        let times = of(Some(i), since);
        let (mut run, mut counted, mut last) = (0, None::<i64>, None::<i64>);
        for &t in &times {
            match (counted, last) {
                (Some(at), Some(before)) if (t - before) * 2 <= period * 3 => {
                    if (t - at) * 2 >= period {
                        run += 1;
                        counted = Some(t);
                    }
                }
                _ => {
                    run = 0;
                    counted = Some(t);
                }
            }
            last = Some(t);
        }
        run >= 2
            && last.is_some_and(|t| now - t <= 2 * period)
            && altitude_within(2 * period)
            && in_range(now)
            && times.iter().any(|&t| now - t <= 2 * period && in_range(t))
    });
    let times = of(None, since.max(bad));
    let (mut run, mut counted, mut last) = (0, 0_i64, None::<i64>);
    for &t in &times {
        match last {
            Some(before) if t - before <= 3 * SECOND_NS => {
                if t - counted >= SECOND_NS / 2 {
                    run += 1;
                    counted = t;
                }
            }
            _ => {
                run = 1;
                counted = t;
            }
        }
        last = Some(t);
    }
    let by_adsb = c.adsb_declared
        && run >= 5
        && last.is_some_and(|t| now - t <= 6 * SECOND_NS)
        && altitude_within(6 * SECOND_NS);
    (by_radar, by_adsb)
}

/// The counters that move when a filter starts again, or a report is refused or not taken whole.
fn disturbances(s: &Surveillance) -> u64 {
    let t = tracker_stats(s.trk());
    t.resyncs
        + t.refiltered
        + t.init_implausible
        + t.init_window_expired
        + t.alt_rejected
        + t.jump_rejected
        + t.moves_unconfirmed
        + t.moves_rolled_back
        + t.duplicates
        + t.late_window
        + t.late_ring
}

/// The named reasons for which the engine may keep a track at 5 NM where the model allows less.
fn named_reason(c: &Case, second: i64, disturbed_at: i64, seg: usize) -> Option<&'static str> {
    let k = c.knobs;
    if k.other_reports || k.other_plots {
        return Some(
            "the tracker or the fusion gives a shared address's report to one aircraft only",
        );
    }
    if k.late {
        return Some("a late report is not counted once a later one has been");
    }
    if second - disturbed_at <= 20 {
        return Some("the tracker restarted, refused or did not take whole a report lately");
    }
    if k.jump || k.silence || k.glitch || k.rekey || k.clock_step {
        return Some("the track or its records begin again with a new warm-up");
    }
    if k.failing {
        return Some("a report below the bar ends the run at once");
    }
    if k.wrong_altitude || k.lost_altitude {
        return Some("a plot or report without the right altitude is not taken whole");
    }
    if k.crowd {
        return Some("the record table is full");
    }
    if c.radars.len() > 4 {
        return Some("more radars than an address keeps runs for");
    }
    let now = second * SECOND_NS;
    if at_an_edge(c, now) {
        return Some("at the edge of the area");
    }
    if c.radars.iter().any(|r| {
        let limit = if r.mssr { 60.0 } else { 40.0 } * NM;
        (metres(r.at, truth(seg, now)) - limit).abs() < 1.5 * NM
    }) {
        return Some("at the range limit");
    }
    None
}

#[derive(Default)]
struct Tally {
    failed: Vec<String>,
    by_radar: [u64; 2],
    by_adsb: [u64; 2],
    /// Frames in which conflict alert was checked against the model's 5 NM, those of them in which
    /// only one aircraft's own place asks for it, and those checked to be clear at 3 NM.
    pairs: [u64; 2],
    split: [u64; 2],
    clear: [u64; 2],
    /// Frames that would be clear but for the place the pair will be at, where it has 5 NM.
    ahead: u64,
    /// Frames in which the 3 NM ring was checked against the model.
    rings: [u64; 2],
}

impl Tally {
    /// Counts a frame the engine found a track eligible on one source alone.
    fn eligible(&mut self, mode: usize, engine: bool, (radar, adsb): (bool, bool)) {
        self.by_radar[mode] += u64::from(engine && radar && !adsb);
        self.by_adsb[mode] += u64::from(engine && adsb && !radar);
    }

    /// Counts a frame the pair was judged in; what is wrong when conflict alert did not do what
    /// is due.
    fn judge(&mut self, mode: usize, due: Due, conflict: bool) -> Option<&'static str> {
        match due {
            Due::Alert { split } => {
                self.pairs[mode] += 1;
                self.split[mode] += u64::from(split);
                (!conflict).then_some("no conflict alert where the model says 5 NM")
            }
            Due::Ahead => {
                self.ahead += 1;
                (!conflict).then_some("no conflict alert where the pair will have 5 NM")
            }
            Due::Clear => {
                self.clear[mode] += 1;
                conflict.then_some("a conflict at 4 NM where all of the pair has 3 NM or less")
            }
            Due::Unsaid => None,
        }
    }
}

/// Whether the 3 NM ring is drawn where the model says more: `on` is the trajectory of a track
/// the model allows less than 5 NM, and `seen` counts the frames with a ring. At an edge, or with
/// the track not at the altitude sent, only the first is asked.
fn ring_is_wrong(
    c: &Case,
    (ring, on, level): (bool, Option<usize>, bool),
    now: i64,
    seen: &mut u64,
) -> bool {
    *seen += u64::from(ring);
    let unsure = !level || at_an_edge(c, now);
    ring && !on.is_some_and(|seg| unsure || own_minimum(c, seg, now) == 5556)
}

/// What the run knows of one address's track.
#[derive(Clone, Copy)]
struct Followed {
    address: u32,
    on: Option<usize>,
    since: i64,
    bad: i64,
    changed_at: i64,
    /// Conflict alert takes confirmed tracks only.
    confirmed: bool,
    /// The track's altitude, NaN when it has none.
    alt_ft: f32,
    /// At least the 95 % radius of the track's position, metres.
    r95_m: f64,
}

impl Followed {
    /// Whether the track's altitude is that of the aircraft it is on, within 60 ft.
    fn level(&self, c: &Case) -> bool {
        self.on
            .is_some_and(|seg| (self.alt_ft - c.altitude_of(seg) as f32).abs() <= 60.0)
    }
}

fn rows_of(c: &Case, sites: &RadarSites) -> Vec<RadarRow> {
    let mut rows: Vec<RadarRow> = c.plots.iter().map(|p| plot_row(sites, p)).collect();
    for (i, radar) in c.radars.iter().enumerate() {
        let mut t = 100;
        while t <= SECONDS * 1000 {
            rows.push(marker_row(sites, i, t * MS));
            t += radar.period_ms;
        }
    }
    rows.sort_by_key(|row| row.receipt_ns);
    rows
}

fn session_of(c: &Case, sites: &RadarSites) -> Surveillance {
    let preset = preset_bytes_of(c.default_h_m, &c.volumes);
    let mut s = preset_session(c.fused, sites, &preset);
    if c.knobs.crowd {
        let preset = oa_ca::ca_preset_parse(&preset, "ZAU").unwrap();
        let config = regional_ca_config(DEFAULT_SURVEILLANCE_PROFILE, Some(&preset));
        s.separation = crate::separation_mode::SeparationMode::new(&config, 1);
    }
    s.separation.set_settings(SeparationSettings {
        basis: c.basis,
        adsb_validated: c.adsb_declared,
        feed_labels_non_direct: c.adsb_declared,
    });
    s
}

fn describe(c: &Case) -> String {
    let k = c.knobs;
    format!(
            "fused {} basis {:?} declared {} radars {} alt {} and {} default {} volumes {:?} wingman {} other {}/{} late {} copies {} failing {} jump {} silence {} glitch {} rekey {} lost {} wrong {} down {} step {} crowd {}",
            c.fused, c.basis, c.adsb_declared, c.radars.len(), c.altitude_ft, c.wing_ft, c.default_h_m,
            c.volumes, c.wingman, k.other_reports, k.other_plots, k.late, k.copies,
            k.failing, k.jump, k.silence, k.glitch, k.rekey, k.lost_altitude, k.wrong_altitude,
            k.feed_down, k.clock_step, k.crowd
    )
}

/// Reads where the track of `f` is now and gives the time after which what was applied counts.
fn follow(s: &Surveillance, c: &Case, f: &mut Followed, second: i64) -> i64 {
    let now = second * SECOND_NS;
    let found = oa_track::tracker_predict(s.trk(), f.address, now);
    f.confirmed = found.as_ref().is_some_and(|(_, confirmed, _)| *confirmed);
    let track = found
        .as_ref()
        .map(|(row, _, _)| (f64::from(row.lat_e7) / 1.0e7, f64::from(row.lon_e7) / 1.0e7));
    let on = track.and_then(|at| (0..4).find(|&seg| metres(at, truth(seg, now)) < 1.9 * NM));
    f.alt_ft = f32::NAN;
    if let Some((row, _, _)) = &found {
        f.alt_ft = row.alt_ft;
        // 2.45 standard deviations hold 95 % on a circle, and the trace bounds the ellipse.
        f.r95_m = 2.45 * f64::from(row.pos_cov_m2[0] + row.pos_cov_m2[2]).sqrt();
    }
    if on != f.on {
        // What was applied before the track came to this aircraft is another track's.
        if f.on.is_some() || on.is_none() {
            f.since = now - SECOND_NS;
        }
        f.on = on;
        f.changed_at = second;
    }
    let mut since = f.since;
    if let Some((from, at)) = c.restart {
        if second >= from && f.address != WINGMAN {
            since = since.max((at - 1) * SECOND_NS);
        }
    }
    since
}

/// Which of `followed` is the first aircraft, when both aircraft are followed and nothing has
/// lately disturbed their tracks: conflict alert then judges the pair 4 NM apart, inside the
/// vertical minimum by their altitudes or, where one has none, on the horizontal alone.
fn pair_judged(
    c: &Case,
    followed: &[Followed; 3],
    second: i64,
    disturbed_at: i64,
) -> Option<usize> {
    let main = usize::from(followed[1].on == Some(0));
    let settled = |f: &Followed, seg| {
        f.confirmed
            && f.on == Some(seg)
            && second - f.changed_at >= 5
            && (f.level(c) || f.alt_ft.is_nan())
    };
    (c.wingman
        && second >= 12
        && second - disturbed_at > 5
        && settled(&followed[main], 0)
        && settled(&followed[2], 3))
    .then_some(main)
}

/// What the minimum conflict alert really used must show of the pair 4 NM apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Due {
    /// In conflict: one of the two has to have 5 NM. `split` when both are eligible and the point
    /// midway has less, so that one aircraft's own place alone says so.
    Alert { split: bool },
    /// In conflict: clear where the pair is, but it will be out of the area, where it has 5 NM.
    Ahead,
    /// Not in conflict: both are eligible and in a volume below 4 NM, the point midway too, and stay so.
    Clear,
    /// The model does not say.
    Unsaid,
}

/// What is due of the pair, from what the model allows each (`allowed`), what the engine found
/// eligible (`eligible`) and the minimum of each at its own place.
fn pair_due(
    c: &Case,
    pair: [&Followed; 2],
    (allowed, eligible): ([bool; 2], [bool; 2]),
    second: i64,
    disturbed_at: i64,
) -> Due {
    if allowed != [true; 2] {
        return Due::Alert { split: false };
    }
    let now = second * SECOND_NS;
    if at_an_edge(c, now) || !pair.iter().all(|f| f.level(c)) {
        return Due::Unsaid;
    }
    let widest = own_minimum(c, 0, now).max(own_minimum(c, 3, now));
    if widest >= 9260 {
        return Due::Alert {
            split: eligible == [true; 2] && minimum_between(c, now) < 9260,
        };
    }
    let quiet = second >= 25
        && [0, 3]
            .iter()
            .all(|&seg| named_reason(c, second, disturbed_at, seg).is_none());
    let sure = pair.iter().map(|f| f.r95_m).sum::<f64>() < 600.0;
    let at = |now| {
        let places = [own_minimum(c, 0, now), own_minimum(c, 3, now)];
        places[0].max(places[1]).max(minimum_between(c, now))
    };
    if !(quiet && sure && eligible == [true; 2] && at(now) <= 5556) {
        return Due::Unsaid;
    }
    // The aircraft fly east all the time: an edge is under 30 s of flight from the start or over 400 s.
    if (1..=30).any(|s| at(now + s * SECOND_NS) >= 9260) {
        Due::Ahead
    } else {
        Due::Clear
    }
}

/// Whether the pair was in conflict in the frame at `now`: an alert held open after its last
/// conflict is not.
fn conflict_with_wingman(s: &Surveillance, one: u32, now: i64) -> bool {
    oa_ca::ca_open(&s.ca).iter().any(|a| {
        let pair = (a.addr_a, a.addr_b);
        (pair == (one, WINGMAN) || pair == (WINGMAN, one)) && a.end_ns == now
    })
}

/// What is wrong with conflict alert's handling of the pair in the frame at `second`, when the
/// pair can be judged in it.
fn pair_is_wrong(
    s: &Surveillance,
    c: &Case,
    followed: &[Followed; 3],
    allowed: [bool; 3],
    (second, disturbed_at): (i64, i64),
    tally: &mut Tally,
) -> Option<&'static str> {
    let main = pair_judged(c, followed, second, disturbed_at)?;
    let pair = [&followed[main], &followed[2]];
    let eligible = pair.map(|f| s.separation.is_eligible(f.address));
    let allowed = ([allowed[main], allowed[2]], eligible);
    let due = pair_due(c, pair, allowed, second, disturbed_at);
    let conflict = conflict_with_wingman(s, followed[main].address, second * SECOND_NS);
    tally.judge(usize::from(c.fused), due, conflict)
}

/// A step of the tracker's clock drops every record, and what the model holds. A plot received
/// later counts, whatever its own time; the fusion may apply one of the last second after the step.
fn step_clock(
    s: &mut Surveillance,
    now: i64,
    held: [&mut Vec<Held>; 2],
    followed: &mut [Followed],
) {
    s.separation
        .apply(oa_track::applied::TrackChange::ClockStepped { back: true });
    let kept = now - SECOND_NS;
    for list in held {
        list.retain(|h| h.time_ns > kept);
    }
    for f in followed.iter_mut().filter(|f| f.bad <= kept) {
        f.bad = i64::MIN;
    }
}

/// Whether the frame's verdicts disagree with one another, recorded as the case's failure.
fn disagreed(s: &Surveillance, c: &Case, (seed, second): (u64, i64), tally: &mut Tally) -> bool {
    let Some(wrong) = verdicts_disagree(s, c.knobs.crowd) else {
        return false;
    };
    tally.failed.push(format!(
        "seed {seed} second {second}: {wrong} ({what_case})",
        what_case = describe(c)
    ));
    true
}

/// The counters of [`disturbances`] and the second they last moved.
fn noted(s: &Surveillance, last: (u64, i64), second: i64) -> (u64, i64) {
    let seen = disturbances(s);
    if seen == last.0 {
        last
    } else {
        (seen, second)
    }
}

fn run_case(seed: u64, tally: &mut Tally) {
    let c = case(seed);
    let bytes = site_bytes(&c.radars);
    let sites = parse_sites(&bytes).unwrap();
    let rows = rows_of(&c, &sites);
    let mut text = format!(
        "{RS2_HEADER}\n{SITES_TAG}\t{}\tsites.tsv\n",
        oa_sha256::to_hex(&oa_sha256::sha256(&bytes))
    );
    for row in &rows {
        text.push_str(&serialize_row(row));
        text.push('\n');
    }
    let side = split(&text, |_| Ok(bytes.clone())).unwrap();
    let mut frames = RadarFrames::with_capacity(&side, 4096);
    let mut s = session_of(&c, &sites);
    let room = s.separation.room();
    let mut held: Vec<Held> = Vec::new();
    let mut altitudes: Vec<Held> = Vec::new();
    let (mut next_row, mut next_plot, mut sequence) = (0, 0, 0_u64);
    let mut followed = [ADDRESS, CHANGED, WINGMAN].map(|address| Followed {
        address,
        on: None,
        since: 0,
        bad: i64::MIN,
        changed_at: 0,
        confirmed: false,
        alt_ft: f32::NAN,
        r95_m: f64::INFINITY,
    });
    let (mut disturbed_at, mut counters) = (-100_i64, 0_u64);
    for second in 1..=SECONDS {
        let now = second * SECOND_NS;
        surveillance_begin(&mut s, now).unwrap();
        if second == c.step_at {
            step_clock(&mut s, now, [&mut held, &mut altitudes], &mut followed);
        }
        for report in c.reports.iter().filter(|r| r.second == second) {
            sequence += 1;
            let applied = tracker_stats(s.trk()).applied;
            surveillance_event(&mut s, &event(report, sequence)).unwrap();
            let taken = c.fused || tracker_stats(s.trk()).applied > applied;
            let entry = |radar| Held {
                address: report.address,
                seg: report.seg,
                radar,
                time_ns: report.source_ns,
            };
            if report.alt_ft.is_some() && taken {
                altitudes.push(entry(None));
            }
            if report.keep_alive {
                continue;
            }
            if !report.good {
                for f in followed.iter_mut().filter(|f| f.address == report.address) {
                    f.bad = f.bad.max(report.source_ns);
                }
            } else if taken {
                held.push(entry(None));
            }
        }
        if c.fused {
            let end = next_row + rows[next_row..].partition_point(|r| r.receipt_ns <= now);
            surveillance_offer_radar(&mut s, &rows[next_row..end]);
            next_row = end;
        }
        while let Some(p) = c.plots.get(next_plot).filter(|p| p.receipt_ns <= now) {
            next_plot += 1;
            // Without the fusion, a plot whose altitude is not the track's is no evidence.
            let wrong = p.alt_ft.is_some_and(|a| a != c.altitude_of(p.seg));
            if wrong && !c.fused {
                continue;
            }
            let entry = |radar| Held {
                address: p.address,
                seg: p.seg,
                radar,
                time_ns: p.time_ns,
            };
            held.push(entry(Some(p.radar)));
            if c.fused && p.alt_ft.is_some() {
                altitudes.push(entry(None));
            }
        }
        frames.admit(now);
        frames.update_feeds(now);
        let mut markers = Vec::new();
        frames.last_markers(&mut markers);
        let mut feeds = frames.feeds().to_vec();
        if (c.down.0..c.down.1).contains(&second) {
            feeds[0] = crate::radar_input::SensorFeed::Lost;
        }
        surveillance_set_radar(
            &mut s,
            Some(frames.sites()),
            frames.reports(),
            &feeds,
            &markers,
            now,
        );
        frames.clear_reports();
        surveillance_finish(&mut s, None).unwrap();
        assert_eq!(s.separation.room(), room, "seed {seed}: the records grew");
        if disagreed(&s, &c, (seed, second), tally) {
            return;
        }
        (counters, disturbed_at) = noted(&s, (counters, disturbed_at), second);
        let what = describe(&c);
        let mut allowed = [false; 3];
        for (n, f) in followed.iter_mut().enumerate() {
            let since = follow(&s, &c, f, second);
            let on = f.on;
            let (radar, adsb) = on.map_or((false, false), |seg| {
                model(&c, &held, &altitudes, (f.address, seg), since, f.bad, now)
            });
            allowed[n] = radar || adsb;
            let engine = s.separation.is_eligible(f.address);
            let mode = usize::from(c.fused);
            tally.eligible(mode, engine, (radar, adsb));
            let allowed_on = on.filter(|_| radar || adsb);
            let ringed = (s.separation.is_ring(f.address), allowed_on, f.level(&c));
            let wrong = if ring_is_wrong(&c, ringed, now, &mut tally.rings[mode]) {
                Some("the 3 NM ring where the model says more")
            } else if engine && !(radar || adsb) {
                Some("less than 5 NM where the model says 5")
            } else if !engine && (radar || adsb) && second >= 25 {
                match named_reason(&c, second, disturbed_at, on.unwrap_or(0)) {
                    Some(_) => None,
                    None => Some("5 NM with no named reason"),
                }
            } else {
                None
            };
            if let Some(wrong) = wrong {
                tally.failed.push(format!(
                    "seed {seed} second {second} {:06x}: {wrong} (on {on:?} model radar {radar} adsb {adsb} {what})",
                    f.address
                ));
                return;
            }
        }
        let times = (second, disturbed_at);
        if let Some(wrong) = pair_is_wrong(&s, &c, &followed, allowed, times, tally) {
            tally.failed.push(format!(
                "seed {seed} second {second}: {wrong} (model {allowed:?} {what})"
            ));
            return;
        }
    }
}

/// The flag conflict alert gets, the data block's tag, the strip's count and the ring come from
/// one verdict (OA-CA-070, OA-DSP-140): where they disagree for a row of the last frame, what did.
/// `crowded` is a record table of one row: a track past it is marked and counted with no tag.
fn verdicts_disagree(s: &Surveillance, crowded: bool) -> Option<String> {
    let rows = crate::separation_mode::CLASSIFIED.with_borrow(Vec::clone);
    let mut tagged = 0;
    for row in &rows {
        let (tag, ring) = (
            s.separation.is_isr(row.address),
            s.separation.is_ring(row.address),
        );
        let eligible = s.separation.is_eligible(row.address);
        tagged += u32::from(tag);
        let missing = if crowded {
            tag && !(row.flagged && row.in_position)
        } else {
            tag != (row.flagged && row.in_position) || eligible == row.flagged
        };
        if missing || (ring && row.flagged) {
            return Some(format!(
                "{:06x}: flag {} tag {tag} ring {ring} eligible {eligible} in position {}",
                row.address, row.flagged, row.in_position
            ));
        }
    }
    let count = s.separation.isr_tracks();
    (tagged > count || (!crowded && tagged != count)).then(|| {
        format!(
            "{tagged} rows tagged and a count of {}",
            s.separation.isr_tracks()
        )
    })
}

// Derivation: the model is the requirement text of OA-CA-070, OA-CA-090 and OA-CA-092 read over a
// list of every report sent, and counts all the tracker could have applied. Whether a pair may have
// 3 NM is asked of each aircraft at its own position and altitude (OA-CA-008), now and where it will be.
// REQ: OA-CA-008, OA-CA-070, OA-CA-090, OA-CA-092
#[test]
fn the_engine_never_gives_less_than_five_miles_where_the_reference_model_says_five() {
    let mut tally = Tally::default();
    for seed in 1..=CASES {
        run_case(seed, &mut tally);
    }
    assert!(
        tally.failed.is_empty(),
        "{} of {CASES} cases failed\n{}",
        tally.failed.len(),
        tally.failed.join("\n")
    );
    assert!(tally.ahead > 0, "no pair was about to leave its area");
    // Both sources give less than 5 NM in both modes, so the property is not held by saying 5 NM
    // always; conflict alert was checked in both too.
    for mode in 0..2 {
        assert!(
            tally.by_radar[mode] > 100
                && tally.by_adsb[mode] > 100
                && tally.pairs[mode] > 100
                && tally.split[mode] > 100
                && tally.clear[mode] > 100
                && tally.rings[mode] > 100,
            "fused {mode}: radar {:?} adsb {:?} pairs {:?} split {:?} clear {:?} rings {:?}",
            tally.by_radar,
            tally.by_adsb,
            tally.pairs,
            tally.split,
            tally.clear,
            tally.rings
        );
    }
}

// Derivation: aircraft 1's track is held by multilateration, which is no basis, and a radar 10 NM
// away plots it every 5 s. With the plots carrying its address the fusion applies them and the
// track is eligible; with the same plots carrying none, the fusion may apply them by position, and
// they are evidence of nothing.
// REQ: OA-CA-070, OA-CA-092
#[test]
fn with_the_fusion_a_plot_with_no_address_is_no_evidence() {
    for with_address in [true, false] {
        let radar = Radar {
            at: (41.0 - 10.0 / 60.0, -87.0),
            period_ms: 5000,
            offset_ms: 5000,
            mssr: false,
        };
        let bytes = site_bytes(&[radar]);
        let sites = parse_sites(&bytes).unwrap();
        let mut s = preset_session(
            true,
            &sites,
            &preset_bytes_of(9260, &[whole_area(5556, -86.0)]),
        );
        for second in 1..=45 {
            let now = second * SECOND_NS;
            surveillance_begin(&mut s, now).unwrap();
            let report = Report {
                second,
                seg: 0,
                address: ADDRESS,
                alt_ft: Some(20_000),
                source_ns: now,
                good: true,
                keep_alive: true,
            };
            surveillance_event(&mut s, &event(&report, second.unsigned_abs())).unwrap();
            let mut frames = Vec::new();
            if second % 5 == 0 {
                let plot = Plot {
                    radar: 0,
                    seg: 0,
                    address: ADDRESS,
                    alt_ft: Some(20_000),
                    time_ns: now,
                    receipt_ns: now,
                };
                let mut row = plot_row(&sites, &plot);
                if !with_address {
                    row = without_address(&row);
                }
                frames.push(marker_row(&sites, 0, now));
                frames.push(row);
            }
            surveillance_offer_radar(&mut s, &frames);
            surveillance_set_radar(
                &mut s,
                Some(&sites),
                &[],
                &[crate::radar_input::SensorFeed::Up],
                &[],
                now,
            );
            surveillance_finish(&mut s, None).unwrap();
        }
        assert_eq!(
            s.separation.is_eligible(ADDRESS),
            with_address,
            "with the address: {with_address}"
        );
    }
}

// Derivation: a 2 s radar, so its plot counts for 4 s from its own time, and one received over a
// scan less a second after it, 1 s here, ends the run. Plots that arrive 1 s late make the aircraft
// eligible. The same plots 2 s late are still fresh when applied and are never counted; 5 s late
// they are within the 10 s the fusion takes and are applied, but each is already older than 4 s
// when it is: the age is the plot's own.
// REQ: OA-CA-092, OA-TRK-088
#[test]
fn a_late_plot_is_as_old_as_its_own_time_and_not_as_when_it_was_applied() {
    for (late_s, eligible) in [(5, false), (2, false), (1, true)] {
        let radar = Radar {
            at: (41.0 - 10.0 / 60.0, -87.0),
            period_ms: 2000,
            offset_ms: 2000,
            mssr: false,
        };
        let sites = parse_sites(&site_bytes(&[radar])).unwrap();
        let mut s = preset_session(
            true,
            &sites,
            &preset_bytes_of(9260, &[whole_area(5556, -86.0)]),
        );
        let (mut ever, mut own_time, mut reports) = (false, true, 0);
        for second in 1..=60 {
            let now = second * SECOND_NS;
            surveillance_begin(&mut s, now).unwrap();
            let report = Report {
                second,
                seg: 0,
                address: ADDRESS,
                alt_ft: Some(20_000),
                source_ns: now,
                good: true,
                keep_alive: true,
            };
            // One report a scan, so that the track's history reaches back to a late plot.
            if second % 2 == 1 {
                surveillance_event(&mut s, &event(&report, second.unsigned_abs())).unwrap();
                reports += 1;
            }
            let mut rows = Vec::new();
            if second % 2 == 0 {
                rows.push(marker_row(&sites, 0, now));
            }
            let taken = second - late_s;
            if taken > 0 && taken % 2 == 0 {
                rows.push(plot_row(
                    &sites,
                    &Plot {
                        radar: 0,
                        seg: 0,
                        address: ADDRESS,
                        alt_ft: Some(20_000),
                        time_ns: taken * SECOND_NS,
                        receipt_ns: now,
                    },
                ));
            }
            surveillance_offer_radar(&mut s, &rows);
            surveillance_set_radar(
                &mut s,
                Some(&sites),
                &[],
                &[crate::radar_input::SensorFeed::Up],
                &[],
                now,
            );
            surveillance_finish(&mut s, None).unwrap();
            ever |= s.separation.is_eligible(ADDRESS);
            for &(_, _, at) in &s.separation.snapshot() {
                own_time &= at % (2 * SECOND_NS) == 0 && now - at >= late_s * SECOND_NS;
            }
        }
        assert_eq!(ever, eligible, "{late_s} s late");
        assert!(
            own_time,
            "{late_s} s late: a record holds a plot's own time"
        );
        // The tracker took the plots as well as the reports: it is their age that tells.
        let applied = tracker_stats(s.trk()).applied;
        assert!(
            applied > reports + 20,
            "{late_s} s late: {applied} {reports}"
        );
    }
}

/// `row` with the aircraft address taken out of its report.
fn without_address(row: &RadarRow) -> RadarRow {
    let (block, _) = oa_asterix::decode_block(&row.block).unwrap();
    let Block::Cat048(mut records) = block else {
        panic!("a CAT048 row");
    };
    for record in &mut records {
        record.address = None;
    }
    RadarRow {
        block: encode_block(&Block::Cat048(records)).unwrap(),
        ..row.clone()
    }
}

/// One frame of `second` of a session with no plot: the aircraft reports from trajectory `seg`.
fn report_only_frame(s: &mut Surveillance, sites: &RadarSites, second: i64, seg: usize) {
    let now = second * SECOND_NS;
    surveillance_begin(s, now).unwrap();
    let report = Report {
        second,
        seg,
        address: ADDRESS,
        alt_ft: Some(20_000),
        source_ns: now,
        good: true,
        keep_alive: false,
    };
    surveillance_event(s, &event(&report, second.unsigned_abs())).unwrap();
    surveillance_offer_radar(s, &[]);
    surveillance_set_radar(
        s,
        Some(sites),
        &[],
        &[crate::radar_input::SensorFeed::Up],
        &[],
        now,
    );
    surveillance_finish(s, None).unwrap();
}

/// A session on the area preset with ADS-B validated, and one radar in its table.
fn validated_session(fused: bool) -> (Surveillance, RadarSites) {
    let radar = Radar {
        at: (41.0 - 10.0 / 60.0, -87.0),
        period_ms: 5000,
        offset_ms: 5000,
        mssr: false,
    };
    let sites = parse_sites(&site_bytes(&[radar])).unwrap();
    let mut s = preset_session(
        fused,
        &sites,
        &preset_bytes_of(9260, &[whole_area(5556, -86.0)]),
    );
    s.separation.set_settings(SeparationSettings {
        basis: Basis::Radar,
        adsb_validated: true,
        feed_labels_non_direct: true,
    });
    (s, sites)
}

// Derivation: an aircraft reports good direct ADS-B every second, so it is eligible by second 12.
// From second 20 its reports come from 12 NM north, still in the area, without a gap, until the
// filter gives the track up and starts again there. The run of good reports was never broken, so
// only the restart can end it: from that frame the track is at 5 NM, and eligible again once five
// reports of the new filter have been taken.
// REQ: OA-CA-070, OA-CA-092
#[test]
fn a_filter_restart_ends_the_run_with_the_fusion_and_without() {
    for fused in [false, true] {
        let (mut s, sites) = validated_session(fused);
        for second in 1..20 {
            report_only_frame(&mut s, &sites, second, 0);
        }
        assert!(s.separation.is_eligible(ADDRESS), "fused {fused}");
        let restarts = |s: &Surveillance| {
            let t = tracker_stats(s.trk());
            t.resyncs + t.refiltered + t.started
        };
        let before = restarts(&s);
        let restarted = (20..80)
            .find(|&second| {
                report_only_frame(&mut s, &sites, second, 1);
                restarts(&s) > before
            })
            .unwrap_or_else(|| panic!("fused {fused}: the filter never restarted"));
        assert!(!s.separation.is_eligible(ADDRESS), "fused {fused}");
        let again = (restarted + 1..restarted + 20)
            .find(|&second| {
                report_only_frame(&mut s, &sites, second, 1);
                s.separation.is_eligible(ADDRESS)
            })
            .unwrap_or_else(|| panic!("fused {fused}: never eligible again"));
        assert!(again - restarted >= 4, "fused {fused}: {restarted} {again}");
    }
}

// Derivation: the one aircraft and its one feed are all the tracker holds, so a report further
// ahead of its clock than the step limit is taken at once as a step of the clock. The records go
// with it: the aircraft is at 5 NM at that frame and needs five reports again.
// REQ: OA-CA-070, OA-CA-092
#[test]
fn a_clock_step_the_tracker_takes_drops_the_record() {
    let (mut s, sites) = validated_session(false);
    for second in 1..=12 {
        report_only_frame(&mut s, &sites, second, 0);
    }
    assert!(s.separation.is_eligible(ADDRESS));
    assert_eq!(tracker_stats(s.trk()).time_steps, 0);
    let limit = oa_track::tracker_config(s.trk()).clock_step_limit_ns / SECOND_NS;
    let after = 12 + limit + 5;
    report_only_frame(&mut s, &sites, after, 0);
    assert_eq!(tracker_stats(s.trk()).time_steps, 1);
    assert!(!s.separation.is_eligible(ADDRESS));
    let again = (after + 1..after + 20).find(|&second| {
        report_only_frame(&mut s, &sites, second, 0);
        s.separation.is_eligible(ADDRESS)
    });
    assert!(again.is_some_and(|second| second >= after + 4), "{again:?}");
}

// The record table at the session's real size. Other addresses fill every record, so an aircraft
// reporting well has none: it stays at 5 NM and the table does not grow. When those addresses
// stop and their records are given up, it becomes eligible.
// REQ: OA-CA-070, OA-CA-092
#[test]
fn an_aircraft_the_full_record_table_has_no_room_for_stays_at_five_miles() {
    let (mut s, sites) = validated_session(false);
    let room = s.separation.room();
    let fill = |s: &mut Surveillance, second: i64| {
        for k in 0..DEFAULT_SURVEILLANCE_PROFILE.max_tracks {
            s.separation.apply(oa_track::applied::TrackChange::Applied(
                oa_track::applied::AppliedReport {
                    key: 0x0080_0000 + u32::try_from(k).unwrap(),
                    source: oa_track::applied::AppliedSource::Adsb(ReportKind::Direct.sensor()),
                    at_ns: second * SECOND_NS,
                    lat_e7: 410_000_000,
                    lon_e7: -870_000_000,
                    low_quality: false,
                    altitude: oa_track::applied::ReportedAltitude::feet(5_000),
                },
            ));
        }
    };
    for second in 1..=20 {
        fill(&mut s, second);
        report_only_frame(&mut s, &sites, second, 0);
        assert!(!s.separation.is_eligible(ADDRESS), "{second}");
        // The track has a row from its first few reports on.
        assert!(second < 5 || s.separation.is_isr(ADDRESS), "{second}");
    }
    assert_eq!(s.separation.room(), room);
    let eligible = (21..200).find(|&second| {
        report_only_frame(&mut s, &sites, second, 0);
        s.separation.is_eligible(ADDRESS)
    });
    assert!(eligible.is_some(), "the records are given up");
    assert_eq!(s.separation.room(), room);
}
