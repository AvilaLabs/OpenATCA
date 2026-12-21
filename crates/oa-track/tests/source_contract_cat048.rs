//! The CAT048 plot adapter against the source contract (OA-TRK-461, OA-TRK-462, OA-TRK-465,
//! OA-TRK-469): every record is admitted as a plot of its site's sensor or refused with one named
//! reason, counted per sensor; the bounds of each refusal at the edge and one past; primary-only
//! plots counted apart. Records are built by hand (own FSPEC writer), and the random and
//! simulated-radar inputs are offered one record at a time. The feed state of a radar belongs to
//! the session's radar input (`oa-regional-session`), which has its own conformance test.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_adsb::{reports_extend, Reports};
use oa_sensorsim::plots::{plots_len, plots_row, NONE_ADDR, NONE_ALT, NONE_CODE};
use oa_sensorsim::profile::{EARTH_K_STANDARD, REALISTIC_MSSR, SCAN_TERMINAL_S};
use oa_sensorsim::radar::{simulate_radar, RadarSite as SimSite};
use oa_track::cat048::*;
use oa_track::radar::RadarSite;
use oa_track::source_contract::{
    conform, Admission, Bound, Cases, ContractSource, SourceCounts, SourceFeed, Verdict, NO_SENSOR,
};
use oa_truth::{build_truth, DEFAULT_CONFIG};

const DAY: i64 = 86_400_000_000_000;
const TICK: i64 = TOD_COUNT_NS;
/// The first count past the last of a day.
const TOD_END: u32 = TOD_COUNTS_PER_DAY;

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

fn table() -> RadarSiteTable {
    RadarSiteTable::new(&[
        SiteSpec {
            sac: 7,
            sic: 9,
            site: site(5),
        },
        SiteSpec {
            sac: 7,
            sic: 10,
            site: site(11),
        },
    ])
    .unwrap()
}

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
#[derive(Clone, Copy, Debug)]
struct R {
    sac: u8,
    sic: u8,
    tod: Option<u32>,
    typ: Option<u8>,
    polar: Option<(u16, u16)>,
    /// (V, G, raw 14-bit)
    fl: Option<(bool, bool, i16)>,
    code: Option<u16>,
    addr: Option<u32>,
}

fn good() -> R {
    R {
        sac: 7,
        sic: 9,
        tod: Some(0),
        typ: None,
        polar: Some((1000, 16384)),
        fl: None,
        code: None,
        addr: None,
    }
}

fn block(x: &R) -> Vec<u8> {
    let mut frns = vec![1u8];
    let mut body = vec![x.sac, x.sic];
    if let Some(t) = x.tod {
        frns.push(2);
        body.extend_from_slice(&t.to_be_bytes()[1..]);
    }
    if let Some(t) = x.typ {
        frns.push(3);
        body.push(t << 5);
    }
    if let Some((rho, theta)) = x.polar {
        frns.push(4);
        body.extend_from_slice(&rho.to_be_bytes());
        body.extend_from_slice(&theta.to_be_bytes());
    }
    if let Some(c) = x.code {
        frns.push(5);
        body.extend_from_slice(&c.to_be_bytes());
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
    let mut rec = fspec(&frns);
    rec.extend_from_slice(&body);
    let mut v = vec![48];
    v.extend_from_slice(&((3 + rec.len()) as u16).to_be_bytes());
    v.extend_from_slice(&rec);
    v
}

/// The clock at `tod` counts after the midnight that starts the day of `NOW`.
fn clock(tod: u32) -> i64 {
    19_000 * DAY + i64::from(tod) * TICK
}

/// A record, the room the caller has for plots and the window the plot time must fall in.
#[derive(Clone, Copy, Debug)]
struct In {
    r: R,
    cap: usize,
    win: SessionWindow,
}

fn wide() -> SessionWindow {
    SessionWindow::new(clock(0), DAY / 2 - 1).unwrap()
}

fn input(r: R) -> In {
    In {
        r,
        cap: 1,
        win: wide(),
    }
}

struct Cat048Source {
    sites: RadarSiteTable,
    counts: SourceCounts,
}

impl ContractSource for Cat048Source {
    type Input = In;

    fn names(&self) -> &'static [&'static str] {
        REFUSAL_NAMES
    }

    fn offer(&mut self, i: &In) -> Verdict {
        let mut out = vec![SensorPlot::EMPTY; i.cap];
        let mut per = SourceCounts::new(REFUSAL_NAMES);
        let c = cat048_to_plots_counted(&block(&i.r), &self.sites, &i.win, &mut out, &mut per);
        assert_eq!(c.records, 1);
        assert!(per.balanced());
        self.counts.merge(&per);
        let sensor = per.sensors()[0].sensor;
        if c.plots == 1 {
            assert_eq!(sensor, out[0].sensor);
            Verdict::Admitted(Admission {
                toa_ns: out[0].plot.time_ns,
                sensor,
            })
        } else {
            let reason = c.refusals().iter().position(|&n| n > 0).unwrap();
            Verdict::Refused { sensor, reason }
        }
    }

    fn counts(&self) -> SourceCounts {
        self.counts.clone()
    }

    fn feed(&self, _sensor: u16, _now_ns: i64) -> SourceFeed {
        SourceFeed::Unseen
    }
}

