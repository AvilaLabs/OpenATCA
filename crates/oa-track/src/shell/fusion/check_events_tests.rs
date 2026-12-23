//! The record of what the fusion applied (OA-TRK-452): what it holds, in which order, what it
//! leaves out, what it counts when it is full, and that turning it on changes nothing the fusion
//! does. Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::radar::NONE_CODE;
use crate::types::DEFAULT_CONFIG;

const SITE: RadarSite = RadarSite {
    lat_deg: 41.976_940_27,
    lon_deg: -87.908_149_72,
    height_m: 207.0,
    sigma_range_m: 70.0,
    sigma_az_deg: 0.08,
    range_quantum_m: 0.0,
    alt_quantum_ft: 100,
    period_ns: 4_800_000_000,
    epoch_ns: 0,
    sensor: 1,
};
const ADDR: u32 = 0xA0_0001;
const SEC: i64 = 1_000_000_000;

fn fusion(capacity: usize) -> (Fusion, TrackOutput) {
    let sites = [SITE];
    let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
    let mut f = fusion_new_network(&cfg, &sites).unwrap();
    fusion_enable_check_events(&mut f, capacity);
    (f, output_new(1 << 16))
}

/// A stationary aircraft 19 km north of the site at 20,000 ft.
fn report(addr: u32, t_ns: i64) -> Measurement {
    Measurement {
        toa_ns: t_ns,
        pos_cov_m2: [144.0, 0.0, 144.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7: 421_500_000,
        lon_e7: -879_000_000,
        alt_ft: 20_000,
        vrate_fpm: 0,
        addr,
        alt_quant_ft: 25,
        sensor: 7,
        ident: crate::types::NO_IDENT,
        flags: crate::types::M_HAS_VEL | crate::types::M_CORROBORATED,
        category: 0,
        vel_lag_s: 0.0,
    }
}

/// A plot of the aircraft of [`report`], carrying its address when `addr` is not [`NO_ADDR`].
fn plot_of_aircraft(t_ns: i64, addr: u32) -> RadarPlot {
    let g = radar_geom(&SITE);
    let (range_m, az_deg) = polar_of(&g, 42.15, -87.9, 20_000.0 * FT_M);
    RadarPlot {
        time_ns: t_ns,
        range_m,
        az_deg,
        alt_ft: 20_000,
        addr,
        label: NO_ADDR,
        mode_a: NONE_CODE,
        primary_only: false,
    }
}

/// Ten seconds of one aircraft's reports and, from the third, a plot of it a second.
fn run_scene(f: &mut Fusion, out: &mut TrackOutput, plot_addr: u32) {
    for k in 0..10i64 {
        fusion_adsb(f, &report(ADDR, k * SEC));
        if k >= 2 {
            fusion_plots(f, 0, &[plot_of_aircraft(k * SEC + 400_000_000, plot_addr)]);
        }
        fusion_advance(f, k * SEC, out);
    }
}

// Reports and the plots assigned to an address come out in the order the fusion applied them, each
// with its own time.
// REQ: OA-TRK-452
#[test]
fn reports_and_assigned_plots_are_recorded_in_the_order_applied() {
    let (mut f, mut out) = fusion(4096);
    run_scene(&mut f, &mut out, ADDR);
    let events = fusion_check_events(&f);
    let reports = events
        .iter()
        .filter(|e| matches!(e, CheckEvent::Adsb(_)))
        .count();
    let plots: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            CheckEvent::Plot { key, plot, how, .. } => {
                Some((*key, plot.time_ns, *how & !HOW_UNAPPLIED))
            }
            CheckEvent::Adsb(_) | CheckEvent::Lone { .. } => None,
        })
        .collect();
    assert_eq!(
        reports, 9,
        "the reports of seconds 0 to 8 are applied by second 9"
    );
    assert!(plots.len() >= 5, "{plots:?}");
    assert!(plots
        .iter()
        .all(|&(key, _, how)| key == ADDR && how == HOW_HARD));
    // Time order: a report at k s comes before the plot at k s plus 0.4 s.
    let times: Vec<i64> = events
        .iter()
        .map(|e| match e {
            CheckEvent::Adsb(m) => m.toa_ns,
            CheckEvent::Plot { plot, .. } | CheckEvent::Lone { plot, .. } => plot.time_ns,
        })
        .collect();
    assert!(times.windows(2).all(|w| w[0] <= w[1]), "{times:?}");
    assert_eq!(fusion_check_events_lost(&f), 0);
}

