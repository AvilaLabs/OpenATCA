//! The fusion written and read back into a fresh one (OA-REG-158). Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::radar::NONE_CODE;
use crate::types::{DEFAULT_CONFIG, M_HAS_VEL};

const NS: i64 = 1_000_000_000;

/// Three radars 30 km apart; the third sends nothing.
fn sites() -> Vec<RadarSite> {
    [(1u16, 0.0, 0.0), (2, 0.0, 0.35), (3, 0.27, 0.0)]
        .into_iter()
        .map(|(sensor, dlat, dlon)| RadarSite {
            lat_deg: 41.98 + dlat,
            lon_deg: -87.91 + dlon,
            height_m: 207.0,
            sigma_range_m: 70.0,
            sigma_az_deg: 0.08,
            range_quantum_m: 0.0,
            alt_quantum_ft: 100,
            period_ns: 4_800_000_000,
            epoch_ns: 0,
            sensor,
        })
        .collect()
}

fn config(sites: &[RadarSite]) -> FusionConfig {
    let mut cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, sites));
    cfg.tracker.max_tracks = 64;
    cfg.log_assign = true;
    cfg.association_forensics = true;
    cfg
}

/// A fusion with every optional part on, set as a run sets it.
fn fusion() -> Fusion {
    let sites = sites();
    let mut f = fusion_new_network(&config(&sites), &sites).unwrap();
    fusion_set_code_apart(&mut f, true);
    fusion_set_addr_adopt(&mut f, true);
    fusion_set_time_align(&mut f, true);
    fusion_enable_check_events(&mut f, 4096);
    fusion_enable_applied(&mut f, 4096);
    fusion_enable_primary_handoff(&mut f);
    f
}

/// One aircraft: flies east at 100 m/s from `north_m` north of the first radar.
struct Craft {
    north_m: f64,
    /// The address its plots carry.
    addr: u32,
    /// The address its ADS-B reports carry, from this second on.
    adsb: Option<(u32, i64)>,
    /// Its plots from this second on.
    from_s: i64,
    /// Range added by the second radar to this aircraft's plots, metres.
    off_m: f64,
}

fn craft(north_m: f64, addr: u32, adsb: Option<(u32, i64)>, from_s: i64, off_m: f64) -> Craft {
    Craft {
        north_m,
        addr,
        adsb,
        from_s,
        off_m,
    }
}

/// Known by both, radar only with an address, radar only without, an address that appears later,
/// one the second radar places wrong, and one that starts just before the cut.
fn traffic() -> [Craft; 6] {
    [
        craft(20_000.0, 0xA1_0001, Some((0xA1_0001, 0)), 0, 0.0),
        craft(32_000.0, 0xA1_0002, None, 0, 0.0),
        craft(44_000.0, NO_ADDR, None, 0, 0.0),
        craft(56_000.0, NO_ADDR, Some((0xA1_0004, 36)), 0, 0.0),
        craft(68_000.0, 0xA1_0005, Some((0xA1_0005, 0)), 0, 2_500.0),
        craft(80_000.0, NO_ADDR, None, 20, 0.0),
    ]
}

fn lat_lon(c: &Craft, t_s: f64) -> (f64, f64) {
    let site = sites()[0];
    let frame = oa_geo::aeqd::frame_new(site.lat_deg, site.lon_deg);
    oa_geo::aeqd::unproject(&frame, 10_000.0 + 100.0 * t_s, c.north_m).unwrap()
}

