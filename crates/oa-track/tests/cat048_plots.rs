//! CAT048 target reports to radar plots (`oa_track::cat048`): exact unit conversion, a round
//! trip against the `oa-sensorsim` encoder, every refusal at its boundary, the midnight wrap and
//! the counts. Records are built by hand here (own FSPEC writer), so expected bytes do not come
//! from the code under test.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_adsb::{reports_push, Reports, ROW_EMPTY};
use oa_asterix::{decode_block_at, encode_block, Block, ErrorKind};
use oa_sensorsim::geom::offset_geodesic_deg;
use oa_sensorsim::plots::{
    plots_len, plots_row, to_cat048, KIND_FALSE, KIND_FRUIT, KIND_GHOST, KIND_RING, KIND_TRUE,
    NONE_ADDR, NONE_ALT, NONE_CODE,
};
use oa_sensorsim::profile::*;
use oa_sensorsim::radar::{simulate_radar, RadarSite as SimSite};
use oa_track::cat048::*;
use oa_track::radar::{RadarSite, NONE_ALT as P_NONE_ALT, NONE_CODE as P_NONE_CODE};
use oa_track::types::{NO_ADDR, TIME_LIMIT_NS};
use oa_truth::{build_truth, DEFAULT_CONFIG};

const DAY: i64 = 86_400_000_000_000;
const TICK: i64 = TOD_COUNT_NS;

fn site(sensor: u16) -> RadarSite {
    RadarSite {
        lat_deg: 41.0,
        lon_deg: -88.0,
        height_m: 30.0,
        sigma_range_m: 70.0,
        sigma_az_deg: 0.08,
        range_quantum_m: 0.0,
        alt_quantum_ft: 100,
        period_ns: 4_800_000_000,
        epoch_ns: 1_700_000_000_000_000_000,
        sensor,
    }
}

fn spec(sac: u8, sic: u8, sensor: u16) -> SiteSpec {
    SiteSpec {
        sac,
        sic,
        site: site(sensor),
    }
}

fn table() -> RadarSiteTable {
    RadarSiteTable::new(&[spec(7, 9, 5), spec(7, 10, 11)]).unwrap()
}

// ---- a second, independent block builder ----

fn fspec(frns: &[u8]) -> Vec<u8> {
    let top = *frns.iter().max().unwrap() as usize;
    let n = (top - 1) / 7 + 1;
    let mut v = vec![0u8; n];
    for &f in frns {
        let i = f as usize - 1;
        v[i / 7] |= 0x80 >> (i % 7);
    }
    for b in v.iter_mut().take(n - 1) {
        *b |= 1;
    }
    v
}

/// What a record carries; `None` leaves the item out.
#[derive(Clone, Copy)]
struct R {
    sac: u8,
    sic: u8,
    tod: Option<u32>,
    polar: Option<(u16, u16)>,
    /// (V, G, L, code)
    mode_a: Option<(bool, bool, bool, u16)>,
    /// (V, G, raw 14-bit)
    fl: Option<(bool, bool, i16)>,
    addr: Option<u32>,
    cart: Option<(i16, i16)>,
}

fn r(tod: Option<u32>, polar: Option<(u16, u16)>) -> R {
    R {
        sac: 7,
        sic: 9,
        tod,
        polar,
        mode_a: None,
        fl: None,
        addr: None,
        cart: None,
    }
}

fn good() -> R {
    r(Some(0), Some((1000, 16384)))
}

fn record(x: &R) -> Vec<u8> {
    let mut frns = vec![1u8];
    let mut body = vec![x.sac, x.sic];
    if let Some(t) = x.tod {
        frns.push(2);
        body.extend_from_slice(&t.to_be_bytes()[1..]);
    }
    if let Some((rho, theta)) = x.polar {
        frns.push(4);
        body.extend_from_slice(&rho.to_be_bytes());
        body.extend_from_slice(&theta.to_be_bytes());
    }
    if let Some((v, g, l, c)) = x.mode_a {
        frns.push(5);
        let w = u16::from(v) << 15 | u16::from(g) << 14 | u16::from(l) << 13 | c;
        body.extend_from_slice(&w.to_be_bytes());
    }
    if let Some((v, g, raw)) = x.fl {
        frns.push(6);
        let w = u16::from(v) << 15 | u16::from(g) << 14 | (raw as u16 & 0x3FFF);
        body.extend_from_slice(&w.to_be_bytes());
    }
    if let Some(a) = x.addr {
        frns.push(8);
        body.extend_from_slice(&a.to_be_bytes()[1..]);
    }
    if let Some((cx, cy)) = x.cart {
        frns.push(12);
        body.extend_from_slice(&cx.to_be_bytes());
        body.extend_from_slice(&cy.to_be_bytes());
    }
    let mut v = fspec(&frns);
    v.extend_from_slice(&body);
    v
}

