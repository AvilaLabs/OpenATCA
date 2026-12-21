//! The WAM simulation on synthetic truth with known geometry: coverage, detection, position
//! error, the CAT020 and CAT019 stream, determinism and refusals. The radar outputs are not
//! touched by it (their digests are pinned in `identity.rs`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_adsb::{reports_push, Reports, ROW_EMPTY};
use oa_asterix::{decode_stream, Block};
use oa_sensorsim::geom::{frame_at, offset_geodesic_deg, polar_of};
use oa_sensorsim::plots::{NONE_ADDR, NONE_ALT};
use oa_sensorsim::wam::{
    simulate_wam, status_block, status_period_ns, status_time_ns, to_cat020, to_wam_stream,
    update_period_ns, WamSite,
};
use oa_sensorsim::SimError;
use oa_truth::{build_truth, Truth, DEFAULT_CONFIG};

const T0: i64 = 1_700_000_000_000_000_000;
const RLAT: f64 = 41.0;
const RLON: f64 = -88.0;
const S: i64 = 1_000_000_000;

fn fnv1a(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A straight track every 2 s for `dur_s`.
fn track(r: &mut Reports, addr: u32, p0: (f64, f64), v: (f64, f64), alt_ft: i32, dur_s: f64) {
    let mut t = 0.0;
    while t <= dur_s + 1e-9 {
        let (lat, lon) = offset_geodesic_deg(p0.0, p0.1, v.0 * t, v.1 * t).unwrap();
        let mut row = ROW_EMPTY;
        row.icao = addr;
        row.time_ns = T0 + (t * 1e9).round() as i64;
        row.lat_e7 = (lat * 1e7).round() as i32;
        row.lon_e7 = (lon * 1e7).round() as i32;
        row.baro_alt_ft = alt_ft;
        row.nic = 8;
        row.nac_p = 10;
        row.sil = 3;
        row.version = 2;
        row.source = 0;
        reports_push(r, &row);
        t += 2.0;
    }
}

fn truth_of(r: &Reports) -> Truth {
    build_truth(r, &DEFAULT_CONFIG).unwrap().0
}

/// Four aircraft near the system and one 200 km away.
fn field() -> Truth {
    let mut r = Reports::default();
    for k in 0..4u32 {
        let brg = f64::from(k) * 90.0 + 30.0;
        let d = 20_000.0 + f64::from(k) * 10_000.0;
        let p0 = offset_geodesic_deg(
            RLAT,
            RLON,
            d * brg.to_radians().sin(),
            d * brg.to_radians().cos(),
        )
        .unwrap();
        track(
            &mut r,
            0xa00000 + k,
            p0,
            (60.0, 0.0),
            20_000 + 1_000 * k as i32,
            120.0,
        );
    }
    let far = offset_geodesic_deg(RLAT, RLON, 200_000.0, 0.0).unwrap();
    track(&mut r, 0xa00009, far, (60.0, 0.0), 30_000, 120.0);
    truth_of(&r)
}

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

fn run(
    t: &Truth,
    s: &WamSite,
    seed: u64,
) -> (
    Vec<oa_sensorsim::wam::WamReport>,
    oa_sensorsim::wam::WamStats,
) {
    simulate_wam(t, s, seed, T0, T0 + 121 * S).unwrap()
}

// REQ: OA-AST-121
#[test]
fn every_covered_aircraft_is_reported_every_cycle_and_the_far_one_never() {
    let (reports, st) = run(&field(), &site(), 4);
    // 4 aircraft, one report a second for 120 s, cycles 0 to 120.
    assert_eq!(reports.len(), 4 * 121, "{st:?}");
    assert_eq!(st.reports, 4 * 121);
    assert_eq!(st.out_of_range, 121);
    assert_eq!(st.missed, 0);
    assert!(reports.iter().all(|r| r.truth_addr != 0xa00009));
    // In time order, one report of each aircraft a cycle.
    assert!(reports.windows(2).all(|w| w[0].time_ns <= w[1].time_ns));
    for k in 0..121 {
        assert_eq!(reports.iter().filter(|r| r.cycle == k).count(), 4);
    }
    assert!(reports
        .iter()
        .all(|r| r.time_ns == T0 + r.cycle * update_period_ns(&site())));
    assert!(reports.iter().all(|r| r.addr == r.truth_addr));
}

// REQ: OA-AST-121
#[test]
fn the_position_error_has_the_stated_sigma_and_the_detection_rate_the_stated_pd() {
    let truth = field();
    let mut s = site();
    s.pd = 0.8;
    s.sigma_m = 30.0;
    // Truth positions, to measure the error against, from a noise-free run of the same cycles.
    let mut clean = s;
    clean.sigma_m = 1.0;
    clean.pd = 1.0;
    let (noisy, st) = run(&truth, &s, 9);
    let (base, _) = run(&truth, &clean, 9);
    // 4 aircraft, 121 cycles each: the detections are binomial with p 0.8.
    let rate = st.reports as f64 / (st.reports + st.missed) as f64;
    assert!((rate - 0.8).abs() < 0.05, "{rate}");
    let f = frame_at(RLAT, RLON, 0.0);
    let (mut e, mut n) = (Vec::new(), Vec::new());
    for r in &noisy {
        let b = base
            .iter()
            .find(|b| b.cycle == r.cycle && b.truth_addr == r.truth_addr)
            .unwrap();
        let (re, az) = polar_of(&f, r.lat_deg, r.lon_deg, 0.0);
        let (be, baz) = polar_of(&f, b.lat_deg, b.lon_deg, 0.0);
        // East and north components of the difference, small angles about the true azimuth.
        let (dr, da) = (re - be, (az - baz).to_radians() * be);
        let (sa, ca) = baz.to_radians().sin_cos();
        e.push(dr * sa + da * ca);
        n.push(dr * ca - da * sa);
    }
    let sd = |v: &[f64]| {
        let m = v.iter().sum::<f64>() / v.len() as f64;
        (v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (v.len() as f64 - 1.0)).sqrt()
    };
    // The baseline has its own 1 m sigma on each axis: the difference has sqrt(30^2 + 1).
    for (sig, axis) in [(sd(&e), "east"), (sd(&n), "north")] {
        assert!((sig / 30.0 - 1.0).abs() < 0.12, "{axis} {sig}");
    }
}

// REQ: OA-AST-121
#[test]
fn the_stream_is_cat020_reports_and_cat019_status_in_time_order_and_decodes() {
    let s = site();
    let (reports, _) = run(&field(), &s, 4);
    let stream = to_wam_stream(&reports, &s, (T0, T0 + 121 * S)).unwrap();
    let blocks = decode_stream(&stream).unwrap();
    let (mut n20, mut n19) = (0usize, 0usize);
    let mut last_status: Option<u32> = None;
    for b in &blocks {
        match b {
            Block::Cat020(rs) => {
                n20 += rs.len();
                for r in rs {
                    assert_eq!(r.source.sac, 7);
                    assert_eq!(r.source.sic, 3);
                    assert!(r.position.is_some() && r.address.is_some());
                    assert!(r.flight_level.is_some() && r.mode3a.is_some());
                    let sdp = r.accuracy.unwrap().sdp.unwrap();
                    assert_eq!((sdp.sigma_x, sdp.sigma_y), (80, 80));
                    assert!(r.descriptor.as_ref().unwrap().mode_s);
                }
            }
            Block::Cat019(rs) => {
                n19 += rs.len();
                for r in rs {
                    assert_eq!(r.message_type, 2);
                    assert_eq!(r.status.unwrap().nogo, 0);
                    last_status = r.time_of_day;
                }
            }
            _ => panic!("another category"),
        }
    }
    assert_eq!(n20, reports.len());
    // Cycles 0, 4, ..., 120 of the status period: 31 messages.
    assert_eq!(n19, 31);
    assert!(last_status.is_some());
    // Time of day never goes back (the clip is inside one day).
    let tods: Vec<u32> = blocks
        .iter()
        .map(|b| match b {
            Block::Cat020(rs) => rs[0].time_of_day.unwrap(),
            Block::Cat019(rs) => rs[0].time_of_day.unwrap(),
            _ => unreachable!(),
        })
        .collect();
    assert!(tods.windows(2).all(|w| w[0] <= w[1]), "{tods:?}");
}

// REQ: OA-AST-121
#[test]
fn a_system_over_empty_sky_still_sends_its_status_messages() {
    let s = site();
    let stream = to_wam_stream(&[], &s, (T0, T0 + 20 * S)).unwrap();
    let blocks = decode_stream(&stream).unwrap();
    // Messages at 0, 4, 8, 12, 16 s.
    assert_eq!(blocks.len(), 5);
    assert!(blocks.iter().all(|b| matches!(b, Block::Cat019(_))));
    assert_eq!(status_time_ns(&s, 3), T0 + 12 * S);
    assert_eq!(status_period_ns(&s), 4 * S);
    assert_eq!(status_block(&s, T0).unwrap()[0], 19);
}

// REQ: OA-AST-121
#[test]
fn the_same_seed_gives_the_same_bytes_and_another_seed_other_ones_and_the_digest_is_pinned() {
    let mut s = site();
    s.pd = 0.9;
    let t = field();
    let bytes = |seed| {
        let (r, _) = run(&t, &s, seed);
        to_wam_stream(&r, &s, (T0, T0 + 121 * S)).unwrap()
    };
    let a = bytes(4);
    assert_eq!(a, bytes(4));
    assert_ne!(a, bytes(5));
    // The stream is the CAT020 bytes with CAT019 blocks among them.
    let (r, _) = run(&t, &s, 4);
    let only = to_cat020(&r, &s).unwrap();
    assert!(a.len() > only.len());
    assert_eq!((a.len(), fnv1a(&a)), (PINNED_LEN, PINNED_DIGEST));
}

/// The length and FNV-1a digest of the stream of `the_same_seed...`, recorded when WAM output was
/// first written.
const PINNED_LEN: usize = 14_869;
const PINNED_DIGEST: u64 = 9_213_344_565_397_739_445;

// REQ: OA-AST-121
#[test]
fn a_site_value_out_of_range_is_refused_and_an_aircraft_with_no_address_is_reported_without_one() {
    let t = field();
    let bad = |f: &dyn Fn(&mut WamSite)| {
        let mut s = site();
        f(&mut s);
        simulate_wam(&t, &s, 1, T0, T0 + S).unwrap_err()
    };
    assert_eq!(
        bad(&|s| s.sigma_m = 0.5),
        SimError::BadSite("position sigma")
    );
    assert_eq!(
        bad(&|s| s.pd = 1.5),
        SimError::BadSite("detection probability")
    );
    assert_eq!(
        bad(&|s| s.update_period_s = 0.0),
        SimError::BadSite("update period")
    );
    assert_eq!(
        bad(&|s| s.status_period_s = f64::NAN),
        SimError::BadSite("status period")
    );
    assert_eq!(
        bad(&|s| s.coverage_range_m = 0.0),
        SimError::BadSite("coverage range")
    );
    assert_eq!(bad(&|s| s.lat_deg = 91.0), SimError::BadSite("latitude"));
    assert_eq!(
        bad(&|s| s.lon_deg = f64::INFINITY),
        SimError::BadSite("longitude")
    );
    // An aircraft with the non-ICAO bit set has no address in its report.
    let mut r = Reports::default();
    track(
        &mut r,
        0xa00001 | oa_adsb::NON_ICAO,
        offset_geodesic_deg(RLAT, RLON, 20_000.0, 0.0).unwrap(),
        (60.0, 0.0),
        15_000,
        20.0,
    );
    let (reports, _) = simulate_wam(&truth_of(&r), &site(), 3, T0, T0 + 21 * S).unwrap();
    assert!(!reports.is_empty());
    assert!(reports.iter().all(|r| r.addr == NONE_ADDR));
    let blocks = decode_stream(&to_cat020(&reports, &site()).unwrap()).unwrap();
    let Block::Cat020(rs) = &blocks[0] else {
        panic!()
    };
    assert!(rs[0].address.is_none() && rs[0].descriptor.as_ref().unwrap().ssr);
    // An altitude past the 14-bit flight level is refused when written.
    let mut high = reports[0];
    high.alt_ft = 900_000;
    assert_eq!(
        to_cat020(&[high], &site()).unwrap_err(),
        SimError::Encode("I020/090 flight level")
    );
    assert_ne!(high.alt_ft, NONE_ALT);
}
