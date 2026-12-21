//! The multilateration input of the session (OA-TRK-470, OA-TRK-473, OA-TRK-475): the CAT020 and
//! CAT019 bytes the simulator writes for a WAM system, read by the one decoder, become position
//! events of the multilateration kind, and a session that has no other source tracks its aircraft
//! from them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::input::{EventKind, SourceKind};
use crate::surveillance::{
    surveillance_adsb_kinds, surveillance_begin, surveillance_event, surveillance_finish,
    surveillance_new, SurveillanceConfig,
};
use crate::wam_input::WamInput;
use oa_adsb::{reports_push, Reports, ROW_EMPTY};
use oa_asterix::{decode_stream, encode_block, Block};
use oa_sensorsim::geom::offset_geodesic_deg;
use oa_sensorsim::wam::{simulate_wam, to_wam_stream, WamSite};
use oa_track::cat048::SessionWindow;
use oa_track::source_contract::{ReportKind, SourceFeed};
use oa_track::wam::{WamSystem, WamSystems, WAM_SENSOR};
use oa_truth::{build_truth, DEFAULT_CONFIG};

const S: i64 = 1_000_000_000;
/// The start of the simulation, on a whole second of a day.
const T0: i64 = 1_800_000_000 * S;
const RLAT: f64 = 41.0;
const RLON: f64 = -87.0;
const ADDRESSES: [u32; 3] = [0xA0_0001, 0xA0_0002, 0xA0_0003];
const DURATION_S: i64 = 60;

fn site() -> WamSite {
    WamSite {
        lat_deg: RLAT,
        lon_deg: RLON,
        height_m: 200.0,
        coverage_range_m: 100_000.0,
        update_period_s: 1.0,
        status_period_s: 4.0,
        epoch_ns: T0,
        sigma_m: 20.0,
        pd: 1.0,
        pd_mode_a: 1.0,
        pd_alt: 1.0,
        sac: 7,
        sic: 3,
    }
}

fn systems() -> WamSystems {
    WamSystems::new(&[WamSystem {
        sac: 7,
        sic: 3,
        sigma_m: 20.0,
        status_period_ns: 4 * S,
    }])
    .unwrap()
}

/// Three aircraft flying east a few tens of kilometres from the system, a mile or more apart.
fn truth() -> oa_truth::Truth {
    let mut r = Reports::default();
    for (k, addr) in ADDRESSES.iter().enumerate() {
        let d = 20_000.0 + 10_000.0 * k as f64;
        let p0 = offset_geodesic_deg(RLAT, RLON, 0.0, d).unwrap();
        let mut t = 0.0;
        while t <= DURATION_S as f64 + 1.0 {
            let (lat, lon) = offset_geodesic_deg(p0.0, p0.1, 100.0 * t, 0.0).unwrap();
            let mut row = ROW_EMPTY;
            row.icao = *addr;
            row.time_ns = T0 + (t * 1e9).round() as i64;
            row.lat_e7 = (lat * 1e7).round() as i32;
            row.lon_e7 = (lon * 1e7).round() as i32;
            row.baro_alt_ft = 20_000 + 2_000 * k as i32;
            row.nic = 8;
            row.nac_p = 10;
            row.sil = 3;
            row.version = 2;
            reports_push(&mut r, &row);
            t += 2.0;
        }
    }
    build_truth(&r, &DEFAULT_CONFIG).unwrap().0
}

/// The simulator's stream as one block a record, each with the time its record states as its
/// receipt.
fn blocks(site: &WamSite) -> Vec<(Vec<u8>, i64)> {
    let (reports, _) = simulate_wam(&truth(), site, 9, T0, T0 + DURATION_S * S).unwrap();
    let stream = to_wam_stream(&reports, site, (T0, T0 + DURATION_S * S)).unwrap();
    let win = SessionWindow::new(T0 + 30 * S, 3600 * S).unwrap();
    let mut out = Vec::new();
    for b in decode_stream(&stream).unwrap() {
        match b {
            Block::Cat020(rs) => {
                for mut r in rs {
                    // The simulator marks its reports simulated (I020/020 SIM), which the source
                    // refuses: they are offered without the mark, as a system's own.
                    r.descriptor.as_mut().unwrap().ext.clear();
                    let at = win.resolve(r.time_of_day.unwrap()).unwrap();
                    out.push((encode_block(&Block::Cat020(vec![r])).unwrap(), at));
                }
            }
            Block::Cat019(rs) => {
                for r in rs {
                    let at = win.resolve(r.time_of_day.unwrap()).unwrap();
                    out.push((encode_block(&Block::Cat019(vec![r])).unwrap(), at));
                }
            }
            _ => panic!("the stream is CAT020 and CAT019 only"),
        }
    }
    out
}