fn block(recs: &[R]) -> Vec<u8> {
    let body: Vec<u8> = recs.iter().flat_map(record).collect();
    let mut v = vec![48];
    v.extend_from_slice(&((3 + body.len()) as u16).to_be_bytes());
    v.extend_from_slice(&body);
    v
}

/// The clock at `tod` counts after the midnight that starts the day of `day_ns`.
fn clock(tod: u32) -> i64 {
    19_000 * DAY + i64::from(tod) * TICK
}

fn run(recs: &[R], win: &SessionWindow, cap: usize) -> (Cat048Counts, Vec<SensorPlot>) {
    run_bytes(&block(recs), win, cap)
}

fn run_bytes(b: &[u8], win: &SessionWindow, cap: usize) -> (Cat048Counts, Vec<SensorPlot>) {
    let mut out = vec![SensorPlot::EMPTY; cap];
    let c = cat048_to_plots(b, &table(), win, &mut out);
    (c, out)
}

fn wide() -> SessionWindow {
    SessionWindow::new(clock(0), DAY / 2 - 1).unwrap()
}

fn assert_accounted(c: &Cat048Counts) {
    assert_eq!(
        c.records,
        c.plots
            + c.unknown_source
            + c.missing_position
            + c.missing_time
            + c.out_of_range
            + c.outside_window
            + c.output_full
    );
}

// ---- units ----

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn every_range_azimuth_and_flight_level_count_converts_exactly() {
    for rho in 0..=u16::MAX {
        assert_eq!(range_m_of(rho), f64::from(rho) * 1852.0 / 256.0, "{rho}");
    }
    for theta in 0..=u16::MAX {
        assert_eq!(
            az_deg_of(theta),
            f64::from(theta) * 360.0 / 65536.0,
            "{theta}"
        );
    }
    for raw in -8192..=8191i16 {
        assert_eq!(alt_ft_of(raw), i32::from(raw) * 25, "{raw}");
    }
    assert_eq!(range_m_of(1), 7.234375);
    assert_eq!(az_deg_of(1), 0.0054931640625);
    assert_eq!(alt_ft_of(-1), -25);
}

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn a_record_becomes_the_plot_with_every_field_converted() {
    let x = R {
        mode_a: Some((false, false, true, 0o1234)),
        fl: Some((false, false, 1320)),
        addr: Some(0xABCDEF),
        ..r(Some(11_059_199), Some((2560, 49152)))
    };
    let win = SessionWindow::new(clock(11_059_199), 0).unwrap();
    let (c, out) = run(&[x], &win, 1);
    assert_eq!(c.plots, 1);
    assert_eq!(out[0].sensor, 5);
    let p = out[0].plot;
    assert_eq!(p.range_m, 18_520.0);
    assert_eq!(p.az_deg, 270.0);
    assert_eq!(p.alt_ft, 33_000);
    assert_eq!(p.mode_a, 0o1234);
    assert_eq!(p.addr, 0xABCDEF);
    assert_eq!(p.label, NO_ADDR);
    assert_eq!(p.time_ns, clock(11_059_199));
    assert_eq!(c.mode_a_unusable + c.altitude_unusable, 0);
}

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn absent_codes_stay_absent_and_a_second_radar_is_routed_to_its_sensor() {
    let b = R { sic: 10, ..good() };
    let (c, out) = run(&[good(), b], &wide(), 4);
    assert_eq!((c.records, c.plots), (2, 2));
    assert_eq!((out[0].sensor, out[1].sensor), (5, 11));
    for o in &out[..2] {
        assert_eq!(o.plot.alt_ft, P_NONE_ALT);
        assert_eq!(o.plot.mode_a, P_NONE_CODE);
        assert_eq!(o.plot.addr, NO_ADDR);
    }
    assert_eq!(out[2], SensorPlot::EMPTY);
}

// ---- garbled and invalid codes ----

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn a_garbled_or_unvalidated_code_is_not_copied_and_is_counted() {
    for (v, g, kept) in [
        (false, false, true),
        (true, false, false),
        (false, true, false),
        (true, true, false),
    ] {
        let x = R {
            mode_a: Some((v, g, false, 0o4321)),
            fl: Some((v, g, 100)),
            ..good()
        };
        let (c, out) = run(&[x], &wide(), 1);
        assert_eq!(c.plots, 1);
        let p = out[0].plot;
        assert_eq!(p.mode_a, if kept { 0o4321 } else { P_NONE_CODE }, "{v} {g}");
        assert_eq!(p.alt_ft, if kept { 2500 } else { P_NONE_ALT }, "{v} {g}");
        assert_eq!(c.mode_a_unusable, u64::from(!kept));
        assert_eq!(c.altitude_unusable, u64::from(!kept));
    }
    // A garbled code does not touch the other code, and the L bit alone is not a refusal.
    let x = R {
        mode_a: Some((false, true, false, 0o4321)),
        fl: Some((false, false, 100)),
        ..good()
    };
    let (c, out) = run(&[x], &wide(), 1);
    assert_eq!((c.mode_a_unusable, c.altitude_unusable), (1, 0));
    assert_eq!(
        (out[0].plot.mode_a, out[0].plot.alt_ft),
        (P_NONE_CODE, 2500)
    );
    let x = R {
        mode_a: Some((false, false, true, 0o4321)),
        fl: Some((false, true, 100)),
        ..good()
    };
    let (c, out) = run(&[x], &wide(), 1);
    assert_eq!((c.mode_a_unusable, c.altitude_unusable), (0, 1));
    assert_eq!(
        (out[0].plot.mode_a, out[0].plot.alt_ft),
        (0o4321, P_NONE_ALT)
    );
}