fn make() -> Cat048Source {
    Cat048Source {
        sites: table(),
        counts: SourceCounts::new(REFUSAL_NAMES),
    }
}

fn adm(toa_ns: i64, sensor: u16) -> Admission {
    Admission { toa_ns, sensor }
}

fn bound(
    name: &'static str,
    edge: In,
    edge_admits: Admission,
    past: In,
    reason: usize,
) -> Bound<In> {
    Bound {
        name,
        edge,
        edge_admits,
        past,
        past_refuses: reason,
    }
}

const UNKNOWN: usize = 0;
const NO_POSITION: usize = 1;
const NO_TIME: usize = 2;
const OUT_OF_RANGE: usize = 3;
const OUTSIDE_WINDOW: usize = 4;
const OUTPUT_FULL: usize = 5;

fn cases(random: Vec<In>) -> Cases<In> {
    let narrow = SessionWindow::new(clock(0), 100 * TICK).unwrap();
    let with = |f: &dyn Fn(&mut R)| {
        let mut r = good();
        f(&mut r);
        input(r)
    };
    let in_window = |tod: u32| In {
        r: R {
            tod: Some(tod),
            ..good()
        },
        cap: 1,
        win: narrow,
    };
    Cases {
        exact: vec![
            (input(good()), adm(clock(0), 5)),
            (
                with(&|r| {
                    r.sic = 10;
                    r.tod = Some(128 * 3600);
                }),
                adm(clock(128 * 3600), 11),
            ),
        ],
        refusals: vec![
            (with(&|r| r.sac = 9), UNKNOWN),
            (with(&|r| r.polar = None), NO_POSITION),
            (with(&|r| r.tod = None), NO_TIME),
            (with(&|r| r.tod = Some(TOD_END)), OUT_OF_RANGE),
            (in_window(101), OUTSIDE_WINDOW),
            (
                In {
                    cap: 0,
                    ..input(good())
                },
                OUTPUT_FULL,
            ),
        ],
        random,
        bounds: vec![
            bound(
                "time of day, last count of a day",
                with(&|r| r.tod = Some(TOD_END - 1)),
                adm(clock(0) - TICK, 5),
                with(&|r| r.tod = Some(TOD_END)),
                OUT_OF_RANGE,
            ),
            bound(
                "window, after the clock",
                in_window(100),
                adm(clock(100), 5),
                in_window(101),
                OUTSIDE_WINDOW,
            ),
            bound(
                "window, before the clock",
                in_window(TOD_END - 100),
                adm(clock(0) - 100 * TICK, 5),
                in_window(TOD_END - 101),
                OUTSIDE_WINDOW,
            ),
            bound(
                "range, 500 m",
                with(&|r| r.polar = Some((70, 0))),
                adm(clock(0), 5),
                with(&|r| r.polar = Some((69, 0))),
                OUT_OF_RANGE,
            ),
            bound(
                "altitude, lowest, -2,000 ft",
                with(&|r| r.fl = Some((false, false, -80))),
                adm(clock(0), 5),
                with(&|r| r.fl = Some((false, false, -81))),
                OUT_OF_RANGE,
            ),
            bound(
                "altitude, highest, 100,000 ft",
                with(&|r| r.fl = Some((false, false, 4000))),
                adm(clock(0), 5),
                with(&|r| r.fl = Some((false, false, 4001))),
                OUT_OF_RANGE,
            ),
        ],
        // No feed state of its own: the radar input of the session owns it.
        feed: Vec::new(),
    }
}

/// A small generator, so the random records are the same on every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 24
    }
}

