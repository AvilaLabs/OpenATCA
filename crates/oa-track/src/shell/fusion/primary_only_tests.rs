//! Plots of a primary return only (I048/020 TYP single PSR, OA-TRK-469): they name no aircraft and
//! carry no code, are tracked as every anonymous plot is, and reach the tracker flagged
//! `M_PRIMARY_ONLY`; the flag changes nothing a track does. Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::radar::{plot_convert, NONE_ALT, NONE_CODE};
use crate::types::{output_len, DEFAULT_CONFIG, M_PRIMARY_ONLY, M_RADAR_PLOT};

const SITE: RadarSite = RadarSite {
    lat_deg: 41.976_940_27,
    lon_deg: -87.908_149_72,
    height_m: 207.0,
    sigma_range_m: 70.0,
    sigma_az_deg: 0.08,
    range_quantum_m: 0.0,
    alt_quantum_ft: 100,
    period_ns: 12_000_000_000,
    epoch_ns: 0,
    sensor: 1,
};
const SCAN: i64 = 12_000_000_000;

fn fusion() -> Fusion {
    let tc = fusion_tracker_config(
        &TrackerConfig {
            out_capacity: 1 << 18,
            init_m: 1,
            ..DEFAULT_CONFIG
        },
        &[SITE],
    );
    let mut c = fusion_config(tc);
    c.registration = false;
    fusion_new(&c, &[SITE]).unwrap()
}

/// An anonymous plot `x` m east and `y` m north of the site's plane origin at 20,000 ft.
fn plot_at(x: f64, y: f64, t_ns: i64, primary_only: bool) -> RadarPlot {
    let frame = oa_geo::aeqd::frame_new(SITE.lat_deg, SITE.lon_deg);
    let (la, lo) = oa_geo::aeqd::unproject(&frame, x, y).unwrap();
    let (rho, az) = polar_of(&radar_geom(&SITE), la, lo, 20_000.0 * FT_M);
    RadarPlot {
        time_ns: t_ns,
        range_m: rho,
        az_deg: az,
        alt_ft: 20_000,
        addr: NO_ADDR,
        label: NO_ADDR,
        mode_a: NONE_CODE,
        primary_only,
    }
}

/// Sixteen scans of one aircraft moving east at 200 m/s, through a fusion; the output rows. With
/// no `height` its plots carry none, as a primary radar reports them.
fn fly(primary_only: bool, height: bool) -> (Fusion, TrackOutput) {
    let mut f = fusion();
    let mut out = output_new(1 << 18);
    let mut end = 0;
    for k in 0..16 {
        let t = k * SCAN;
        let mut p = plot_at(
            -50_000.0 + 200.0 * (k * 12) as f64,
            30_000.0,
            t,
            primary_only,
        );
        if !height {
            p.alt_ft = NONE_ALT;
        }
        fusion_plots(&mut f, 0, &[p]);
        fusion_advance(&mut f, t, &mut out);
        end = t;
    }
    fusion_finish(&mut f, end, &mut out);
    (f, out)
}

// REQ: OA-TRK-469
#[test]
fn a_primary_only_plot_reaches_the_tracker_flagged_and_any_other_plot_does_not() {
    let g = radar_geom(&SITE);
    for (primary_only, flagged) in [(true, true), (false, false)] {
        let p = plot_at(10_000.0, 20_000.0, 0, primary_only);
        let c = plot_convert(&g, &SITE, &p, &NO_BIAS, None, 5).unwrap();
        assert_eq!(c.m.flags & M_PRIMARY_ONLY != 0, flagged);
        // Either way it is a radar plot, and the measurement is otherwise the same.
        assert_ne!(c.m.flags & M_RADAR_PLOT, 0);
        let q = plot_at(10_000.0, 20_000.0, 0, !primary_only);
        let d = plot_convert(&g, &SITE, &q, &NO_BIAS, None, 5).unwrap();
        assert_eq!(
            Measurement {
                flags: c.m.flags & !M_PRIMARY_ONLY,
                ..c.m
            },
            Measurement {
                flags: d.m.flags & !M_PRIMARY_ONLY,
                ..d.m
            }
        );
    }
}

