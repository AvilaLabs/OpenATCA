//! The fit, the fusion run and the scorer on a world written for these tests: one radar and six
//! straight flights, some with ADS-B and one only in the STARS track points. No real row is used.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_ppb::header::{Header, Sensor};
use oa_ppb::plane::PlaneMap;
use oa_ppb::reader::{
    AdsReport, Capture, PlaneSample, PpbPlot, ReadCounts, StarsRef, ACP_COUNTS, NM_M,
};
use oa_ppb::run::run;
use oa_ppb::score::{render, score, DEFAULT_SCORE};
use oa_ppb::sites::{fit_scan, fit_sites};
use oa_track::radar::{polar_of, polar_to_geodetic, radar_geom, RadarPlot, NONE_ALT, NONE_CODE};
use std::collections::BTreeMap;

const NS: i64 = 1_000_000_000;
const REF: (f64, f64) = (35.0, -84.0);
const T0: i64 = 1_712_950_000 * NS;

/// The synthetic plane: north is the plane's y, east its x, one minute of arc a nautical mile.
fn to_geo(x_nm: f64, y_nm: f64) -> (f64, f64) {
    (
        REF.0 + y_nm / 60.0,
        REF.1 + x_nm / 60.0 / REF.0.to_radians().cos(),
    )
}

struct Flight {
    x0: f64,
    y0: f64,
    vx: f64,
    vy: f64,
    alt_ft: i32,
    code: u16,
    icao: Option<u32>,
    track_no: u32,
}

fn at(f: &Flight, t_s: f64) -> (f64, f64) {
    (f.x0 + f.vx * t_s / NM_M, f.y0 + f.vy * t_s / NM_M)
}

const FLIGHTS: [Flight; 6] = [
    Flight {
        x0: -40.0,
        y0: 30.0,
        vx: 150.0,
        vy: 0.0,
        alt_ft: 20_000,
        code: 0o4321,
        icao: Some(0xa00001),
        track_no: 1,
    },
    Flight {
        x0: 40.0,
        y0: -30.0,
        vx: -150.0,
        vy: 0.0,
        alt_ft: 25_000,
        code: 0o4322,
        icao: Some(0xa00002),
        track_no: 2,
    },
    Flight {
        x0: 25.0,
        y0: 45.0,
        vx: 0.0,
        vy: -150.0,
        alt_ft: 30_000,
        code: 0o4323,
        icao: Some(0xa00003),
        track_no: 3,
    },
    Flight {
        x0: -25.0,
        y0: -45.0,
        vx: 0.0,
        vy: 150.0,
        alt_ft: 35_000,
        code: 0o4324,
        icao: Some(0xa00004),
        track_no: 4,
    },
    // Radar only: no ADS-B, found in the STARS track points.
    Flight {
        x0: -45.0,
        y0: -20.0,
        vx: 150.0,
        vy: 30.0,
        alt_ft: 15_000,
        code: 0o2200,
        icao: None,
        track_no: 5,
    },
    Flight {
        x0: 45.0,
        y0: 15.0,
        vx: -150.0,
        vy: -30.0,
        alt_ft: 12_000,
        code: 0o2201,
        icao: None,
        track_no: 6,
    },
];