fn random_inputs(n: usize) -> Vec<In> {
    let mut g = Lcg(0x5EED_0048);
    let windows = [
        SessionWindow::new(clock(0), 0).unwrap(),
        SessionWindow::new(clock(5000), 100 * TICK).unwrap(),
        SessionWindow::new(clock(0), 3600 * 1_000_000_000).unwrap(),
        wide(),
    ];
    (0..n)
        .map(|_| {
            let x = g.next();
            let pick = |g: &mut Lcg, den: u64| g.next() % den == 0;
            let r = R {
                sac: if pick(&mut g, 8) { 9 } else { 7 },
                sic: [9, 10, 11][(x % 3) as usize],
                tod: if pick(&mut g, 10) {
                    None
                } else {
                    let t = g.next();
                    // Mostly near the clock, some anywhere in the 24 bits.
                    Some(if t % 4 == 0 {
                        (t >> 3) as u32 & 0xFF_FFFF
                    } else {
                        (TOD_END - 3000 + ((t >> 3) as u32 % 6000)) % TOD_END
                    })
                },
                typ: if pick(&mut g, 3) {
                    Some((g.next() % 8) as u8)
                } else {
                    None
                },
                polar: if pick(&mut g, 10) {
                    None
                } else {
                    Some(((g.next() % 70_000).min(65_535) as u16, g.next() as u16))
                },
                fl: if pick(&mut g, 2) {
                    Some((
                        pick(&mut g, 9),
                        pick(&mut g, 9),
                        (g.next() % 8192) as i16 - 4096,
                    ))
                } else {
                    None
                },
                code: if pick(&mut g, 2) {
                    Some((g.next() % 0x1_0000) as u16 & 0xEFFF)
                } else {
                    None
                },
                addr: if pick(&mut g, 2) {
                    Some((g.next() & 0xFF_FFFF) as u32)
                } else {
                    None
                },
            };
            In {
                r,
                cap: if pick(&mut g, 20) { 0 } else { 1 },
                win: windows[(g.next() % 4) as usize],
            }
        })
        .collect()
}

// REQ: OA-TRK-461, OA-TRK-462, OA-TRK-465
#[test]
fn the_cat048_adapter_keeps_the_contract_on_exact_refused_bound_and_random_records() {
    conform(make, &cases(random_inputs(5_000))).unwrap();
}

/// A broken adapter is caught: one that leaves a refusal out of the per-sensor counts.
// REQ: OA-TRK-462
#[test]
fn a_source_that_forgets_to_count_a_refusal_fails_the_contract() {
    struct Forgetful(Cat048Source);
    impl ContractSource for Forgetful {
        type Input = In;
        fn names(&self) -> &'static [&'static str] {
            REFUSAL_NAMES
        }
        fn offer(&mut self, i: &In) -> Verdict {
            let before = self.0.counts();
            let v = self.0.offer(i);
            if matches!(
                v,
                Verdict::Refused {
                    reason: OUTSIDE_WINDOW,
                    ..
                }
            ) {
                self.0.counts = before;
            }
            v
        }
        fn counts(&self) -> SourceCounts {
            self.0.counts()
        }
        fn feed(&self, s: u16, n: i64) -> SourceFeed {
            self.0.feed(s, n)
        }
    }
    let err = conform(|| Forgetful(make()), &cases(random_inputs(200))).unwrap_err();
    assert_eq!(err.check(), "refusal", "{err:?}");
}

// REQ: OA-TRK-461
#[test]
fn a_record_of_a_source_not_in_the_table_is_counted_under_no_sensor() {
    let mut s = make();
    let r = R { sac: 99, ..good() };
    assert_eq!(
        s.offer(&input(r)),
        Verdict::Refused {
            sensor: NO_SENSOR,
            reason: UNKNOWN
        }
    );
    assert_eq!(s.counts().refused_named(NO_SENSOR, "unknown_source"), 1);
}

// REQ: OA-TRK-469
#[test]
fn a_single_primary_detection_is_counted_as_primary_only_and_every_other_type_is_not() {
    for typ in 0..8u8 {
        let mut out = [SensorPlot::EMPTY; 1];
        let mut per = SourceCounts::new(REFUSAL_NAMES);
        let r = R {
            typ: Some(typ),
            ..good()
        };
        let c = cat048_to_plots_counted(&block(&r), &table(), &wide(), &mut out, &mut per);
        assert_eq!(c.plots, 1);
        assert_eq!(c.primary_only, u64::from(typ == 1), "typ {typ}");
        assert_eq!(out[0].plot.primary_only, typ == 1, "typ {typ}");
    }
    // A record with no I048/020 is not primary-only: nothing says it is.
    let mut out = [SensorPlot::EMPTY; 1];
    let c = cat048_to_plots(&block(&good()), &table(), &wide(), &mut out);
    assert_eq!((c.plots, c.primary_only), (1, 0));
    assert!(!out[0].plot.primary_only);
}