// A plot of a radar-only track is recorded as one that names no aircraft, once the tracker took it.
// REQ: OA-TRK-452
#[test]
fn a_radar_only_plot_is_recorded_as_naming_no_aircraft() {
    let (mut f, mut out) = fusion(4096);
    let mut far = plot_of_aircraft(SEC, NO_ADDR);
    far.range_m = 120_000.0;
    for k in 0..6i64 {
        let mut p = far;
        p.time_ns = k * SEC;
        fusion_plots(&mut f, 0, &[p]);
        fusion_advance(&mut f, k * SEC, &mut out);
    }
    assert!(fusion_check_events(&f)
        .iter()
        .all(|e| !matches!(e, CheckEvent::Plot { .. })));
    // The same note for a key above every address, directly.
    let before = fusion_check_events(&f).len();
    let refused = HOW_ASSOC + HOW_UNAPPLIED;
    check_events::note_plot_assigned(&mut f, MAX_AIRCRAFT_ADDRESS + 1, 0, refused, &far);
    assert_eq!(fusion_check_events(&f).len(), before);
    check_events::note_plot_assigned(&mut f, MAX_AIRCRAFT_ADDRESS + 1, 0, HOW_ASSOC, &far);
    let lone = CheckEvent::Lone {
        radar: 0,
        plot: far,
    };
    assert_eq!(fusion_check_events(&f)[before..], [lone]);
    let before = before + 1;
    check_events::note_plot_assigned(&mut f, MAX_AIRCRAFT_ADDRESS, 0, HOW_ASSOC, &far);
    assert_eq!(fusion_check_events(&f).len(), before + 1);
}

// With the record off nothing is held and nothing is reserved.
// REQ: OA-TRK-452
#[test]
fn the_record_is_off_until_asked_for() {
    let sites = [SITE];
    let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
    let mut f = fusion_new_network(&cfg, &sites).unwrap();
    let before = fusion_network_owned_bytes(&f);
    let mut out = output_new(1 << 16);
    run_scene(&mut f, &mut out, ADDR);
    assert!(fusion_check_events(&f).is_empty());
    assert_eq!(fusion_check_events_lost(&f), 0);
    assert_eq!(fusion_check_events_bytes(&f), 0);
    assert_eq!(fusion_network_owned_bytes(&f), before);
    fusion_enable_check_events(&mut f, 100);
    let on = fusion_check_events_bytes(&f);
    assert!(on >= 100 * core::mem::size_of::<CheckEvent>());
    // The table is the check's to account for, not the fusion's own reservation.
    assert_eq!(fusion_network_owned_bytes(&f), before);
    fusion_enable_check_events(&mut f, 0);
    assert_eq!(fusion_check_events_bytes(&f), 0);
}

// An event that does not fit is counted, the ones that did stay, and clearing keeps the room.
// REQ: OA-TRK-452
#[test]
fn an_event_past_the_room_is_counted_and_clearing_keeps_the_room() {
    let (mut f, mut out) = fusion(3);
    run_scene(&mut f, &mut out, ADDR);
    assert_eq!(fusion_check_events(&f).len(), 3);
    assert!(fusion_check_events_lost(&f) >= 10);
    let lost = fusion_check_events_lost(&f);
    fusion_clear_check_events(&mut f);
    assert!(fusion_check_events(&f).is_empty());
    assert_eq!(fusion_check_events_lost(&f), lost);
    fusion_adsb(&mut f, &report(ADDR, 20 * SEC));
    fusion_advance(&mut f, 21 * SEC, &mut out);
    // The report of second 9 and the plot after it were still waiting, and fill the room again.
    assert_eq!(fusion_check_events(&f).len(), 3);
}