/// What arrives in second `s`: each radar's plots of the scan instants in it, and the reports.
fn feed(f: &mut Fusion, s: i64) {
    for (radar, site) in sites().iter().enumerate().take(2) {
        let mut plots = Vec::new();
        for c in traffic().iter().filter(|c| s >= c.from_s) {
            let t_ns = s * NS + 100_000_000 * (radar as i64 + 1);
            // Every fifth second, so about one plot a scan.
            if s % 5 != radar as i64 {
                continue;
            }
            let (lat, lon) = lat_lon(c, t_ns as f64 / 1e9);
            let (range_m, az_deg) = polar_of(&radar_geom(site), lat, lon, 20_000.0 * FT_M);
            plots.push(RadarPlot {
                time_ns: t_ns,
                range_m: range_m + if radar == 1 { c.off_m } else { 0.0 },
                az_deg,
                alt_ft: 20_000,
                addr: c.addr,
                label: NO_ADDR,
                // One aircraft changes its code under way.
                mode_a: if c.addr == 0xA1_0002 && s >= 40 {
                    0o2222
                } else {
                    0o1111
                },
                primary_only: false,
            });
        }
        // A return of nothing known, for the handoff.
        if s % 5 == radar as i64 {
            plots.push(RadarPlot {
                time_ns: s * NS + 500_000_000,
                range_m: 90_000.0 + s as f64,
                az_deg: 200.0,
                alt_ft: NONE_ALT,
                addr: NO_ADDR,
                label: NO_ADDR,
                mode_a: NONE_CODE,
                primary_only: true,
            });
        }
        fusion_plots(f, radar, &plots);
    }
    for c in &traffic() {
        let Some((addr, from)) = c.adsb else { continue };
        if s < from {
            continue;
        }
        let (lat, lon) = lat_lon(c, s as f64);
        fusion_adsb(
            f,
            &Measurement {
                toa_ns: s * NS,
                pos_cov_m2: [100.0, 0.0, 100.0],
                vel_cov_m2s2: [1.0, 0.0, 1.0],
                vel_east_mps: 100.0,
                vel_north_mps: 0.0,
                lat_e7: (lat * 1e7).round() as i32,
                lon_e7: (lon * 1e7).round() as i32,
                alt_ft: 20_000,
                vrate_fpm: 0,
                addr,
                alt_quant_ft: 25,
                sensor: 7,
                ident: 0o1111,
                flags: M_HAS_VEL,
                category: 0,
                vel_lag_s: 0.0,
            },
        );
    }
}

/// Second `s` of the run. The advance stays four seconds behind, so that plots and reports wait in
/// the queues.
fn step(f: &mut Fusion, s: i64) -> TrackOutput {
    feed(f, s);
    let mut out = output_new(1 << 12);
    fusion_advance(f, (s - 4).max(0) * NS, &mut out);
    out
}

fn bytes(f: &Fusion) -> Vec<u8> {
    let mut enc = Enc::new();
    fusion_encode(f, &mut enc).unwrap();
    enc.bytes
}

fn read(into: &mut Fusion, bytes: &[u8]) -> Result<(), CodecError> {
    let mut dec = Dec::new(bytes);
    fusion_decode(into, &mut dec)?;
    dec.finish()
}

fn written_at_30_s() -> Fusion {
    let mut f = fusion();
    for s in 0..30 {
        step(&mut f, s);
    }
    f
}

// REQ: OA-REG-158
#[test]
fn a_fusion_read_back_does_what_the_written_one_does() {
    let mut f = written_at_30_s();
    // Derivation: the advance stands at 25 s, so the plots at 25.1 and 26.2 s and the reports
    // from 25 s wait; the last aircraft has had one plot from each radar, at 20.1 and 21.2 s.
    assert!(!f.pend_adsb.is_empty() && !f.pend_plots.is_empty());
    assert!(!f.cands.is_empty() && !f.tracks.is_empty() && !f.keyinfo.is_empty());
    assert!(!f.log.t_ns.is_empty() && !f.forensics.t_ns.is_empty());
    assert!(!fusion_check_events(&f).is_empty() && !fusion_applied(&f).0.is_empty());
    assert!(f.split.as_ref().is_some_and(|s| !s.table.is_empty()));
    let written = bytes(&f);
    let mut back = fusion();
    read(&mut back, &written).unwrap();
    assert!(bytes(&back) == written);
    for s in 30..90 {
        assert!(step(&mut back, s) == step(&mut f, s), "rows at {s} s");
        assert!(bytes(&back) == bytes(&f), "state at {s} s");
    }
    assert_eq!(*fusion_stats(&back), *fusion_stats(&f));
    // Each plot that waited at the cut was judged, and once.
    assert_eq!(fusion_plots_unaccounted(&back), 0);
}