fn world() -> (Capture, f64) {
    let header = Header {
        sensors: vec![
            Sensor {
                name: "RAD".to_owned(),
                x_nm: 0.0,
                y_nm: 0.0,
            },
            Sensor {
                name: "ADS".to_owned(),
                x_nm: 0.0,
                y_nm: 0.0,
            },
        ],
        ref_lat_deg: REF.0,
        ref_lon_deg: REF.1,
    };
    let mut plane = Vec::new();
    for i in 0..30 {
        for j in 0..30 {
            let (x, y) = (f64::from(i) * 8.0 - 116.0, f64::from(j) * 8.0 - 116.0);
            let (la, lo) = to_geo(x, y);
            plane.push(PlaneSample {
                x_nm: x,
                y_nm: y,
                lat_deg: la,
                lon_deg: lo,
            });
        }
    }
    let site = oa_track::radar::RadarSite {
        lat_deg: REF.0,
        lon_deg: REF.1,
        height_m: 30.0,
        sigma_range_m: 70.0,
        sigma_az_deg: 0.08,
        range_quantum_m: 0.0,
        alt_quantum_ft: 100,
        period_ns: 12 * NS,
        epoch_ns: 0,
        sensor: 1,
    };
    let g = radar_geom(&site);
    let (period, epoch) = (12.0, 3.25);
    let mut cap = Capture {
        header,
        plots: Vec::new(),
        ads: Vec::new(),
        refs: Vec::new(),
        pending_refs: Vec::new(),
        callsigns: BTreeMap::new(),
        flights: BTreeMap::new(),
        plane,
        counts: ReadCounts::default(),
        ads_sites: vec![1],
    };
    let span = 900.0;
    for f in &FLIGHTS {
        let mut k = 0;
        loop {
            let base = epoch + f64::from(k) * period;
            k += 1;
            if base > span {
                break;
            }
            let h = f64::from(f.alt_ft) * 0.3048;
            let pol = |t: f64| {
                let (x, y) = at(f, t);
                let (la, lo) = to_geo(x, y);
                polar_of(&g, la, lo, h)
            };
            let (_, az0) = pol(base);
            let mut t = base + az0 / 360.0 * period;
            for _ in 0..2 {
                let (_, az) = pol(t);
                t = base + az / 360.0 * period;
            }
            let (rho, az) = pol(t);
            if !(10_000.0..=150_000.0).contains(&rho) {
                continue;
            }
            let (x, y) = at(f, t);
            cap.plots.push(PpbPlot {
                time_ns: T0 + (t * 1e9) as i64,
                range_nm: rho / NM_M,
                x_nm: x as f32,
                y_nm: y as f32,
                acp: ((az / 360.0 * ACP_COUNTS).round() as u16) % 4096,
                site: 0,
                report: 0,
                mode_a: f.code,
                alt_ft: f.alt_ft,
            });
        }
        let mut s = 0.0;
        while s <= span {
            let (x, y) = at(f, s);
            let (la, lo) = to_geo(x, y);
            let time_ns = T0 + (s * 1e9) as i64;
            if let Some(icao) = f.icao {
                cap.ads.push(AdsReport {
                    time_ns,
                    icao,
                    lat_deg: la,
                    lon_deg: lo,
                    alt_ft: f.alt_ft,
                    mode_a: f.code,
                });
            }
            if s % 2.0 == 0.0 && f.icao.is_none() {
                cap.refs.push(StarsRef {
                    time_ns,
                    lat_deg: la,
                    lon_deg: lo,
                    track_no: f.track_no,
                    has_icao: false,
                    code: f.code,
                    alt_ft: f.alt_ft,
                });
            }
            s += 1.0;
        }
    }
    cap.plots.sort_by_key(|p| p.time_ns);
    (cap, epoch)
}

// REQ: OA-PPB-007
#[test]
fn the_scan_period_and_epoch_are_recovered_from_times_and_azimuths() {
    let (period, epoch) = (4.622, 1.7);
    let mut v = Vec::new();
    for k in 0..4000 {
        for a in [10.0, 100.0, 200.0, 350.0] {
            v.push((epoch + f64::from(k) * period + a / 360.0 * period, a));
        }
    }
    let (p, e, r) = fit_scan(&v).unwrap();
    assert!((p - period).abs() < 2e-4, "{p}");
    assert!(r > 0.999);
    let dphase = ((e - epoch) / period).rem_euclid(1.0);
    let dphase = dphase.min(1.0 - dphase) * period;
    assert!(dphase < 0.02, "{dphase}");
    assert!(fit_scan(&[]).is_none());
}

