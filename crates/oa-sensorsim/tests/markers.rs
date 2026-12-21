//! North markers in a site's stream: one CAT034 north marker per revolution of the site, at the
//! instant the beam crosses north, placed before the first plot block of its revolution; a
//! revolution with no plot still has its marker.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_asterix::cat034::NORTH_MARKER;
use oa_asterix::{decode_stream, time128_to_ms, Block};
use oa_sensorsim::plots::{
    plots_push, to_cat048_with_markers, Plot, Plots, KIND_TRUE, NONE_ADDR, NONE_ALT, NONE_CODE,
};
use oa_sensorsim::profile::{EARTH_K_STANDARD, MSSR_EUROCONTROL_1997, SCAN_TERMINAL_S};
use oa_sensorsim::radar::{north_time_ns, RadarSite};

const T0: i64 = 1_700_000_000_000_000_000;

fn site() -> RadarSite {
    RadarSite {
        lat_deg: 41.0,
        lon_deg: -88.0,
        height_m: 30.0,
        rotation_period_s: SCAN_TERMINAL_S,
        initial_az_deg: 10.0,
        epoch_ns: T0,
        coverage_range_m: 150_000.0,
        earth_k: EARTH_K_STANDARD,
        profile: MSSR_EUROCONTROL_1997,
        bias_range_m: 0.0,
        bias_az_deg: 0.0,
        split_dr_m: 400.0,
        split_daz_deg: 0.3,
        sac: 7,
        sic: 9,
    }
}

fn plot_in_scan(scan: i64) -> Plot {
    Plot {
        time_ns: T0 + scan * 4_800_000_000 + 1_000_000_000,
        scan,
        kind: KIND_TRUE,
        range_m: 50_000.0,
        az_deg: 123.0,
        alt_ft: NONE_ALT,
        mode_a: NONE_CODE,
        addr: NONE_ADDR,
        garbled: false,
        truth_addr: NONE_ADDR,
        truth_range_m: 0.0,
        truth_az_deg: 0.0,
    }
}

// REQ: OA-SIM-062, OA-REG-067
#[test]
fn an_empty_sky_still_gets_one_north_marker_per_revolution() {
    let s = site();
    let bytes = to_cat048_with_markers(&Plots::default(), &s, (T0, T0 + 60_000_000_000)).unwrap();
    let blocks = decode_stream(&bytes).unwrap();
    // The beam is at 10 degrees at the epoch, so north is crossed 350/360 of a period into each
    // revolution: 4.6667 s, then every 4.8 s; the 12th such instant is 57.47 s, the 13th is out.
    assert_eq!(blocks.len(), 12);
    for (k, b) in blocks.iter().enumerate() {
        let Block::Cat034(r) = b else { panic!() };
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].source.sac, r[0].source.sic), (7, 9));
        assert_eq!(r[0].message_type, NORTH_MARKER);
        assert_eq!(r[0].sector, Some(0));
        assert_eq!(r[0].rotation_period, Some(614));
        let t = north_time_ns(&s, k as i64);
        assert_eq!(t, T0 + 4_666_666_667 + 4_800_000_000 * k as i64);
        let tod_ms = i64::from(time128_to_ms(r[0].time_of_day.unwrap()));
        // The count is 1/128 s, so the time is within one count of the exact instant.
        assert!((tod_ms - t.div_euclid(1_000_000).rem_euclid(86_400_000)).abs() <= 8);
    }
}

// REQ: OA-SIM-062, OA-REG-067
#[test]
fn a_marker_comes_before_the_plots_of_its_revolution_and_only_the_window_has_markers() {
    let s = site();
    let mut p = Plots::default();
    plots_push(&mut p, &plot_in_scan(3));
    plots_push(&mut p, &plot_in_scan(5));
    // Revolutions 2 to 5 only: the window starts after revolution 1's north crossing (9.47 s)
    // and ends before revolution 6's (33.47 s).
    let window = (T0 + 10_000_000_000, T0 + 33_000_000_000);
    let bytes = to_cat048_with_markers(&p, &s, window).unwrap();
    let kinds: Vec<String> = decode_stream(&bytes)
        .unwrap()
        .iter()
        .map(|b| match b {
            Block::Cat034(r) => format!("marker@{}", r[0].time_of_day.unwrap()),
            Block::Cat048(r) => format!("plots:{}", r.len()),
            Block::Cat019(_) | Block::Cat020(_) | Block::Cat021(_) | Block::Cat062(_) => panic!(),
        })
        .collect();
    let at = |k: i64| {
        let ms = north_time_ns(&s, k)
            .div_euclid(1_000_000)
            .rem_euclid(86_400_000);
        oa_asterix::ms_to_time128(ms as u32)
    };
    let want: Vec<String> = [
        format!("marker@{}", at(2)),
        format!("marker@{}", at(3)),
        "plots:1".to_owned(),
        format!("marker@{}", at(4)),
        format!("marker@{}", at(5)),
        "plots:1".to_owned(),
    ]
    .to_vec();
    assert_eq!(kinds, want);
}