/// The records of a refused block are taken back from the per-sensor counts as from the totals.
// REQ: OA-TRK-461
#[test]
fn the_records_of_a_refused_block_are_taken_back_from_the_per_sensor_counts() {
    let mut bytes = block(&good());
    let mut bad = block(&good());
    bad.truncate(bad.len() - 2);
    bytes.extend_from_slice(&bad);
    let mut out = [SensorPlot::EMPTY; 4];
    let mut per = SourceCounts::new(REFUSAL_NAMES);
    let c = cat048_to_plots_counted(&bytes, &table(), &wide(), &mut out, &mut per);
    assert_eq!((c.malformed_blocks, c.records, c.plots), (1, 1, 1));
    assert_eq!(per.totals(), (1, 1, 0));
    assert!(per.balanced());
    // The plain entry point and the counted one agree on every count.
    let plain = cat048_to_plots(&bytes, &table(), &wide(), &mut out);
    assert_eq!(plain, c);
}

/// Real traffic through a simulated radar: the committed five minutes of real ADS-B reports are the
/// aircraft, a radar near them sees them with every false, ghost and garbled return of the
/// realistic profile, and each plot is offered as one record, a primary-only one where it has
/// neither code nor address.
// REQ: OA-TRK-461, OA-TRK-462, OA-TRK-469
#[test]
fn simulated_radar_returns_over_the_real_traffic_balance_per_sensor() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/adsblol/zau-2026.11.14-2100-2105Z.oaf");
    // seal-allow: a committed public excerpt (ODbL), read in CI where no data root or guard exists
    let bytes = std::fs::read(&path).unwrap();
    let mut all = Reports::default();
    let damaged = oa_feed::read_frames(&mut std::io::Cursor::new(&bytes), &mut |fr| {
        let mut rows = Reports::default();
        oa_adsb::decode_payload_lenient(fr.payload, &mut rows).unwrap();
        reports_extend(&mut all, &rows);
    })
    .unwrap();
    assert_eq!(damaged, 0);
    let t0 = *all.time_ns.iter().min().unwrap();
    let truth = build_truth(&all, &DEFAULT_CONFIG).unwrap().0;
    let s = SimSite {
        lat_deg: 41.98,
        lon_deg: -87.9,
        height_m: 200.0,
        rotation_period_s: SCAN_TERMINAL_S,
        initial_az_deg: 10.0,
        epoch_ns: t0,
        coverage_range_m: 250_000.0,
        earth_k: EARTH_K_STANDARD,
        profile: REALISTIC_MSSR,
        bias_range_m: 0.0,
        bias_az_deg: 0.0,
        split_dr_m: 400.0,
        split_daz_deg: 0.3,
        sac: 7,
        sic: 9,
    };
    let (plots, _) = simulate_radar(&truth, &s, 4, t0, t0 + 300_000_000_000).unwrap();
    let n = plots_len(&plots);
    assert!(n > 5_000, "{n}");
    let win = SessionWindow::new(t0 + 150_000_000_000, 3_600_000_000_000).unwrap();
    let mut inputs = Vec::new();
    let mut primary = 0u64;
    for i in 0..n {
        let p = plots_row(&plots, i).unwrap();
        let typ = if p.addr != NONE_ADDR {
            5
        } else if p.mode_a == NONE_CODE {
            primary += 1;
            1
        } else {
            2
        };
        let tod = (p.time_ns.rem_euclid(DAY) as f64 / TICK as f64).round() as u32 % TOD_END;
        inputs.push(In {
            r: R {
                sac: 7,
                sic: 9,
                tod: Some(tod),
                typ: Some(typ),
                polar: Some((
                    (p.range_m / 1852.0 * 256.0).round().clamp(0.0, 65_535.0) as u16,
                    ((p.az_deg / 360.0 * 65_536.0).round() as u32 % 65_536) as u16,
                )),
                fl: (p.alt_ft != NONE_ALT).then(|| {
                    (
                        false,
                        p.garbled,
                        (f64::from(p.alt_ft) / 25.0).round() as i16,
                    )
                }),
                code: (p.mode_a != NONE_CODE).then_some(p.mode_a),
                addr: (p.addr != NONE_ADDR).then_some(p.addr),
            },
            cap: 1,
            win,
        });
    }
    assert!(
        primary > 0,
        "the profile gives some plots with no code and no address"
    );
    conform(make, &cases(inputs.clone())).unwrap();
    // Through the plain counts too: a primary-only plot is a plot of typ 1 the adapter admitted,
    // and no other.
    let mut out = vec![SensorPlot::EMPTY; 1];
    let (mut seen, mut want) = (0u64, 0u64);
    let mut src = make();
    for i in &inputs {
        let c = cat048_to_plots(&block(&i.r), &src.sites, &i.win, &mut out);
        seen += c.primary_only;
        let admitted = matches!(src.offer(i), Verdict::Admitted(_));
        want += u64::from(admitted && i.r.typ == Some(1));
    }
    assert!(want > 0);
    assert_eq!(seen, want);
    // The simulator's own CAT048 bytes (it writes TYP 1 for a plot with no code and no address)
    // give the same primary-only count, and the same plots come out as primary-only rows.
    let bytes =
        oa_sensorsim::plots::to_cat048(&plots, oa_asterix::SourceId { sac: 7, sic: 9 }).unwrap();
    let mut out = vec![SensorPlot::EMPTY; n];
    let mut per = SourceCounts::new(REFUSAL_NAMES);
    let c = cat048_to_plots_counted(&bytes, &table(), &win, &mut out, &mut per);
    assert_eq!(c.records, n as u64);
    assert!(per.balanced());
    assert_eq!(c.primary_only, seen);
    let flagged = out
        .iter()
        .take(c.plots as usize)
        .filter(|p| p.plot.primary_only)
        .count() as u64;
    assert_eq!(flagged, seen);
    assert_eq!(c.plots + c.refusals().iter().sum::<u64>(), n as u64);
}

