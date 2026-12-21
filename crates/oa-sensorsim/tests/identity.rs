//! Byte identity of the existing profiles: the CAT048 bytes of a fixed clip and seed are pinned by
//! digest, so adding the opt-in realism effects cannot change an existing profile's output.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_adsb::{reports_push, Reports, ROW_EMPTY};
use oa_sensorsim::geom::offset_geodesic_deg;
use oa_sensorsim::plots::{plots_len, to_cat048};
use oa_sensorsim::profile::*;
use oa_sensorsim::radar::{simulate_radar, RadarSite};
use oa_truth::{build_truth, DEFAULT_CONFIG};

const T0: i64 = 1_700_000_000_000_000_000;
const RLAT: f64 = 41.0;
const RLON: f64 = -88.0;

fn track(r: &mut Reports, addr: u32, p0: (f64, f64), v: (f64, f64), alt_ft: i32) {
    for k in 0..=150 {
        let t = f64::from(k) * 2.0;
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
        reports_push(r, &row);
    }
}

/// Eight stationary and four moving aircraft, 30 to 90 km from the radar.
fn clip() -> Reports {
    let mut r = Reports::default();
    for k in 0..12u32 {
        let brg = f64::from(k) * 30.0 + 7.0;
        let d = 30_000.0 + f64::from(k) * 5_000.0;
        let (e, n) = (d * brg.to_radians().sin(), d * brg.to_radians().cos());
        let p0 = offset_geodesic_deg(RLAT, RLON, e, n).unwrap();
        let v = if k < 8 {
            (0.0, 0.0)
        } else {
            (
                150.0 * (brg + 90.0).to_radians().sin(),
                150.0 * (brg + 90.0).to_radians().cos(),
            )
        };
        track(&mut r, 0xa00000 + k, p0, v, 20_000 + 1_000 * k as i32);
    }
    r
}

fn site(profile: RadarProfile) -> RadarSite {
    RadarSite {
        lat_deg: RLAT,
        lon_deg: RLON,
        height_m: 30.0,
        rotation_period_s: SCAN_TERMINAL_S,
        initial_az_deg: 10.0,
        epoch_ns: T0,
        coverage_range_m: 150_000.0,
        earth_k: EARTH_K_STANDARD,
        profile,
        bias_range_m: 25.0,
        bias_az_deg: 0.05,
        split_dr_m: 400.0,
        split_daz_deg: 0.3,
        sac: 7,
        sic: 9,
    }
}

/// FNV-1a, 64 bit.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

// REQ: OA-SIM-050
#[test]
fn existing_profiles_keep_their_cat048_bytes() {
    let (truth, _) = build_truth(&clip(), &DEFAULT_CONFIG).unwrap();
    // The false and split rates are raised so that those code paths are in the digest too.
    let rates = |p: RadarProfile| RadarProfile {
        false_rate: 0.05,
        split_rate: 0.05,
        ..p
    };
    let mut got = Vec::new();
    for p in PROFILES {
        for prof in [p, rates(p)] {
            let (plots, _) =
                simulate_radar(&truth, &site(prof), 5, i64::MIN / 2, i64::MAX / 2).unwrap();
            let b = to_cat048(&plots, oa_asterix::SourceId { sac: 7, sic: 9 }).unwrap();
            got.push((plots_len(&plots), b.len(), fnv1a(&b)));
        }
    }
    // (plots, CAT048 bytes, digest) per profile, plain then with false and split rates raised;
    // recorded before the realism effects were added; the digests were re-recorded when a plot with
    // no code and no address began to be written as TYP 1 (a primary return), not TYP 2.
    assert_eq!(
        got,
        vec![
            (731, 11_050, 1_940_635_025_257_518_249),
            (794, 11_837, 5_802_093_406_948_142_632),
            (731, 13_970, 3_367_619_769_053_298_377),
            (794, 14_857, 5_642_286_793_154_317_636),
            (731, 11_050, 4_350_414_432_545_685_525),
            (794, 11_837, 1_479_269_618_272_467_248),
        ]
    );
}
