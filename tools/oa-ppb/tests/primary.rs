//! `ppb-run primary` on a world written for this test: one radar, aircraft with a code and ADS-B
//! whose every third plot is a primary return only, and one aircraft with no transponder. No real
//! row is used.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_ppb::header::{Header, Sensor};
use oa_ppb::plane::PlaneMap;
use oa_ppb::primary::{measure, render};
use oa_ppb::reader::{AdsReport, Capture, PlaneSample, PpbPlot, ReadCounts, ACP_COUNTS, NM_M};
use oa_ppb::sites::fit_sites;
use oa_track::radar::{polar_of, radar_geom, RadarSite, NONE_ALT, NONE_CODE};
use std::collections::BTreeMap;

const NS: i64 = 1_000_000_000;
const REF: (f64, f64) = (35.0, -84.0);
const T0: i64 = 1_712_950_000 * NS;
const PERIOD_S: f64 = 12.0;
const SCANS: u32 = 75;

/// The synthetic plane: north is the plane's y, east its x, one minute of arc a nautical mile.
fn to_geo(x_nm: f64, y_nm: f64) -> (f64, f64) {
    (
        REF.0 + y_nm / 60.0,
        REF.1 + x_nm / 60.0 / REF.0.to_radians().cos(),
    )
}

/// Start in nautical miles, velocity in m/s, and the address of one with a transponder.
type Flight = (f64, f64, f64, f64, Option<u32>);

const FLIGHTS: [Flight; 4] = [
    (-30.0, 30.0, 70.0, 0.0, Some(0xa00001)),
    (30.0, -30.0, -70.0, 0.0, Some(0xa00002)),
    (25.0, 30.0, 0.0, -70.0, Some(0xa00003)),
    (-25.0, -20.0, 60.0, 40.0, None),
];

fn world() -> Capture {
    let sensor = |name: &str| Sensor {
        name: name.to_owned(),
        x_nm: 0.0,
        y_nm: 0.0,
    };
    let header = Header {
        sensors: vec![sensor("RAD"), sensor("ADS")],
        ref_lat_deg: REF.0,
        ref_lon_deg: REF.1,
    };
    let mut plane = Vec::new();
    for i in 0..30 {
        for j in 0..30 {
            let (x, y) = (f64::from(i) * 8.0 - 116.0, f64::from(j) * 8.0 - 116.0);
            let (lat_deg, lon_deg) = to_geo(x, y);
            plane.push(PlaneSample {
                x_nm: x,
                y_nm: y,
                lat_deg,
                lon_deg,
            });
        }
    }
    let g = radar_geom(&RadarSite {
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
    });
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
    for (n, &(x0, y0, vx, vy, icao)) in FLIGHTS.iter().enumerate() {
        let at = |t: f64| (x0 + vx * t / NM_M, y0 + vy * t / NM_M);
        let polar = |t: f64| {
            let (x, y) = at(t);
            let (lat, lon) = to_geo(x, y);
            polar_of(&g, lat, lon, 3000.0)
        };
        for k in 0..SCANS {
            let base = f64::from(k) * PERIOD_S;
            let mut t = base;
            for _ in 0..3 {
                t = base + polar(t).1 / 360.0 * PERIOD_S;
            }
            let (rho, az) = polar(t);
            let (x, y) = at(t);
            let beacon = icao.is_some() && k % 3 != 2;
            cap.plots.push(PpbPlot {
                time_ns: T0 + (t * 1e9) as i64,
                range_nm: rho / NM_M,
                x_nm: x as f32,
                y_nm: y as f32,
                acp: ((az / 360.0 * ACP_COUNTS).round() as u16) % 4096,
                site: 0,
                report: if beacon { 0 } else { 1 },
                mode_a: if beacon { 0o1000 + n as u16 } else { NONE_CODE },
                alt_ft: if beacon { 9800 } else { NONE_ALT },
            });
        }
        let Some(icao) = icao else { continue };
        for s in 0..900 {
            let (x, y) = at(f64::from(s));
            let (lat_deg, lon_deg) = to_geo(x, y);
            cap.ads.push(AdsReport {
                time_ns: T0 + i64::from(s) * NS,
                icao,
                lat_deg,
                lon_deg,
                alt_ft: 9800,
                mode_a: 0o1000 + n as u16,
            });
        }
    }
    cap.plots.sort_by_key(|p| p.time_ns);
    cap
}

// REQ: OA-TRK-492
#[test]
fn an_aircraft_with_no_transponder_begins_and_no_plot_of_a_tracked_one_is_offered() {
    let cap = world();
    let map = PlaneMap::fit(REF.0, REF.1, &cap.plane).unwrap();
    let fits = fit_sites(&cap, &map);
    let r = measure(&cap, &fits, Some(1)).unwrap();
    assert_eq!(r.left_out, 0);
    let all = &r.radars[0];
    // Every plot of the aircraft with no transponder, and none of the others' primary returns.
    assert_eq!(all.offered, u64::from(SCANS), "{}", render(&r));
    assert_eq!((all.begun, all.held_drift, all.shed_paths), (1, 0, 0));
    assert!(all.shown > 0.9 && all.shown < 1.1, "{}", all.shown);
    // Silenced, the three with a transponder are tracked from their primary returns.
    let s = r.silenced.clone().unwrap();
    assert_eq!((s.aircraft, s.tracked), (3, 3), "{}", render(&r));
    assert!(s.in_track * 10 > s.plots * 8, "{s:?}");
    assert!(
        (80.0..90.0).contains(&s.median_delay_s),
        "{}",
        s.median_delay_s
    );
}