/// An aircraft flying round the radar at 36 km for sixteen scans, as CAT048 records of `typ`,
/// decoded and tracked: the rows of its one track, and the plots counted primary-only.
fn tracked(typ: u8) -> (u64, Vec<(u32, i32, i32)>) {
    // A six-second scan starting at the clock, so each record is one scan on from the last.
    let site = RadarSite {
        period_ns: 6_000_000_000,
        epoch_ns: clock(0),
        ..site(5)
    };
    let sites = RadarSiteTable::new(&[SiteSpec {
        sac: 7,
        sic: 9,
        site,
    }])
    .unwrap();
    let mut bytes = Vec::new();
    for k in 0..16u32 {
        bytes.extend(block(&R {
            tod: Some(k * 768),
            typ: Some(typ),
            polar: Some((5000, 8192 + 40 * k as u16)),
            fl: Some((false, false, 1200)),
            ..good()
        }));
    }
    let mut out = vec![SensorPlot::EMPTY; 16];
    let c = cat048_to_plots(&bytes, &sites, &wide(), &mut out);
    assert_eq!((c.records, c.plots), (16, 16));
    let mut tc = oa_track::fusion::fusion_tracker_config(&oa_track::DEFAULT_CONFIG, &[site]);
    tc.out_capacity = 1 << 16;
    tc.init_m = 1;
    let mut cfg = oa_track::fusion::fusion_config(tc);
    cfg.registration = false;
    let mut f = oa_track::fusion::fusion_new(&cfg, &[site]).unwrap();
    let mut rows = oa_track::output_new(1 << 16);
    for sp in &out {
        oa_track::fusion::fusion_plots(&mut f, 0, &[sp.plot]);
        oa_track::fusion::fusion_advance(&mut f, sp.plot.time_ns, &mut rows);
    }
    let end = out.last().unwrap().plot.time_ns;
    oa_track::fusion::fusion_finish(&mut f, end, &mut rows);
    let tracks = (0..oa_track::output_len(&rows))
        .map(|i| (rows.addr[i], rows.lat_e7[i], rows.lon_e7[i]))
        .collect();
    (c.primary_only, tracks)
}

/// Primary-only plots through the whole path, from the CAT048 bytes to the track rows: counted,
/// and tracked anonymously, keyed above every address, exactly as the same returns with another
/// type are.
// REQ: OA-TRK-469
#[test]
fn primary_only_records_are_counted_and_tracked_anonymously_as_any_other_anonymous_plot() {
    let (primary, rows) = tracked(1);
    let (control_primary, control_rows) = tracked(2);
    assert_eq!((primary, control_primary), (16, 0));
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|r| r.0 >= oa_track::RADAR_KEY_BASE));
    let keys: std::collections::BTreeSet<u32> = rows.iter().map(|r| r.0).collect();
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert_eq!(rows, control_rows);
}