// ---- refusals ----

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn an_unknown_sac_or_sic_is_refused_and_counted() {
    let recs = [
        R { sac: 8, ..good() },
        R { sic: 11, ..good() },
        R {
            sac: 8,
            sic: 10,
            ..good()
        },
        R {
            sac: 7,
            sic: 10,
            ..good()
        },
    ];
    let (c, out) = run(&recs, &wide(), 4);
    assert_eq!((c.records, c.unknown_source, c.plots), (4, 3, 1));
    assert_eq!(out[0].sensor, 11);
    assert_accounted(&c);
}

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn a_record_without_a_position_or_a_time_is_refused_and_counted() {
    let recs = [
        r(Some(0), None),
        R {
            cart: Some((10, 10)),
            ..r(Some(0), None)
        },
        r(None, Some((1000, 0))),
        r(None, None),
    ];
    // The last record has neither item: it needs one more item to be a record at all.
    let recs = [
        recs[0],
        recs[1],
        recs[2],
        R {
            cart: Some((1, 1)),
            ..recs[3]
        },
    ];
    let (c, _) = run(&recs, &wide(), 4);
    assert_eq!((c.records, c.plots), (4, 0));
    assert_eq!((c.missing_position, c.missing_time), (3, 1));
    assert_accounted(&c);
}

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn a_time_of_day_past_the_last_count_of_a_day_is_out_of_range() {
    let win = SessionWindow::new(clock(11_059_199), 10 * TICK).unwrap();
    let (c, out) = run(
        &[
            r(Some(11_059_199), Some((1000, 0))),
            r(Some(11_059_200), Some((1000, 0))),
            r(Some(0xFF_FFFF), Some((1000, 0))),
        ],
        &win,
        3,
    );
    assert_eq!((c.plots, c.out_of_range, c.outside_window), (1, 2, 0));
    assert_eq!(out[0].plot.time_ns, clock(11_059_199));
}

// REQ: OA-TRK-030, OA-TRK-415
#[test]
fn the_plot_range_limits_are_refused_just_outside_and_kept_at_the_limit() {
    // 69 counts is 499.2 m (under the 500 m of the cone of silence), 70 is 506.4 m.
    let recs = [
        r(Some(0), Some((69, 0))),
        r(Some(0), Some((70, 0))),
        r(Some(0), Some((0, 0))),
        r(Some(0), Some((u16::MAX, 0))),
    ];
    let (c, out) = run(&recs, &wide(), 4);
    assert_eq!((c.plots, c.out_of_range), (2, 2));
    assert_eq!(out[0].plot.range_m, 506.40625);
    assert_eq!(out[1].plot.range_m, 65535.0 * 463.0 / 64.0);
}

// REQ: OA-TRK-030, OA-TRK-415
#[test]
fn the_plot_altitude_limits_are_refused_just_outside_and_kept_at_the_limit() {
    let at = |raw: i16| R {
        fl: Some((false, false, raw)),
        ..good()
    };
    // 4000 counts is 100 000 ft and -80 is -2 000 ft; one count further is out.
    let recs = [at(4000), at(4001), at(-80), at(-81), at(8191), at(-8192)];
    let (c, out) = run(&recs, &wide(), 6);
    assert_eq!((c.plots, c.out_of_range), (2, 4));
    assert_eq!((out[0].plot.alt_ft, out[1].plot.alt_ft), (100_000, -2_000));
    assert_accounted(&c);
}

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn a_time_outside_the_window_is_refused_at_the_edge_in_both_directions() {
    let w = 100 * TICK;
    let win = SessionWindow::new(clock(5_000_000), w).unwrap();
    let t = |tod: u32| r(Some(tod), Some((1000, 0)));
    let recs = [
        t(5_000_000),
        t(5_000_100),
        t(5_000_101),
        t(4_999_900),
        t(4_999_899),
    ];
    let (c, out) = run(&recs, &win, 5);
    assert_eq!((c.plots, c.outside_window, c.out_of_range), (3, 2, 0));
    assert_eq!(out[1].plot.time_ns, clock(5_000_100));
    assert_eq!(out[2].plot.time_ns, clock(4_999_900));
    assert_accounted(&c);
    // A zero window takes the clock's own instant and nothing else.
    let win = SessionWindow::new(clock(5_000_000), 0).unwrap();
    let (c, _) = run(&recs, &win, 5);
    assert_eq!((c.plots, c.outside_window), (1, 4));
}

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn a_full_output_refuses_the_rest_and_counts_them() {
    let recs = [good(), good(), good()];
    let (c, out) = run(&recs, &wide(), 2);
    assert_eq!((c.records, c.plots, c.output_full), (3, 2, 1));
    assert_ne!(out[1], SensorPlot::EMPTY);
    let (c, _) = run(&recs, &wide(), 3);
    assert_eq!((c.plots, c.output_full), (3, 0));
    let (c, _) = run(&recs, &wide(), 0);
    assert_eq!((c.plots, c.output_full), (0, 3));
    assert_accounted(&c);
    // A record refused for another reason is not "output full".
    let recs = [good(), R { sac: 9, ..good() }, good()];
    let (c, _) = run(&recs, &wide(), 1);
    assert_eq!((c.plots, c.unknown_source, c.output_full), (1, 1, 1));
}