// REQ: OA-TRK-469
#[test]
fn a_primary_only_aircraft_is_tracked_anonymously_exactly_as_any_anonymous_aircraft_is() {
    let (f, out) = fly(true, true);
    let (g, control) = fly(false, true);
    // One track, keyed as every anonymous plot's track is (above every address), with the plots
    // applied.
    let keys: std::collections::BTreeSet<u32> = out.addr.iter().copied().collect();
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert!(keys.iter().all(|&k| k >= KEY_RADAR_BASE));
    assert!(f.stats.applied_assoc >= 10, "{:?}", f.stats);
    // The flag changes nothing: the same rows, the same counts.
    assert_eq!(output_len(&out), output_len(&control));
    assert_eq!(out.addr, control.addr);
    assert_eq!(out.lat_e7, control.lat_e7);
    assert_eq!(out.lon_e7, control.lon_e7);
    assert_eq!(f.stats, g.stats);
}

// A limit: with no height a primary plot begins no candidate, so an aircraft that only the
// primary radar sees gets no track.
// REQ: OA-TRK-469
#[test]
fn a_primary_only_aircraft_with_no_height_gets_no_track() {
    let (f, out) = fly(true, false);
    assert_eq!(f.stats.plots_in, 16, "{:?}", f.stats);
    assert_eq!(f.stats.applied_assoc, 0, "{:?}", f.stats);
    assert_eq!(output_len(&out), 0);
}

/// [`fly`] with the hand-over on: the times of the plots handed over, `scans` of them offered.
fn handed(height: bool, scans: i64) -> (Fusion, Vec<i64>) {
    let mut f = fusion();
    fusion_enable_primary_handoff(&mut f);
    let mut out = output_new(1 << 18);
    for k in 0..16 {
        let mut p = plot_at(
            -50_000.0 + 200.0 * (k * 12) as f64,
            30_000.0,
            k * SCAN,
            true,
        );
        if !height {
            p.alt_ft = NONE_ALT;
        }
        if k < scans {
            fusion_plots(&mut f, 0, &[p]);
        }
        fusion_advance(&mut f, k * SCAN, &mut out);
    }
    fusion_finish(&mut f, 15 * SCAN, &mut out);
    let times = fusion_untaken(&f).iter().map(|u| u.t_ns).collect();
    (f, times)
}

// A plot a track took is never handed over, the two that began the track among them; one no track
// took is handed over once; and a candidate that becomes no track gives its plots back.
// REQ: OA-TRK-492
#[test]
fn the_plots_no_track_took_are_handed_over_once_and_no_others() {
    let (f, times) = handed(true, 16);
    assert!(f.stats.applied_assoc >= 10, "{:?}", f.stats);
    assert!(times.is_empty(), "{times:?}");
    // With no height no candidate starts: every plot is left.
    let (mut f, times) = handed(false, 16);
    assert_eq!(times, (0..16).map(|k| k * SCAN).collect::<Vec<_>>());
    assert_eq!(fusion_untaken_lost(&f), 0);
    fusion_clear_untaken(&mut f);
    assert!(fusion_untaken(&f).is_empty());
    // Two plots make no track: the candidate's plots come at the latest when the run ends.
    let (_, times) = handed(true, 2);
    assert_eq!(times, [0, SCAN]);
}

// A candidate's plots are given back once a later plot shows that it can make no track.
// REQ: OA-TRK-492
#[test]
fn a_candidate_that_makes_no_track_gives_its_plots_back_in_the_run() {
    let mut f = fusion();
    fusion_enable_primary_handoff(&mut f);
    let mut out = output_new(1 << 18);
    for k in [0, 1, 10] {
        let mut p = plot_at(200.0 * (k * 12) as f64, 30_000.0, k * SCAN, k < 2);
        if k >= 2 {
            p.alt_ft = NONE_ALT;
        }
        fusion_plots(&mut f, 0, &[p]);
        fusion_advance(&mut f, (k + 1) * SCAN, &mut out);
    }
    let times: Vec<i64> = fusion_untaken(&f).iter().map(|u| u.t_ns).collect();
    assert_eq!(times, [0, SCAN]);
}

// Off, nothing is held and the bytes are those of a fusion that never had it.
// REQ: OA-TRK-492
#[test]
fn the_hand_over_is_empty_and_takes_no_bytes_until_it_is_turned_on() {
    let (mut f, _) = fly(true, false);
    assert!(fusion_untaken(&f).is_empty());
    let off = fusion_network_owned_bytes(&f);
    fusion_enable_primary_handoff(&mut f);
    let on = fusion_network_owned_bytes(&f);
    assert_eq!(f.stats.network_fusion_owned_bytes, on);
    assert!(on - off >= (UNTAKEN_MAX * core::mem::size_of::<Untaken>()) as u64);
}