// REQ: OA-REG-158
#[test]
fn a_reader_made_or_set_otherwise_refuses_by_name() {
    let written = bytes(&written_at_30_s());
    type Change = fn(&mut Fusion);
    let cases: [(&str, Change); 16] = [
        ("fusion.profile", |f| f.network_profile = false),
        ("fusion.sites", |f| f.sites.truncate(2)),
        ("fusion.sensor", |f| f.sites[1].sensor = 9),
        ("fusion.radar_period", |f| f.sites[2].period_ns += 1),
        ("fusion.config", |f| f.cfg.hold_ambiguous = false),
        ("fusion.code_apart", |f| fusion_set_code_apart(f, false)),
        ("fusion.late_work_max", |f| fusion_set_late_work_max(f, 5)),
        ("fusion.split", |f| fusion_set_radar_split(f, false, false)),
        ("fusion.split_free_plots", |f| {
            fusion_set_radar_split(f, true, true)
        }),
        ("split.near_chi2", |f| fusion_set_split_near_chi2(f, 600.0)),
        ("fusion.adopt", |f| fusion_set_addr_adopt(f, false)),
        ("fusion.time_align", |f| fusion_set_time_align(f, false)),
        ("fusion.check_events", |f| {
            fusion_enable_check_events(f, 8192)
        }),
        ("fusion.applied", |f| fusion_enable_applied(f, 0)),
        ("fusion.applied", |f| fusion_enable_applied(f, 8192)),
        ("fusion.handoff", |f| f.handoff = None),
    ];
    for (field, change) in cases {
        let mut into = fusion();
        change(&mut into);
        assert_eq!(
            read(&mut into, &written),
            Err(CodecError::BadValue(field)),
            "{field}"
        );
    }
    assert!(read(&mut fusion(), &written[..written.len() - 1]).is_err());
}

// REQ: OA-REG-158
#[test]
fn a_table_over_the_readers_bound_is_refused_by_the_writer() {
    type Change = fn(&mut Fusion);
    let cases: [(&str, Change); 5] = [
        ("fusion.pending_reports", |f| f.pending_max = 0),
        ("fusion.reg_history", |f| {
            f.reg_hist[0].push(reg_sample(&f.reg[0], 0));
            f.reg_history_max = 0;
        }),
        ("fusion.radar_tracks", |f| f.track_rec_max = 0),
        ("fusion.assign_log", |f| {
            f.log.t_ns.resize(ASSIGN_LOG_MAX + 1, 0)
        }),
        ("fusion.forensics", |f| f.forensics.max_rows = 0),
    ];
    for (field, change) in cases {
        let mut f = written_at_30_s();
        change(&mut f);
        let refused = fusion_encode(&f, &mut Enc::new());
        assert_eq!(refused, Err(CodecError::BadValue(field)), "{field}");
    }
}

// A radar number past the sites, or a way past a set's, would be an index out of range later.
// REQ: OA-REG-158
#[test]
fn a_number_past_the_sites_or_the_ways_is_refused_by_name() {
    type Change = fn(&mut Fusion);
    let cases: [(&str, Change); 4] = [
        ("fusion.cand_radar", |f| f.cands[0].radar = 3),
        ("fusion.cand_radar", |f| f.cands[0].n = 5),
        ("fusion.track_radar", |f| f.tracks[0].radar = 3),
        ("fusion.seen_way", |f| {
            f.seen_plots.next[0] = SEEN_WAYS as u8
        }),
    ];
    for (field, change) in cases {
        let mut f = written_at_30_s();
        change(&mut f);
        assert_eq!(
            read(&mut fusion(), &bytes(&f)),
            Err(CodecError::BadValue(field)),
            "{field}"
        );
    }
}