// REQ: OA-PPB-007
#[test]
fn the_plane_map_is_fitted_to_the_files_own_pairs() {
    let (cap, _) = world();
    let map = PlaneMap::fit(REF.0, REF.1, &cap.plane).unwrap();
    assert!(map.resid_m[2] < 1.0, "{:?}", map.resid_m);
    for (x, y) in [(0.0, 0.0), (53.8, 66.5), (-90.0, 20.0)] {
        let (la, lo) = map.to_geodetic(x, y);
        let (ta, to) = to_geo(x, y);
        assert!((la - ta).abs() * 111_120.0 < 1.0);
        assert!((lo - to).abs() * 111_120.0 < 1.0);
    }
    assert!(PlaneMap::fit(REF.0, REF.1, &cap.plane[..199]).is_none());
}

// REQ: OA-PPB-009
#[test]
fn a_radar_run_without_ads_b_tracks_every_flight_once() {
    let (cap, epoch) = world();
    let map = PlaneMap::fit(REF.0, REF.1, &cap.plane).unwrap();
    let fits = fit_sites(&cap, &map);
    assert_eq!(fits.len(), 1);
    let f = &fits[0];
    assert!((f.period_s - 12.0).abs() < 0.01, "{}", f.period_s);
    assert!(f.coherence > 0.99);
    assert!((f.site.lat_deg - REF.0).abs() < 1e-4);
    let _ = epoch;
    let res = run(&cap, &fits, false, false).unwrap();
    assert_eq!(res.adsb_offered, 0);
    assert_eq!(res.radar_plots_offered as usize, cap.plots.len());
    let rep = score(&cap, &map, &fits, &res, &DEFAULT_SCORE);
    let text = render(&rep, &DEFAULT_SCORE, "synthetic");
    assert_eq!(rep.aircraft, 4, "{text}");
    assert_eq!(rep.aircraft_visible, 4, "{text}");
    assert_eq!(rep.never_tracked, 0, "{text}");
    assert_eq!(rep.duplicate_sum, 0, "{text}");
    assert_eq!(rep.swaps_near + rep.swaps_far, 0, "{text}");
    assert_eq!(rep.false_tracks, 0, "{text}");
    assert!(rep.error_m.n > 100, "{text}");
    assert!(rep.error_m.p95 < 400.0, "{text}");
    // Both radar-only flights are in the STARS points and are tracked.
    assert_eq!(rep.ref_aircraft, 2, "{text}");
    assert_eq!(rep.ref_aircraft_tracked, 2, "{text}");
    assert_eq!(rep.tracks_radar_only, 2, "{text}");
    assert_eq!(rep.tracks_claiming, 4, "{text}");
    assert!(rep.error_by_radar[0].1.n > 100, "{text}");
    assert_eq!(rep.error_unattributed, 0, "{text}");
    assert!(rep.esassp.contains("ESASSP"), "{text}");
    // R20 against the ADS-B truth is the library's count; against STARS too it can only fall.
    let r = &rep.r20_ads;
    assert_eq!(
        [r.near_9nm, r.near_7nm, r.away, r.short],
        rep.r20_library,
        "{text}"
    );
    assert!(rep.r20_stars.near_9nm <= r.near_9nm, "{text}");
    // The two radar-only flights are STARS aircraft, each with one track of ours.
    assert_eq!(rep.stars_dups.aircraft, 2, "{text}");
    assert_eq!(rep.stars_dups.extra_tracks, 0, "{text}");
    assert_eq!(rep.wander_keys, 0, "{text}");
    let card = oa_ppb::card::block("synthetic", &rep);
    assert!(card.contains("wandering keys\t0\n"), "{card}");
    assert!(text.contains("R20 against ADS-B truth only"), "{text}");
}