// REQ: OA-AST-004, OA-TRK-415
#[test]
fn a_malformed_block_is_counted_with_the_decoders_error_and_ends_the_pass() {
    let ok = block(&[good()]);
    let mut bad = block(&[good(), good()]);
    bad.truncate(bad.len() - 1);
    let mut b = ok.clone();
    b.extend_from_slice(&bad);
    let (c, out) = run_bytes(&b, &wide(), 8);
    let err = decode_block_at(&b[ok.len()..], ok.len()).unwrap_err();
    assert_eq!(c.malformed, Some(err));
    assert_eq!(err.kind, ErrorKind::BlockLengthExceedsInput);
    assert_eq!(c.malformed_blocks, 1);
    assert_eq!(c.malformed_bytes_unread, bad.len() as u64);
    assert_eq!((c.records, c.plots), (1, 1));
    assert_ne!(out[0], SensorPlot::EMPTY);
    assert_eq!(out[1], SensorPlot::EMPTY);
    // A bad block in the middle ends the pass: the good block after it is not read.
    let mut b = ok.clone();
    b.extend_from_slice(&[48, 0, 2]);
    b.extend_from_slice(&ok);
    let (c, _) = run_bytes(&b, &wide(), 8);
    assert_eq!(c.malformed.unwrap().kind, ErrorKind::BlockLengthBelowHeader);
    assert_eq!((c.records, c.plots), (1, 1));
    assert_eq!(c.malformed_bytes_unread, (3 + ok.len()) as u64);
    // Nothing but garbage.
    let (c, _) = run_bytes(&[0x30, 0x00], &wide(), 1);
    assert_eq!(
        (c.malformed_blocks, c.malformed_bytes_unread, c.records),
        (1, 2, 0)
    );
    assert!(c.malformed.is_some());
    // An empty input is not malformed.
    assert_eq!(run_bytes(&[], &wide(), 1).0, Cat048Counts::default());
}

// REQ: OA-AST-004, OA-TRK-415
#[test]
fn other_categories_are_counted_and_skipped_and_blocks_run_back_to_back() {
    let c21 = encode_block(&Block::Cat021(vec![
        oa_asterix::cat021::Cat021::default();
        2
    ]))
    .unwrap();
    let mut b = block(&[good()]);
    b.extend_from_slice(&c21);
    b.extend_from_slice(&block(&[good(), good()]));
    let (c, _) = run_bytes(&b, &wide(), 8);
    assert_eq!((c.records, c.plots, c.other_category_records), (3, 3, 2));
    assert_eq!(c.malformed_blocks, 0);
    let c62 = encode_block(&Block::Cat062(vec![oa_asterix::cat062::Cat062::default()])).unwrap();
    let (c, _) = run_bytes(&c62, &wide(), 8);
    assert_eq!((c.records, c.other_category_records), (0, 1));
}