fn surveillance() -> crate::surveillance::Surveillance {
    surveillance_new(
        crate::cli::synthetic_model().unwrap(),
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 90.0,
        },
    )
    .unwrap()
}

// A session with no other source tracks each of its aircraft from multilateration reports alone:
// the bytes the simulator writes for a WAM system are decoded, admitted and counted per sensor,
// reach the tracker as sensor 4101 and no other, and each aircraft ends as one confirmed track at
// its own address. The system's status messages keep its feed up; a minute of silence loses it.
// REQ: OA-TRK-470, OA-TRK-473, OA-TRK-474, OA-TRK-475
#[test]
fn a_session_with_only_wam_tracks_its_aircraft() {
    let site = site();
    let win = SessionWindow::new(T0 + 30 * S, 3600 * S).unwrap();
    let mut input = WamInput::new(systems(), *b"ZAU1", 1);
    let mut events = Vec::new();
    for (bytes, receipt) in blocks(&site) {
        let (evs, c) = input.offer(&bytes, receipt, &win);
        assert_eq!(c.malformed_blocks, 0);
        events.extend(evs);
    }
    // Three aircraft, a report a second each for 60 s.
    assert_eq!(events.len(), 180);
    assert!(events
        .iter()
        .all(|e| e.source == SourceKind::Surveillance
            && matches!(&e.kind, EventKind::Position { accuracy, .. }
                if accuracy.kind == ReportKind::Wam && accuracy.low_quality && !accuracy.has_velocity)));
    // The counts balance per sensor, and every record is of the one sensor.
    let counts = input.counts();
    assert!(counts.balanced());
    assert_eq!(counts.sensors().len(), 1);
    let t = counts.sensor(WAM_SENSOR).unwrap();
    // The reports and the status messages are the admitted records.
    // With the 15 status messages, one every 4 s.
    assert_eq!(t.admitted, 195);
    assert_eq!(t.refused_total(), 0);
    assert_eq!(input.feed(T0 + DURATION_S * S), SourceFeed::Up);
    assert_eq!(input.feed(T0 + (DURATION_S + 60) * S), SourceFeed::Lost);

    // The session: one frame a second, the events of the second before it.
    let mut s = surveillance();
    let mut frame = None;
    for second in 0..=DURATION_S {
        let at = T0 + second * S;
        surveillance_begin(&mut s, at).unwrap();
        for e in events
            .iter()
            .filter(|e| e.receipt_ns > at - S && e.receipt_ns <= at)
        {
            surveillance_event(&mut s, e).unwrap();
        }
        frame = Some(surveillance_finish(&mut s, None).unwrap());
    }
    let frame = frame.unwrap();
    for addr in ADDRESSES {
        assert_eq!(
            frame.tracks.iter().filter(|t| t.address == addr).count(),
            1,
            "{addr:06X} in {:?}",
            frame.tracks.iter().map(|t| t.address).collect::<Vec<_>>()
        );
    }
    assert_eq!(frame.tracks.len(), ADDRESSES.len());
    // Every report the session read was a multilateration report, under its own sensor.
    let tally = surveillance_adsb_kinds(&s).contract_counts();
    assert!(tally.balanced());
    assert_eq!(tally.sensors().len(), 1);
    let w = tally.sensor(ReportKind::Wam.sensor()).unwrap();
    assert_eq!(w.received, events.len() as u64);
    assert_eq!(w.received, w.admitted);
}