// The session engine builds its fusion from the session's profile and settings and tracks the same
// flights; the sites it is given carry the profile's errors and nothing else of them changes.
// REQ: OA-PPB-009
#[test]
fn the_session_engine_tracks_the_same_world_with_the_sessions_profile() {
    use oa_ppb::run::{run_engine, session_fusion, Engine};
    use oa_regional_session::radar_fusion::{session_site, SIGMA_AZ_DEG, SIGMA_RANGE_M};
    use oa_regional_session::radar_input::CAT048_RANGE_QUANTUM_M;
    let (cap, _) = world();
    let map = PlaneMap::fit(REF.0, REF.1, &cap.plane).unwrap();
    let fits = fit_sites(&cap, &map);
    let site = session_site(&fits[0].site);
    assert_eq!(
        (site.sigma_range_m, site.sigma_az_deg),
        (SIGMA_RANGE_M, SIGMA_AZ_DEG)
    );
    assert_eq!(site.range_quantum_m, CAT048_RANGE_QUANTUM_M);
    assert_eq!(
        (site.lat_deg, site.lon_deg, site.period_ns, site.sensor),
        (
            fits[0].site.lat_deg,
            fits[0].site.lon_deg,
            fits[0].site.period_ns,
            fits[0].site.sensor
        )
    );
    assert!(session_fusion(&[fits[0].site]).is_ok());
    let offline = run_engine(&cap, &fits, false, false, Engine::Offline).unwrap();
    let session = run_engine(&cap, &fits, false, false, Engine::Session).unwrap();
    assert_eq!(session.radar_plots_offered, offline.radar_plots_offered);
    let rep = score(&cap, &map, &fits, &session, &DEFAULT_SCORE);
    let text = render(&rep, &DEFAULT_SCORE, "synthetic");
    assert_eq!(rep.aircraft_visible, 4, "{text}");
    assert_eq!(rep.never_tracked, 0, "{text}");
    assert_eq!(rep.duplicate_sum, 0, "{text}");
    assert_eq!(rep.swaps_near + rep.swaps_far, 0, "{text}");
    assert_eq!(rep.wander_keys, 0, "{text}");
}

// REQ: OA-PPB-009
#[test]
fn the_same_world_with_ads_b_is_keyed_by_address_and_scored_alike() {
    let (cap, _) = world();
    let map = PlaneMap::fit(REF.0, REF.1, &cap.plane).unwrap();
    let fits = fit_sites(&cap, &map);
    let res = run(&cap, &fits, false, true).unwrap();
    assert!(res.adsb_offered > 3000);
    let rep = score(&cap, &map, &fits, &res, &DEFAULT_SCORE);
    let text = render(&rep, &DEFAULT_SCORE, "synthetic with ADS-B");
    assert_eq!(rep.never_tracked, 0, "{text}");
    assert_eq!(rep.duplicate_sum, 0, "{text}");
    assert_eq!(rep.swaps_near + rep.swaps_far, 0, "{text}");
    assert!(rep.error_m.p95 < 200.0, "{text}");
    assert!(res.out.addr.contains(&0xa00001));
    let _ = (NONE_ALT, NONE_CODE);
}

// REQ: OA-PPB-012
#[test]
fn the_fused_tracks_of_both_runs_hold_the_flights_for_the_incident_replay() {
    use oa_ppb::incident::{analyse, Params};
    use oa_ppb::truth::Truth;
    let (cap, _) = world();
    let map = PlaneMap::fit(REF.0, REF.1, &cap.plane).unwrap();
    let fits = fit_sites(&cap, &map);
    let truth = Truth::new(&cap.ads, &cap.callsigns, &cap.flights);
    let params = Params {
        h_m: 5556.0,
        v_ft: 1000.0,
        event_ns: T0 + 450 * NS,
        window_ns: 120 * NS,
        pair: Some((0xa00001, 0xa00002)),
        subject: None,
        event_pos: None,
    };
    for (with_ads, own) in [(false, false), (true, true)] {
        let res = run(&cap, &fits, false, with_ads).unwrap();
        let a = analyse(&res.out, &truth, &params).unwrap();
        // The two flights are 60 NM apart at the event: held, never alerted.
        assert!(a.held.seconds >= 200, "{:?}", a.held);
        assert!(a.held.both >= a.held.seconds * 9 / 10, "{:?}", a.held);
        assert_eq!(a.held.at_event, Some((true, true)), "{:?}", a.held);
        assert_eq!(a.held.own_a > 0, own, "{:?}", a.held);
        assert!(a.pair_alerts.is_empty());
        assert_eq!((a.work_short, a.log_overflow), (0, 0));
        assert!(a.tracks_max >= 4, "{}", a.tracks_max);
    }
}