// ---- midnight ----

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn the_time_of_day_is_placed_on_the_day_nearest_the_clock_across_midnight() {
    let w = 60 * 128; // 60 s in counts
    let day = 19_000 * DAY;
    // Clock 5 s after midnight; a plot at 23:59:55 is on the day before.
    let win = SessionWindow::new(day + 5 * 128 * TICK, w as i64 * TICK).unwrap();
    assert_eq!(win.resolve(86_395 * 128), Some(day - 5 * 128 * TICK));
    // 60 s before the clock is the edge: 23:59:05; one count earlier is out.
    assert_eq!(win.resolve(86_345 * 128), Some(day - 55 * 128 * TICK));
    assert_eq!(win.resolve(86_345 * 128 - 1), None);
    assert_eq!(win.resolve(65 * 128), Some(day + 65 * 128 * TICK));
    assert_eq!(win.resolve(65 * 128 + 1), None);
    // Clock 5 s before midnight; a plot at 00:00:05 is on the day after.
    let win = SessionWindow::new(day + DAY - 5 * 128 * TICK, w as i64 * TICK).unwrap();
    assert_eq!(win.resolve(5 * 128), Some(day + DAY + 5 * 128 * TICK));
    assert_eq!(win.resolve(86_395 * 128), Some(day + DAY - 5 * 128 * TICK));
    assert_eq!(win.resolve(60 * 128 + 5 * 128 - 5 * 128 + 1), None);
    // Before the Unix epoch the day still floors toward the earlier midnight.
    let win = SessionWindow::new(-5 * 128 * TICK, w as i64 * TICK).unwrap();
    assert_eq!(win.resolve(86_395 * 128), Some(-5 * 128 * TICK));
    assert_eq!(win.resolve(5 * 128), Some(5 * 128 * TICK));
    // Through the adapter.
    let win = SessionWindow::new(day + 5 * 128 * TICK, w as i64 * TICK).unwrap();
    let (c, out) = run(&[r(Some(86_395 * 128), Some((1000, 0)))], &win, 1);
    assert_eq!(c.plots, 1);
    assert_eq!(out[0].plot.time_ns, day - 5 * 128 * TICK);
}

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn the_session_window_refuses_what_would_be_ambiguous() {
    assert!(SessionWindow::new(0, 0).is_ok());
    assert_eq!(SessionWindow::new(0, -1), Err(Cat048Error::BadWindow));
    assert!(SessionWindow::new(0, DAY / 2 - 1).is_ok());
    assert_eq!(SessionWindow::new(0, DAY / 2), Err(Cat048Error::BadWindow));
    assert!(SessionWindow::new(TIME_LIMIT_NS, 0).is_ok());
    assert!(SessionWindow::new(-TIME_LIMIT_NS, 0).is_ok());
    assert_eq!(
        SessionWindow::new(TIME_LIMIT_NS + 1, 0),
        Err(Cat048Error::BadWindow)
    );
    assert_eq!(
        SessionWindow::new(-TIME_LIMIT_NS - 1, 0),
        Err(Cat048Error::BadWindow)
    );
    assert_eq!(SessionWindow::new(i64::MIN, 0), Err(Cat048Error::BadWindow));
    // A clock at the limit resolves without overflow.
    let w = SessionWindow::new(TIME_LIMIT_NS, DAY / 2 - 1).unwrap();
    let _ = w.resolve(0);
    let _ = w.resolve(TOD_COUNTS_PER_DAY - 1);
    assert_eq!(w.resolve(TOD_COUNTS_PER_DAY), None);
}

// ---- the site table ----

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn the_site_table_refuses_duplicates_bad_sites_and_too_many() {
    let t = table();
    assert_eq!((t.len(), t.is_empty()), (2, false));
    assert_eq!(t.find(7, 10).unwrap().sensor, 11);
    assert!(t.find(7, 11).is_none() && t.find(8, 9).is_none() && t.find(0, 0).is_none());
    let e = RadarSiteTable::new(&[]).unwrap();
    assert_eq!((e.len(), e.is_empty()), (0, true));
    assert!(e.find(0, 0).is_none());
    // A duplicate SAC/SIC is refused whichever of the two is later, and a lone SAC or SIC match
    // is not a duplicate.
    assert_eq!(
        RadarSiteTable::new(&[spec(1, 2, 1), spec(1, 2, 2)]),
        Err(Cat048Error::DuplicateSource)
    );
    assert!(RadarSiteTable::new(&[spec(1, 2, 1), spec(1, 3, 2), spec(2, 2, 3)]).is_ok());
    assert_eq!(
        RadarSiteTable::new(&[spec(1, 2, 1), spec(1, 3, 2), spec(1, 2, 3)]),
        Err(Cat048Error::DuplicateSource)
    );
    assert_eq!(
        RadarSiteTable::new(&[spec(1, 2, 4), spec(1, 3, 4)]),
        Err(Cat048Error::DuplicateSensor)
    );
    let mut bad = spec(1, 2, 1);
    bad.site.lat_deg = 90.0;
    assert!(matches!(
        RadarSiteTable::new(&[bad]),
        Err(Cat048Error::BadSite(_))
    ));
    let many = |n: usize| -> Vec<SiteSpec> {
        (0..n)
            .map(|i| spec((i / 256) as u8, (i % 256) as u8, i as u16))
            .collect()
    };
    let full = RadarSiteTable::new(&many(MAX_RADAR_SITES)).unwrap();
    assert_eq!(full.len(), MAX_RADAR_SITES);
    assert_eq!(full.find(0, 255).unwrap().sensor, 255);
    let over = (0..=MAX_RADAR_SITES)
        .map(|i| spec((i / 256) as u8, (i % 256) as u8, i as u16))
        .collect::<Vec<_>>();
    assert_eq!(RadarSiteTable::new(&over), Err(Cat048Error::TooManySites));
}

