//! What the record of applied reports says of a report that is not simply applied (OA-REG-098).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::super::addr_adopt_tests::{make_fusion, report};
use super::*;
use crate::types::NO_IDENT;

const NS: i64 = 1_000_000_000;
const ADDR: u32 = 0xA1_2345;
const ALT_FT: i32 = 20_000;

fn said(addr: u32, t_s: f64, dy: f64, alt_ft: i32) -> Measurement {
    report(addr, t_s, dy, alt_ft, NO_IDENT)
}

/// A fusion that has had a report each second from three aircraft to `seconds`, its record empty.
fn flown(seconds: i64) -> (Fusion, TrackOutput) {
    let mut f = make_fusion(|_| {});
    fusion_enable_applied(&mut f, 4096);
    let mut out = output_new(1 << 18);
    for s in 1..=seconds {
        for k in 0..3 {
            let dy = 30_000.0 * f64::from(k);
            fusion_adsb(&mut f, &said(ADDR + k, s as f64, dy, ALT_FT));
        }
        fusion_advance(&mut f, (s + 1) * NS, &mut out);
    }
    fusion_clear_applied(&mut f);
    (f, out)
}

/// What the record says after the reports of one advance to the end of `second`.
fn told(f: &mut Fusion, out: &mut TrackOutput, second: i64, m: &[Measurement]) -> Vec<TrackChange> {
    fusion_clear_applied(f);
    for m in m {
        fusion_adsb(f, m);
    }
    fusion_advance(f, (second + 1) * NS, out);
    fusion_applied(f).0.to_vec()
}

// REQ: OA-REG-098
#[test]
fn the_record_gives_the_altitude_taken_and_tells_one_refused_from_one_not_carried() {
    let (mut f, mut out) = flown(20);
    let one = told(&mut f, &mut out, 21, &[said(ADDR, 21.0, 0.0, ALT_FT + 25)]);
    let [TrackChange::Applied(AppliedReport { altitude, .. })] = one[..] else {
        panic!("{one:?}");
    };
    assert_eq!((altitude.alt_ft, altitude.vrate_fpm), (ALT_FT + 25, 0));
    // 9,000 ft away in a second: the position is taken, the altitude is not.
    let refused = told(
        &mut f,
        &mut out,
        22,
        &[said(ADDR, 22.0, 0.0, ALT_FT + 9_000)],
    );
    let right = TrackChange::Taken {
        key: ADDR,
        at_ns: 22 * NS,
        altitude: ReportedAltitude {
            alt_ft: NONE_I32,
            vrate_fpm: 0,
        },
    };
    assert_eq!(refused, [right]);
}

// Derivation: reports 25 km off the line are refused as jumps, and nothing is recorded, until the
// filter restarts at one: that one forgets the aircraft before and is taken with its altitude.
// REQ: OA-REG-098
#[test]
fn the_record_of_a_restart_forgets_the_aircraft_before_and_gives_the_new_altitude() {
    let (mut f, mut out) = flown(20);
    for second in 21..=30 {
        let far = said(ADDR, second as f64, 25_000.0, 5_000);
        let changes = told(&mut f, &mut out, second, &[far]);
        if tracker_stats(&f.tracker).resyncs == 0 {
            assert_eq!(changes, [], "at {second} s");
            continue;
        }
        let (key, at_ns) = (ADDR, second * NS);
        let right = [
            TrackChange::Began { key, at_ns },
            TrackChange::Taken {
                key,
                at_ns,
                altitude: ReportedAltitude {
                    alt_ft: 5_000,
                    vrate_fpm: 0,
                },
            },
        ];
        assert_eq!(changes, right);
        return;
    }
    panic!("no restart");
}

// Derivation: a plot is told of the address track that took its altitude when it does not name the
// aircraft, and as an applied report when it does. One with no altitude that does not name it says nothing.
// REQ: OA-REG-098
#[test]
fn the_record_tells_which_plots_gave_an_address_track_its_altitude() {
    for (addr, alt_ft, named) in [
        (NO_ADDR, ALT_FT, false),
        (ADDR, ALT_FT, true),
        (NO_ADDR, NONE_ALT, false),
    ] {
        let (mut f, mut out) = flown(20);
        let at = said(ADDR, 21.0, 0.0, ALT_FT);
        let (range_m, az_deg) = polar_of(
            &radar_geom(&f.sites[0]),
            f64::from(at.lat_e7) / 1e7,
            f64::from(at.lon_e7) / 1e7,
            f64::from(ALT_FT) * 0.3048,
        );
        let plot = RadarPlot {
            time_ns: 21 * NS,
            range_m,
            az_deg,
            alt_ft,
            addr,
            label: NO_ADDR,
            mode_a: NONE_CODE,
            primary_only: false,
        };
        fusion_plots(&mut f, 0, &[plot]);
        fusion_advance(&mut f, 22 * NS, &mut out);
        let changes = fusion_applied(&f).0;
        let plotted = TrackChange::Plotted {
            key: ADDR,
            at_ns: 21 * NS,
        };
        match changes {
            [] => assert_eq!(alt_ft, NONE_ALT),
            [TrackChange::Applied(applied)] => {
                assert!(named, "{changes:?}");
                assert_eq!(applied.source, AppliedSource::Radar(0));
                assert_eq!(applied.altitude, ReportedAltitude::feet(ALT_FT));
            }
            _ => {
                assert_eq!(changes, [plotted]);
                assert!(!named && alt_ft == ALT_FT);
            }
        }
        assert_eq!(changes.is_empty(), alt_ft == NONE_ALT);
    }
}

// Derivation: twelve reports 10 to 65 s old from three aircraft take the tracker's clock back when
// they are given to it. The fusion never gives it such reports: each is refused as late, so a fused
// session's clock does not go back.
// REQ: OA-REG-098, OA-TRK-088
#[test]
fn a_step_back_is_told_and_the_fusion_refuses_what_would_make_one() {
    let old: Vec<Measurement> = (0..12u32)
        .map(|n| {
            let k = n % 3;
            said(
                ADDR + k,
                f64::from(10 + 5 * n),
                30_000.0 * f64::from(k),
                ALT_FT,
            )
        })
        .collect();
    let (mut f, mut out) = flown(120);
    assert_eq!(told(&mut f, &mut out, 121, &old), []);
    assert_eq!(fusion_stats(&f).adsb_late, 12);
    assert_eq!(tracker_stats(&f.tracker).time_steps_back, 0);

    fusion_clear_applied(&mut f);
    for m in &old {
        addr_adopt::apply_report(&mut f, m, &mut out);
    }
    assert_eq!(tracker_stats(&f.tracker).time_steps_back, 1);
    let changes = fusion_applied(&f).0;
    assert_eq!(changes[0], TrackChange::ClockStepped { back: true });
}