/// A part read from `bytes` and written again gives those bytes.
fn same_again<T>(
    part: &mut T,
    bytes: Vec<u8>,
    read: fn(&mut T, &mut Dec<'_>) -> Result<(), CodecError>,
    write: fn(&T, &mut Enc) -> Result<(), CodecError>,
) {
    let mut dec = Dec::new(&bytes);
    read(part, &mut dec).unwrap();
    dec.finish().unwrap();
    let mut enc = Enc::new();
    write(part, &mut enc).unwrap();
    assert!(enc.bytes == bytes);
}

// The tables a short run leaves empty: each with an entry of values that all differ.
// REQ: OA-REG-158
#[test]
fn every_row_of_the_adoption_and_handoff_tables_comes_back() {
    let mut f = fusion();
    let mut enc = Enc::new();
    // Pairs, offers, log, renames, then the scans and reads left.
    enc.usize(1);
    ((1u32, 2u32), 3u8).write(&mut enc);
    (4i64, 5i64).write(&mut enc);
    enc.usize(1);
    (6u32, 7u32).write(&mut enc);
    enc.i64(8);
    enc.usize(1);
    (9i64, 1u8, 10u32, 11u32).write(&mut enc);
    ((12u16, 13i64), 14i64).write(&mut enc);
    enc.usize(1);
    (15u32, 16u32).write(&mut enc);
    (17usize, 18usize).write(&mut enc);
    let adopt = f.adopt.as_mut().unwrap();
    same_again(adopt, enc.bytes, |a, d| a.read(d), |a, e| a.write(e));

    let mut enc = Enc::new();
    // The plots lost, the plots ready, then the plots held.
    enc.u64(1);
    enc.usize(1);
    (2u16, 3i64, 4.0f64, 5.0f64).write(&mut enc);
    enc.usize(1);
    (6u16, 7i64, 8.0f64, 9.0f64).write(&mut enc);
    (10i64, 11i32, 12i32, true).write(&mut enc);
    let handoff = f.handoff.as_mut().unwrap();
    same_again(handoff, enc.bytes, |h, d| h.read(d), |h, e| h.write(e));
}

// REQ: OA-REG-158
#[test]
fn every_kind_of_record_comes_back_and_an_unknown_kind_is_refused() {
    let altitude = ReportedAltitude {
        alt_ft: 3,
        vrate_fpm: 4,
    };
    let changes = [
        TrackChange::Began { key: 1, at_ns: 2 },
        TrackChange::Moved { key: 1, at_ns: 2 },
        TrackChange::ClockStepped { back: true },
        TrackChange::Plotted { key: 1, at_ns: 2 },
        TrackChange::Taken {
            key: 1,
            at_ns: 2,
            altitude,
        },
        TrackChange::Applied(AppliedReport {
            key: 5,
            source: AppliedSource::Adsb(6),
            at_ns: 7,
            lat_e7: 8,
            lon_e7: 9,
            low_quality: true,
            altitude,
        }),
    ];
    for change in changes {
        let mut enc = Enc::new();
        change.write(&mut enc);
        assert_eq!(TrackChange::read(&mut Dec::new(&enc.bytes)), Ok(change));
    }
    // The kind 9, which none of the three has.
    let mut unknown = [0u8; 32];
    unknown[0] = 9;
    assert_eq!(
        TrackChange::read(&mut Dec::new(&unknown)),
        Err(CodecError::UnknownTag("track change", 9))
    );
    assert_eq!(
        AppliedSource::read(&mut Dec::new(&unknown)),
        Err(CodecError::UnknownTag("applied source", 9))
    );
    assert_eq!(
        CheckEvent::read(&mut Dec::new(&unknown)).err(),
        Some(CodecError::UnknownTag("check event", 9))
    );
}