// ---- round trip against the encoder ----

fn straight_track(r: &mut Reports, addr: u32, from: (f64, f64), v: (f64, f64), alt_ft: i32) {
    let t0 = 1_700_000_000_000_000_000i64;
    for k in 0..=120i32 {
        let t = f64::from(k);
        let (lat, lon) = offset_geodesic_deg(from.0, from.1, v.0 * t, v.1 * t).unwrap();
        let mut row = ROW_EMPTY;
        row.icao = addr;
        row.time_ns = t0 + i64::from(k) * 1_000_000_000;
        row.lat_e7 = (lat * 1e7).round() as i32;
        row.lon_e7 = (lon * 1e7).round() as i32;
        row.baro_alt_ft = alt_ft;
        row.nic = 8;
        row.nac_p = 10;
        row.sil = 3;
        row.version = 2;
        row.source = 0;
        reports_push(r, &row);
    }
}

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn sensorsims_cat048_for_each_profile_decodes_to_the_encoders_quantised_values() {
    let t0 = 1_700_000_000_000_000_000i64;
    let mut reports = Reports::default();
    straight_track(&mut reports, 0xA00001, (41.3, -87.5), (150.0, 40.0), 33_000);
    straight_track(
        &mut reports,
        0xA00002,
        (40.6, -88.6),
        (-120.0, 90.0),
        12_375,
    );
    straight_track(&mut reports, 0xA00003, (41.5, -88.4), (60.0, -140.0), 4_325);
    let truth = build_truth(&reports, &DEFAULT_CONFIG).unwrap().0;
    let win = SessionWindow::new(t0 + 60_000_000_000, 3_600_000_000_000).unwrap();
    let mut total = 0;
    let mut with_addr = 0;
    for prof in PROFILES {
        let prof = RadarProfile {
            pd: 1.0,
            pd_mode_a: 1.0,
            pd_alt: 1.0,
            false_rate: 0.0,
            split_rate: 0.0,
            ..prof
        };
        let s = SimSite {
            lat_deg: 41.0,
            lon_deg: -88.0,
            height_m: 30.0,
            rotation_period_s: SCAN_TERMINAL_S,
            initial_az_deg: 10.0,
            epoch_ns: t0,
            coverage_range_m: 150_000.0,
            earth_k: EARTH_K_STANDARD,
            profile: prof,
            bias_range_m: 0.0,
            bias_az_deg: 0.0,
            split_dr_m: 400.0,
            split_daz_deg: 0.3,
            sac: 7,
            sic: 9,
        };
        let (plots, _) = simulate_radar(&truth, &s, 42, t0, t0 + 121_000_000_000).unwrap();
        let n = plots_len(&plots);
        assert!(n > 60, "{} {n}", prof.name);
        let bytes = to_cat048(&plots, oa_asterix::SourceId { sac: 7, sic: 9 }).unwrap();
        // The non-allocating walk gives the allocating decoder's fields on the encoder's bytes.
        let mut seen = Vec::new();
        let mut pos = 0;
        while pos < bytes.len() {
            let sum =
                oa_asterix::visit_cat048_block(&bytes[pos..], pos, |v| seen.push(*v)).unwrap();
            let (Block::Cat048(recs), len) = decode_block_at(&bytes[pos..], pos).unwrap() else {
                panic!("not CAT048");
            };
            let n = seen.len() - recs.len();
            for (v, d) in seen[n..].iter().zip(&recs) {
                assert_eq!(v.source, d.source);
                assert_eq!(v.time_of_day, d.time_of_day);
                assert_eq!(v.polar, d.polar);
                assert_eq!(v.mode3a, d.mode3a);
                assert_eq!(v.flight_level, d.flight_level);
                assert_eq!(v.address, d.address);
            }
            assert_eq!(
                sum,
                oa_asterix::BlockSummary::Cat048 {
                    len,
                    records: recs.len()
                }
            );
            pos += len;
        }
        assert_eq!(seen.len(), n);
        let sites = RadarSiteTable::new(&[spec(7, 9, 5)]).unwrap();
        let mut out = vec![SensorPlot::EMPTY; n];
        let c = cat048_to_plots(&bytes, &sites, &win, &mut out);
        assert_eq!((c.records, c.plots), (n as u64, n as u64), "{}", prof.name);
        assert_eq!(c.malformed_blocks + c.output_full + c.out_of_range, 0);
        for (i, o) in out.iter().enumerate() {
            let p = plots_row(&plots, i).unwrap();
            assert_eq!(o.sensor, 5);
            // The encoder rounds to 1/256 NM, 360/2^16 degrees, 25 ft and 1/128 s.
            let rho = (p.range_m / 1852.0 * 256.0).round();
            assert_eq!(
                o.plot.range_m,
                rho * 1852.0 / 256.0,
                "{} range {i}",
                prof.name
            );
            assert!((o.plot.range_m - p.range_m).abs() <= 1852.0 / 512.0 + 1e-9);
            let theta = (p.az_deg / 360.0 * 65_536.0).round() as u32 % 65_536;
            assert_eq!(
                o.plot.az_deg,
                f64::from(theta) * 360.0 / 65_536.0,
                "{} az {i}",
                prof.name
            );
            assert!(p.alt_ft != NONE_ALT);
            assert_eq!(p.alt_ft % 25, 0);
            assert_eq!(o.plot.alt_ft, p.alt_ft, "{} alt {i}", prof.name);
            assert!(p.mode_a != NONE_CODE);
            assert_eq!(o.plot.mode_a, p.mode_a, "{} mode a {i}", prof.name);
            let want_addr = if p.addr == NONE_ADDR { NO_ADDR } else { p.addr };
            assert_eq!(o.plot.addr, want_addr, "{} addr {i}", prof.name);
            with_addr += usize::from(p.addr != NONE_ADDR);
            let ms = p.time_ns.div_euclid(1_000_000).rem_euclid(86_400_000);
            let tod = (ms * 128 + 500) / 1000;
            let day = p.time_ns.div_euclid(DAY) * DAY;
            assert_eq!(o.plot.time_ns, day + tod * TICK, "{} time {i}", prof.name);
            assert_eq!(o.plot.label, NO_ADDR);
        }
        total += n;
    }
    assert!(total > 200);
    // Only the Mode S profile carries addresses.
    assert!(with_addr > 60 && with_addr < total);
}