/// The plots of the world's radar as a second radar 20 NM north of it sees the same aircraft at
/// the same instants, from the tenth scan on (the tracks are the first radar's by then), each
/// `north_m` north of where the aircraft is.
fn second_radar(
    first: &[RadarPlot],
    (from, to): (&oa_track::radar::RadarSite, &oa_track::radar::RadarSite),
    north_m: f64,
) -> Vec<RadarPlot> {
    let (g, h) = (radar_geom(from), radar_geom(to));
    first
        .iter()
        .filter(|p| p.time_ns > T0 + 120 * NS && p.alt_ft != NONE_ALT)
        .map(|p| {
            let alt_m = f64::from(p.alt_ft) * 0.3048;
            let geo = polar_to_geodetic(&g, p.range_m, p.az_deg, alt_m).unwrap();
            let lat = geo.lat_deg + (north_m / 6_371_000.0).to_degrees();
            let (range_m, az_deg) = polar_of(&h, lat, geo.lon_deg, alt_m);
            RadarPlot {
                range_m,
                az_deg,
                ..*p
            }
        })
        .collect()
}

// With pairs planted the detector's calibrations are those the plots as recorded teach, second by
// second. Here the radar's plots are given twice more, turned 25 and 50 degrees about it at the
// instants its beam is there, so that 18 aircraft teach the two radars' calibration; then every
// plot of the second radar is moved 500 m. A run left to itself learns from the moved plots and
// raises the flag about half as often (17 times against 31).
// REQ: OA-TRK-481
#[test]
fn a_run_with_moved_plots_is_judged_on_the_calibrations_the_recording_teaches() {
    use oa_ppb::run::{run_plots_with, site_plots, Engine, Tweaks};
    let (cap, _) = world();
    let map = PlaneMap::fit(REF.0, REF.1, &cap.plane).unwrap();
    let mut fits = fit_sites(&cap, &map);
    let mut north = fits[0].clone();
    north.site.lat_deg += 1.0 / 3.0;
    north.site.sensor = 2;
    fits.push(north);
    let own = site_plots(&cap, &fits, false).swap_remove(0);
    let mut first = own.clone();
    for turn in [25.0, 50.0] {
        first.extend(own.iter().map(|p| RadarPlot {
            az_deg: (p.az_deg + turn) % 360.0,
            time_ns: p.time_ns + (turn / 360.0 * 12.0 * 1e9) as i64,
            ..*p
        }));
    }
    first.sort_by_key(|p| p.time_ns);
    let sites = (&fits[0].site, &fits[1].site);
    let recorded = vec![first.clone(), second_radar(&first, sites, 0.0)];
    let moved = vec![first.clone(), second_radar(&first, sites, 500.0)];
    let go = |plots: &[Vec<RadarPlot>], cal_from: Option<&[Vec<RadarPlot>]>| {
        let how = (false, Engine::Session);
        run_plots_with(&cap, &fits, (plots, cal_from), how, &Tweaks::default()).unwrap()
    };
    let as_recorded = go(&recorded, None);
    assert_eq!(as_recorded.split.cal.pairs_in_use, 1);
    assert_eq!(as_recorded.split.onsets, 0);
    let left_alone = go(&moved, None);
    assert_ne!(left_alone.cals, as_recorded.cals);
    let judged = go(&moved, Some(recorded.as_slice()));
    assert_eq!(judged.cals, as_recorded.cals);
    assert_eq!(judged.split.cal, as_recorded.split.cal);
    let raised = (judged.split.onsets, left_alone.split.onsets);
    assert!(raised.0 > raised.1 && raised.1 > 0, "{raised:?}");
    // The moved plots went through the run itself: what it tracked is the run left alone's.
    assert_eq!(judged.radar_plots_offered, left_alone.radar_plots_offered);
}