// Turning the record on changes no row and no count the fusion keeps.
// REQ: OA-TRK-452
#[test]
fn recording_changes_nothing_the_fusion_does() {
    let sites = [SITE];
    let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
    let mut off = fusion_new_network(&cfg, &sites).unwrap();
    let (mut on, mut out_on) = fusion(4096);
    let mut out_off = output_new(1 << 16);
    run_scene(&mut off, &mut out_off, ADDR);
    run_scene(&mut on, &mut out_on, ADDR);
    assert!(!fusion_check_events(&on).is_empty());
    assert_eq!(out_off.t_ns, out_on.t_ns);
    assert_eq!(out_off.addr, out_on.addr);
    assert_eq!(out_off.lat_e7, out_on.lat_e7);
    assert_eq!(out_off.lon_e7, out_on.lon_e7);
    let mut a = *fusion_stats(&off);
    let mut b = *fusion_stats(&on);
    a.network_fusion_owned_bytes = 0;
    b.network_fusion_owned_bytes = 0;
    assert_eq!(format!("{a:?}"), format!("{b:?}"));
    assert_eq!(fusion_adsb_unaccounted(&on), 0);
}

// An addressed plot the fusion's own gate refuses as too far from its track is still the radar's
// sighting of that aircraft: it is recorded as an assignment the tracker did not take, in its place
// in time, and the fusion's counts are those of a run with the record off.
// REQ: OA-TRK-452
#[test]
fn an_addressed_plot_refused_as_too_far_is_recorded_as_not_taken() {
    let (mut on, mut out_on) = fusion(4096);
    let sites = [SITE];
    let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
    let mut off = fusion_new_network(&cfg, &sites).unwrap();
    let mut out_off = output_new(1 << 16);
    for (f, out) in [(&mut on, &mut out_on), (&mut off, &mut out_off)] {
        for k in 0..10i64 {
            fusion_adsb(f, &report(ADDR, k * SEC));
            if k >= 2 {
                // 0.05 degree of latitude, 5.5 km, from where the reports are.
                let mut p = plot_of_aircraft(k * SEC + 400_000_000, ADDR);
                let g = radar_geom(&SITE);
                (p.range_m, p.az_deg) = polar_of(&g, 42.20, -87.9, 20_000.0 * FT_M);
                fusion_plots(f, 0, &[p]);
            }
            fusion_advance(f, k * SEC, out);
        }
    }
    assert!(
        fusion_stats(&on).hard_mismatch >= 5,
        "{:?}",
        fusion_stats(&on)
    );
    let refused: Vec<_> = fusion_check_events(&on)
        .iter()
        .filter_map(|e| match e {
            CheckEvent::Plot { key, how, .. } => Some((*key, *how)),
            CheckEvent::Adsb(_) | CheckEvent::Lone { .. } => None,
        })
        .collect();
    assert_eq!(refused.len() as u64, fusion_stats(&on).hard_mismatch);
    assert!(refused
        .iter()
        .all(|&r| r == (ADDR, HOW_HARD + HOW_UNAPPLIED)));
    assert!(fusion_check_events(&off).is_empty());
    let mut a = *fusion_stats(&off);
    let mut b = *fusion_stats(&on);
    a.network_fusion_owned_bytes = 0;
    b.network_fusion_owned_bytes = 0;
    assert_eq!(format!("{a:?}"), format!("{b:?}"));
}

// Only a direct ADS-B report is checked against the radars: a multilateration, rebroadcast or
// other report reaches the tracker and is not recorded.
// REQ: OA-TRK-452
#[test]
fn a_report_that_is_not_direct_adsb_is_not_recorded() {
    use oa_track_core::source_contract::ReportKind;
    let (mut f, mut out) = fusion(4096);
    for (i, kind) in ReportKind::ALL.into_iter().enumerate() {
        let m = Measurement {
            sensor: kind.sensor(),
            ..report(ADDR + i as u32, SEC)
        };
        fusion_adsb(&mut f, &m);
    }
    fusion_advance(&mut f, 3 * SEC, &mut out);
    let recorded: Vec<u16> = fusion_check_events(&f)
        .iter()
        .filter_map(|e| match e {
            CheckEvent::Adsb(m) => Some(m.sensor),
            CheckEvent::Plot { .. } | CheckEvent::Lone { .. } => None,
        })
        .collect();
    assert_eq!(recorded, [ReportKind::Direct.sensor()]);
}