// REQ: OA-AST-004, OA-TRK-415
#[test]
fn a_block_refused_for_an_item_gives_no_plots_and_no_counts() {
    // Record 0 is good; record 1 carries an identification with an invalid character.
    let mut b = block(&[good()]);
    let good_rec = b[3..].to_vec();
    b.truncate(3);
    b.extend_from_slice(&good_rec);
    b.extend_from_slice(&[0x81, 0x40, 7, 9, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    let n = b.len() as u16;
    b[1..3].copy_from_slice(&n.to_be_bytes());
    let ok = block(&[good()]);
    let mut all = ok.clone();
    all.extend_from_slice(&b);
    let (c, _) = run_bytes(&all, &wide(), 4);
    let err = decode_block_at(&all[ok.len()..], ok.len()).unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidValue);
    assert_eq!(c.malformed, Some(err));
    assert_eq!((c.records, c.plots, c.malformed_blocks), (1, 1, 1));
    assert_eq!(c.malformed_bytes_unread, b.len() as u64);
}

// REQ: OA-AST-009, OA-TRK-415
#[test]
fn realistic_mssr_round_trips_every_label_and_the_garbled_codes_are_counted_exactly() {
    let t0 = 1_700_000_000_000_000_000i64;
    let mut reports = Reports::default();
    // Thirty aircraft in a loose cluster 40 km north of the radar, where some replies overlap and
    // garble and others do not.
    for k in 0..30u32 {
        let f = f64::from(k);
        straight_track(
            &mut reports,
            0xA10000 + k,
            (41.36 + 0.02 * (f % 5.0), -88.0 + 0.04 * (f / 5.0).floor()),
            (150.0, 30.0),
            12_000 + 300 * k as i32,
        );
    }
    // Eight slow aircraft 2 to 5 km south-east of the radar: inside its ring-around range and
    // between it and the 135 degree reflector wall, so they are also seen as ghosts.
    for k in 0..8u32 {
        let f = f64::from(k);
        straight_track(
            &mut reports,
            0xA20000 + k,
            (40.975 - 0.002 * f, -87.972 + 0.002 * f),
            (8.0, 8.0),
            5_000 + 100 * k as i32,
        );
    }
    let truth = build_truth(&reports, &DEFAULT_CONFIG).unwrap().0;
    let s = SimSite {
        lat_deg: 41.0,
        lon_deg: -88.0,
        height_m: 30.0,
        rotation_period_s: SCAN_TERMINAL_S,
        initial_az_deg: 10.0,
        epoch_ns: t0,
        coverage_range_m: 150_000.0,
        earth_k: EARTH_K_STANDARD,
        profile: REALISTIC_MSSR,
        bias_range_m: 0.0,
        bias_az_deg: 0.0,
        split_dr_m: 400.0,
        split_daz_deg: 0.3,
        sac: 7,
        sic: 9,
    };
    let (plots, st) = simulate_radar(&truth, &s, 4, t0, t0 + 121_000_000_000).unwrap();
    let n = plots_len(&plots);
    let sim_of = |k: u8| (0..n).filter(|&i| plots.kind[i] == k).count() as u64;
    // Every label the brief names is present, and the run's own counts agree with the table.
    assert_eq!(sim_of(KIND_TRUE), st.detected);
    assert_eq!(sim_of(KIND_FALSE), st.false_plots);
    assert_eq!(sim_of(KIND_GHOST), st.ghost_plots);
    assert_eq!(sim_of(KIND_FRUIT), st.fruit_plots);
    assert_eq!(sim_of(KIND_RING), st.ring_plots);
    let garbled = (0..n).filter(|&i| plots.garbled[i]).count() as u64;
    assert_eq!(garbled, st.garbled_plots);
    assert!(st.detected > 500 && st.garbled_plots > 0, "{st:?}");
    assert!(
        st.false_plots > 0 && st.ghost_plots > 0 && st.fruit_plots > 0 && st.ring_plots > 0,
        "{st:?}"
    );
    assert!(st.garbled_plots < st.detected, "{st:?}");

    let bytes = to_cat048(&plots, oa_asterix::SourceId { sac: 7, sic: 9 }).unwrap();
    let sites = RadarSiteTable::new(&[spec(7, 9, 5)]).unwrap();
    let win = SessionWindow::new(t0 + 60_000_000_000, 3_600_000_000_000).unwrap();
    let mut out = vec![SensorPlot::EMPTY; n];
    let c = cat048_to_plots(&bytes, &sites, &win, &mut out);
    assert_eq!(c.records, n as u64);
    assert_eq!(c.malformed_blocks + c.output_full + c.outside_window, 0);
    // A plot under 500 m (rho under 70 counts) is the tracker's cone of silence: refused as out
    // of range, and that is the only reason any plot is refused here.
    let kept: Vec<usize> = (0..n)
        .filter(|&i| ((plots.range_m[i] / 1852.0 * 256.0).round() as u32) >= 70)
        .collect();
    assert_eq!(c.plots as usize, kept.len());
    assert_eq!(c.out_of_range as usize, n - kept.len());
    let mut by_kind = [0u64; 7];
    let mut codes_dropped = 0;
    let mut alt_dropped = 0;
    for (j, &i) in kept.iter().enumerate() {
        let o = &out[j].plot;
        let rho = (plots.range_m[i] / 1852.0 * 256.0).round();
        assert_eq!(o.range_m, rho * 1852.0 / 256.0, "range {i}");
        let theta = (plots.az_deg[i] / 360.0 * 65_536.0).round() as u32 % 65_536;
        assert_eq!(o.az_deg, f64::from(theta) * 360.0 / 65_536.0, "az {i}");
        let want_addr = if plots.addr[i] == NONE_ADDR {
            NO_ADDR
        } else {
            plots.addr[i]
        };
        assert_eq!(o.addr, want_addr, "addr {i}");
        // A garbled reply loses its code and altitude; any other keeps them exactly.
        if plots.garbled[i] {
            assert_eq!(o.mode_a, P_NONE_CODE, "garbled mode a {i}");
            assert_eq!(o.alt_ft, P_NONE_ALT, "garbled alt {i}");
            codes_dropped += u64::from(plots.mode_a[i] != NONE_CODE);
            alt_dropped += u64::from(plots.alt_ft[i] != NONE_ALT);
        } else {
            assert_eq!(o.mode_a, plots.mode_a[i], "mode a {i}");
            assert_eq!(o.alt_ft, plots.alt_ft[i], "alt {i}");
        }
        by_kind[usize::from(plots.kind[i])] += 1;
    }
    assert_eq!(c.mode_a_unusable, codes_dropped);
    assert_eq!(c.altitude_unusable, alt_dropped);
    // Sim's garbled count is of plots, and a garbled plot can have lost its code (or altitude)
    // to a missed reply: the codes dropped are the garbled plots that carried one, so the
    // dropped codes plus the garbled plots without one are exactly sim's garbled count.
    let kept_garbled = kept.iter().filter(|&&i| plots.garbled[i]).count() as u64;
    let no_code = kept
        .iter()
        .filter(|&&i| plots.garbled[i] && plots.mode_a[i] == NONE_CODE)
        .count() as u64;
    assert!(no_code > 0 && c.mode_a_unusable > 100);
    assert_eq!(c.mode_a_unusable + no_code, kept_garbled);
    for k in [KIND_TRUE, KIND_FALSE, KIND_GHOST, KIND_FRUIT, KIND_RING] {
        let lost = (0..n)
            .filter(|i| plots.kind[*i] == k && !kept.contains(i))
            .count() as u64;
        assert_eq!(by_kind[usize::from(k)] + lost, sim_of(k), "kind {k}");
    }
}

// REQ: OA-TRK-310
#[test]
fn the_counts_of_a_call_are_readable_as_fields_of_its_result() {
    let c = Cat048Counts {
        record: RecordCounts {
            plots: 3,
            ..RecordCounts::default()
        },
        ..Cat048Counts::default()
    };
    assert_eq!((c.plots, c.records), (3, 0));
}
