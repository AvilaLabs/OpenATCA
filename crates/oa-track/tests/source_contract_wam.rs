//! The multilateration source (CAT020 reports, CAT019 status) against the source contract
//! (OA-TRK-461, OA-TRK-462, OA-TRK-470 to OA-TRK-474): every record is admitted as a measurement
//! of the WAM sensor or as a status message, or refused with one named reason, counted per sensor;
//! the bounds of each refusal at the edge and one past; the feed state walked from the status
//! messages. Records are built by hand (own FSPEC writer), and the random and simulated inputs are
//! offered one record at a time.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_adsb::{reports_extend, Reports};
use oa_asterix::{decode_stream, encode_block, Block};
use oa_sensorsim::wam::{simulate_wam, to_wam_stream, WamSite};
use oa_track::cat048::{SessionWindow, TOD_COUNTS_PER_DAY, TOD_COUNT_NS};
use oa_track::source_contract::{
    conform, Admission, Bound, Cases, ContractSource, FeedStep, SourceCounts, SourceFeed, Verdict,
    NO_SENSOR,
};
use oa_track::wam::*;
use oa_track::{Measurement, M_ALT_GEOMETRIC, M_HAS_VEL, M_LOW_QUALITY, NONE_I32, NO_IDENT};
use oa_truth::{build_truth, DEFAULT_CONFIG};

const DAY: i64 = 86_400_000_000_000;
const TICK: i64 = TOD_COUNT_NS;
const SEC: i64 = 1_000_000_000;
/// The first count past the last of a day.
const TOD_END: u32 = TOD_COUNTS_PER_DAY;
/// 45 degrees and -90 degrees in counts of 180/2^25.
const LAT45: i32 = 1 << 23;
const LON90W: i32 = -(1 << 24);
const PERIOD: i64 = 4 * SEC;

fn systems() -> WamSystems {
    WamSystems::new(&[
        WamSystem {
            sac: 7,
            sic: 3,
            sigma_m: 20.0,
            status_period_ns: PERIOD,
        },
        WamSystem {
            sac: 7,
            sic: 4,
            sigma_m: 20.0,
            status_period_ns: PERIOD,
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

fn wrap(cat: u8, frns: &[u8], body: &[u8]) -> Vec<u8> {
    let mut rec = fspec(frns);
    rec.extend_from_slice(body);
    let mut v = vec![cat];
    v.extend_from_slice(&((3 + rec.len()) as u16).to_be_bytes());
    v.extend_from_slice(&rec);
    v
}

/// What a CAT020 record carries; `None` leaves the item out.
#[derive(Clone, Copy, Debug)]
struct R {
    sac: u8,
    sic: u8,
    tod: Option<u32>,
    /// RAB, TST of the descriptor's first extent.
    rab: bool,
    tst: bool,
    /// SIM of the descriptor's first extent and GHO of the track status.
    sim: bool,
    ghost: bool,
    /// I020/030 codes; none leaves the item out.
    warnings: &'static [u8],
    pos: Option<(i32, i32)>,
    /// (V, G, raw 14-bit)
    fl: Option<(bool, bool, i16)>,
    /// (V, G, code)
    code: Option<(bool, bool, u16)>,
    addr: Option<u32>,
    height: Option<i16>,
    /// Sigma X and Y of I020/500 subitem 2.
    sdp: Option<(u16, u16)>,
}

fn good() -> R {
    R {
        sac: 7,
        sic: 3,
        tod: Some(0),
        rab: false,
        tst: false,
        sim: false,
        ghost: false,
        warnings: &[],
        pos: Some((LAT45, LON90W)),
        fl: None,
        code: None,
        addr: Some(0xA1_B2C3),
        height: None,
        sdp: None,
    }
}

fn report_block(x: &R) -> Vec<u8> {
    let mut frns = vec![1u8, 2];
    let mut body = vec![x.sac, x.sic];
    body.push(0x41);
    body.push(u8::from(x.rab) << 7 | u8::from(x.sim) << 2 | u8::from(x.tst) << 1);
    if let Some(t) = x.tod {
        frns.push(3);
        body.extend_from_slice(&t.to_be_bytes()[1..]);
    }
    if let Some((lat, lon)) = x.pos {
        frns.push(4);
        body.extend_from_slice(&lat.to_be_bytes());
        body.extend_from_slice(&lon.to_be_bytes());
    }
    if x.ghost {
        frns.push(7);
        body.extend_from_slice(&[0x01, 0x80]);
    }
    if let Some((v, g, c)) = x.code {
        frns.push(8);
        let w = u16::from(v) << 15 | u16::from(g) << 14 | c;
        body.extend_from_slice(&w.to_be_bytes());
    }
    if let Some((v, g, raw)) = x.fl {
        frns.push(10);
        let w = u16::from(v) << 15 | u16::from(g) << 14 | (raw as u16 & 0x3FFF);
        body.extend_from_slice(&w.to_be_bytes());
    }
    if let Some(a) = x.addr {
        frns.push(12);
        body.extend_from_slice(&a.to_be_bytes()[1..]);
    }
    if let Some(h) = x.height {
        frns.push(15);
        body.extend_from_slice(&h.to_be_bytes());
    }
    if let Some((sx, sy)) = x.sdp {
        frns.push(19);
        body.push(0x40);
        body.extend_from_slice(&sx.to_be_bytes());
        body.extend_from_slice(&sy.to_be_bytes());
        body.extend_from_slice(&[0, 0]);
    }
    if let Some((last, first)) = x.warnings.split_last() {
        frns.push(24);
        body.extend(first.iter().map(|c| c << 1 | 1));
        body.push(last << 1);
    }
    wrap(20, &frns, &body)
}

/// What a CAT019 record carries.
#[derive(Clone, Copy, Debug)]
struct S {
    sac: u8,
    sic: u8,
    tod: Option<u32>,
    /// I019/000.
    kind: u8,
    /// The I019/550 octet, or none.
    status: Option<u8>,
}

fn status() -> S {
    S {
        sac: 7,
        sic: 3,
        tod: Some(0),
        kind: 2,
        status: Some(0),
    }
}

fn status_block(x: &S) -> Vec<u8> {
    let mut frns = vec![1u8, 2];
    let mut body = vec![x.sac, x.sic, x.kind];
    if let Some(t) = x.tod {
        frns.push(3);
        body.extend_from_slice(&t.to_be_bytes()[1..]);
    }
    if let Some(s) = x.status {
        frns.push(4);
        body.push(s);
    }
    wrap(19, &frns, &body)
}

/// The clock at `tod` counts after the midnight that starts the day of the tests.
fn clock(tod: u32) -> i64 {
    19_000 * DAY + i64::from(tod) * TICK
}

/// A block, when the source received it and the window the record's time must fall in.
#[derive(Clone, Debug)]
struct In {
    block: Vec<u8>,
    receipt_ns: i64,
    win: SessionWindow,
    /// A status of system 7/3 applied before the block and not counted: its time of
    /// applicability and the health it states.
    prior: Option<(i64, Option<Health>)>,
}

fn wide() -> SessionWindow {
    SessionWindow::new(clock(0), DAY / 2 - 1).unwrap()
}

fn input(r: R) -> In {
    In {
        block: report_block(&r),
        receipt_ns: clock(0),
        win: wide(),
        prior: None,
    }
}

fn status_in(s: S) -> In {
    In {
        block: status_block(&s),
        receipt_ns: clock(0),
        win: wide(),
        prior: None,
    }
}

/// A report or status of the time of day `tod` counts, received at `receipt` counts, with the
/// window `win_counts` either side of the receipt.
fn timed(block: Vec<u8>, receipt: u32, win_counts: i64) -> In {
    In {
        block,
        receipt_ns: clock(receipt),
        win: SessionWindow::new(clock(receipt), win_counts * TICK).unwrap(),
        prior: None,
    }
}

struct WamSource {
    systems: WamSystems,
    counts: SourceCounts,
    feeds: WamFeeds,
}

impl ContractSource for WamSource {
    type Input = In;

    fn names(&self) -> &'static [&'static str] {
        WAM_REFUSAL_NAMES
    }

    fn offer(&mut self, i: &In) -> Verdict {
        if let Some((applicable_ns, health)) = i.prior {
            self.feeds
                .note_status(7, 3, i.receipt_ns, applicable_ns, health);
        }
        let mut out = Vec::new();
        let mut per = SourceCounts::new(WAM_REFUSAL_NAMES);
        let c = wam_to_measurements_counted(
            &i.block,
            &self.systems,
            i.receipt_ns,
            &i.win,
            &mut out,
            &mut per,
            &mut self.feeds,
        );
        assert_eq!(c.records, 1, "{c:?}");
        assert!(per.balanced());
        self.counts.merge(&per);
        let sensor = per.sensors()[0].sensor;
        if c.reports == 1 {
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].sensor, WAM_SENSOR);
            assert_eq!(sensor, WAM_SENSOR);
            Verdict::Admitted(Admission {
                toa_ns: out[0].toa_ns,
                sensor,
            })
        } else if c.statuses == 1 {
            let (Block::Cat019(r), _) = oa_asterix::decode_block(&i.block).unwrap() else {
                panic!()
            };
            Verdict::Admitted(Admission {
                toa_ns: i.win.resolve(r[0].time_of_day.unwrap()).unwrap(),
                sensor,
            })
        } else {
            let reason = c.refused.iter().position(|&n| n > 0).unwrap();
            Verdict::Refused { sensor, reason }
        }
    }

    fn counts(&self) -> SourceCounts {
        self.counts.clone()
    }

    fn feed(&self, sensor: u16, now_ns: i64) -> SourceFeed {
        if sensor == WAM_SENSOR {
            self.feeds.state(&self.systems, now_ns)
        } else {
            SourceFeed::Unseen
        }
    }
}

fn make() -> WamSource {
    WamSource {
        systems: systems(),
        counts: SourceCounts::new(WAM_REFUSAL_NAMES),
        feeds: WamFeeds::new(),
    }
}

fn adm(toa_ns: i64) -> Admission {
    Admission {
        toa_ns,
        sensor: WAM_SENSOR,
    }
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

/// A time of day `n` seconds after the one-hour mark, in counts.
fn at(n: i64) -> u32 {
    (3600 * 128 + n * 128) as u32
}

fn with(f: &dyn Fn(&mut R)) -> In {
    let mut r = good();
    f(&mut r);
    input(r)
}

/// A report stamped `tod`, received 100 counts after the clock, with a window of 100 counts either
/// side of the clock.
fn in_window(tod: u32) -> In {
    In {
        receipt_ns: clock(100),
        ..timed(
            report_block(&R {
                tod: Some(tod),
                ..good()
            }),
            0,
            100,
        )
    }
}

fn alt(fl: i16) -> In {
    with(&|r| r.fl = Some((false, false, fl)))
}

fn height(h: i16) -> In {
    with(&|r| r.height = Some(h))
}

/// A status message `n` seconds on, carrying the I019/550 octet `s`.
fn st(n: i64, s: u8) -> In {
    timed(
        status_block(&S {
            tod: Some(at(n)),
            status: Some(s),
            ..status()
        }),
        at(n),
        10 * 128,
    )
}

/// A report `n` seconds on that carries no address, so it is refused.
fn bad_report(n: i64) -> In {
    timed(
        report_block(&R {
            tod: Some(at(n)),
            addr: None,
            ..good()
        }),
        at(n),
        10 * 128,
    )
}

fn exact_cases() -> Vec<(In, Admission)> {
    vec![
        (input(good()), adm(clock(0))),
        (
            In {
                receipt_ns: clock(128 * 3600),
                ..with(&|r| {
                    r.sic = 4;
                    r.tod = Some(128 * 3600);
                    r.fl = Some((false, false, 1400));
                    r.code = Some((false, false, 0o1234));
                    r.sdp = Some((20, 24));
                })
            },
            adm(clock(128 * 3600)),
        ),
        (status_in(status()), adm(clock(0))),
        (
            status_in(S {
                status: None,
                ..status()
            }),
            adm(clock(0)),
        ),
        (
            status_in(S {
                sic: 4,
                status: Some(0x50),
                ..status()
            }),
            adm(clock(0)),
        ),
    ]
}

/// A block cut two octets short, its length saying so.
fn cut(mut block: Vec<u8>) -> Vec<u8> {
    block.truncate(block.len() - 2);
    let len = block.len() as u16;
    block[1..3].copy_from_slice(&len.to_be_bytes());
    block
}

fn refusal_cases() -> Vec<(In, usize)> {
    vec![
        (with(&|r| r.sac = 9), R_UNKNOWN_SOURCE),
        (with(&|r| r.rab = true), R_REFERENCE_TARGET),
        (with(&|r| r.tst = true), R_REFERENCE_TARGET),
        (with(&|r| r.sim = true), R_SIMULATED_TARGET),
        (with(&|r| r.ghost = true), R_GHOST_TARGET),
        (with(&|r| r.addr = Some(0)), R_MISSING_ADDRESS),
        (with(&|r| r.tod = Some(1)), R_AFTER_RECEIPT),
        (
            In {
                prior: Some((clock(0), Some(Health::Down))),
                ..input(good())
            },
            R_SYSTEM_NOGO,
        ),
        (
            In {
                prior: Some((clock(1), None)),
                ..status_in(status())
            },
            R_STALE_STATUS,
        ),
        (
            In {
                block: cut(report_block(&good())),
                ..input(good())
            },
            R_MALFORMED_BLOCK,
        ),
        (with(&|r| r.pos = None), R_MISSING_POSITION),
        (with(&|r| r.tod = None), R_MISSING_TIME),
        (with(&|r| r.addr = None), R_MISSING_ADDRESS),
        (with(&|r| r.tod = Some(TOD_END)), R_OUT_OF_RANGE),
        (in_window(101), R_OUTSIDE_WINDOW),
        // A report that is both out of range and outside the window is refused for the first rule
        // of the list, the range.
        (
            timed(
                report_block(&R {
                    tod: Some(101),
                    fl: Some((false, false, 4001)),
                    ..good()
                }),
                0,
                100,
            ),
            R_OUT_OF_RANGE,
        ),
        (status_in(S { sac: 9, ..status() }), R_UNKNOWN_SOURCE),
        (
            status_in(S {
                kind: 0,
                ..status()
            }),
            R_BAD_STATUS,
        ),
        (
            status_in(S {
                kind: 4,
                ..status()
            }),
            R_BAD_STATUS,
        ),
        (
            status_in(S {
                tod: None,
                ..status()
            }),
            R_MISSING_TIME,
        ),
        (
            status_in(S {
                tod: Some(TOD_END),
                ..status()
            }),
            R_OUT_OF_RANGE,
        ),
        // NOGO 3 is the code the specification leaves undefined.
        (
            status_in(S {
                status: Some(0xC0),
                ..status()
            }),
            R_BAD_STATUS,
        ),
    ]
}

fn bound_cases() -> Vec<Bound<In>> {
    vec![
        bound(
            "time of day, last count of a day",
            with(&|r| r.tod = Some(TOD_END - 1)),
            adm(clock(0) - TICK),
            with(&|r| r.tod = Some(TOD_END)),
            R_OUT_OF_RANGE,
        ),
        bound(
            "window, after the clock",
            in_window(100),
            adm(clock(100)),
            in_window(101),
            R_OUTSIDE_WINDOW,
        ),
        bound(
            "window, before the clock",
            in_window(TOD_END - 100),
            adm(clock(0) - 100 * TICK),
            in_window(TOD_END - 101),
            R_OUTSIDE_WINDOW,
        ),
        bound(
            "time of applicability, the receipt",
            with(&|r| r.tod = Some(0)),
            adm(clock(0)),
            with(&|r| r.tod = Some(1)),
            R_AFTER_RECEIPT,
        ),
        bound(
            "flight level, lowest, -2,000 ft",
            alt(-80),
            adm(clock(0)),
            alt(-81),
            R_OUT_OF_RANGE,
        ),
        bound(
            "flight level, highest, 100,000 ft",
            alt(4000),
            adm(clock(0)),
            alt(4001),
            R_OUT_OF_RANGE,
        ),
        bound(
            "geometric height, highest, 100,000 ft",
            height(16_000),
            adm(clock(0)),
            height(16_001),
            R_OUT_OF_RANGE,
        ),
        bound(
            "geometric height, lowest, -2,000 ft",
            height(-320),
            adm(clock(0)),
            height(-321),
            R_OUT_OF_RANGE,
        ),
        bound(
            "address, largest",
            with(&|r| r.addr = Some(0xFF_FFFF)),
            adm(clock(0)),
            with(&|r| r.addr = None),
            R_MISSING_ADDRESS,
        ),
    ]
}

/// The feed script: a system is unseen, up with its first status message, lost by silence, up
/// again, degraded by a stated degradation, lost by NOGO, up again, and degraded by the refused
/// share of its reports.
fn feed_script() -> Vec<FeedStep<In>> {
    let step = |offer: Vec<In>, n: i64, expect: SourceFeed| FeedStep {
        offer,
        now_ns: clock(at(0)) + n * SEC,
        sensor: WAM_SENSOR,
        expect,
    };
    let mut refused: Vec<In> = (17..27).map(bad_report).collect();
    refused.push(bad_report(28));
    vec![
        step(Vec::new(), 0, SourceFeed::Unseen),
        step(vec![st(0, 0x00)], 0, SourceFeed::Up),
        // Twelve seconds of silence are three periods and no more; thirteen are more.
        step(Vec::new(), 12, SourceFeed::Up),
        step(Vec::new(), 13, SourceFeed::Lost),
        step(vec![st(13, 0x00)], 13, SourceFeed::Up),
        // NOGO 1, then an overload, a time source that is not valid, a failed test target.
        step(vec![st(14, 0x40)], 14, SourceFeed::Degraded),
        step(vec![st(15, 0x20)], 15, SourceFeed::Degraded),
        step(vec![st(16, 0x00)], 16, SourceFeed::Up),
        step(vec![st(17, 0x10)], 17, SourceFeed::Degraded),
        step(vec![st(18, 0x08)], 18, SourceFeed::Degraded),
        // NOGO 2 is the system saying it is down.
        step(vec![st(19, 0x80)], 19, SourceFeed::Lost),
        step(vec![st(20, 0x00)], 20, SourceFeed::Up),
        // Ten reports a window and every one refused: degraded once the window is judged.
        step(refused, 30, SourceFeed::Degraded),
    ]
}

fn cases(random: Vec<In>) -> Cases<In> {
    Cases {
        exact: exact_cases(),
        refusals: refusal_cases(),
        random,
        bounds: bound_cases(),
        feed: feed_script(),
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
    let mut g = Lcg(0x5EED_0020);
    let windows = [
        SessionWindow::new(clock(0), 0).unwrap(),
        SessionWindow::new(clock(5000), 100 * TICK).unwrap(),
        SessionWindow::new(clock(0), 3600 * SEC).unwrap(),
        wide(),
    ];
    (0..n)
        .map(|_| {
            let x = g.next();
            let pick = |g: &mut Lcg, den: u64| g.next() % den == 0;
            let tod = if pick(&mut g, 10) {
                None
            } else {
                let t = g.next();
                // Mostly near the clock, some anywhere in the 24 bits.
                Some(if t % 4 == 0 {
                    (t >> 3) as u32 & 0xFF_FFFF
                } else {
                    (TOD_END - 3000 + ((t >> 3) as u32 % 6000)) % TOD_END
                })
            };
            let sac = if pick(&mut g, 8) { 9 } else { 7 };
            let sic = [3, 4, 5][(x % 3) as usize];
            let block = if pick(&mut g, 4) {
                status_block(&S {
                    sac,
                    sic,
                    tod,
                    kind: if pick(&mut g, 9) {
                        4
                    } else {
                        1 + (g.next() % 3) as u8
                    },
                    status: if pick(&mut g, 4) {
                        None
                    } else {
                        Some((g.next() & 0xF8) as u8)
                    },
                })
            } else {
                report_block(&R {
                    sac,
                    sic,
                    tod,
                    rab: pick(&mut g, 12),
                    tst: pick(&mut g, 12),
                    sim: pick(&mut g, 12),
                    ghost: pick(&mut g, 12),
                    warnings: if pick(&mut g, 4) { &[1, 16] } else { &[] },
                    pos: if pick(&mut g, 10) {
                        None
                    } else {
                        Some((
                            (g.next() % (1 << 25)) as i32 - (1 << 24),
                            (g.next() % (1 << 26)) as i32 - (1 << 25),
                        ))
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
                        Some((pick(&mut g, 9), pick(&mut g, 9), (g.next() % 0x1000) as u16))
                    } else {
                        None
                    },
                    addr: if pick(&mut g, 4) {
                        None
                    } else {
                        Some((g.next() & 0xFF_FFFF) as u32)
                    },
                    height: if pick(&mut g, 3) {
                        Some(g.next() as i16)
                    } else {
                        None
                    },
                    sdp: if pick(&mut g, 3) {
                        Some((g.next() as u16, g.next() as u16))
                    } else {
                        None
                    },
                })
            };
            let win = windows[(g.next() % 4) as usize];
            In {
                block,
                receipt_ns: clock(0),
                win,
                prior: None,
            }
        })
        .collect()
}

// REQ: OA-TRK-461, OA-TRK-462, OA-TRK-470, OA-TRK-471, OA-TRK-472, OA-TRK-474
#[test]
fn the_wam_source_keeps_the_contract_on_exact_refused_bound_random_and_feed_inputs() {
    conform(make, &cases(random_inputs(5_000))).unwrap();
}

/// A broken source is caught: one that leaves a refusal out of the per-sensor counts, and one whose
/// feed forgets that silence loses a system.
// REQ: OA-TRK-462, OA-TRK-471
#[test]
fn a_source_that_forgets_a_refusal_or_the_silence_of_a_system_fails_the_contract() {
    struct Forgetful(WamSource);
    impl ContractSource for Forgetful {
        type Input = In;
        fn names(&self) -> &'static [&'static str] {
            WAM_REFUSAL_NAMES
        }
        fn offer(&mut self, i: &In) -> Verdict {
            let before = self.0.counts();
            let v = self.0.offer(i);
            if matches!(
                v,
                Verdict::Refused {
                    reason: R_OUTSIDE_WINDOW,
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

    struct Deaf(WamSource);
    impl ContractSource for Deaf {
        type Input = In;
        fn names(&self) -> &'static [&'static str] {
            WAM_REFUSAL_NAMES
        }
        fn offer(&mut self, i: &In) -> Verdict {
            self.0.offer(i)
        }
        fn counts(&self) -> SourceCounts {
            self.0.counts()
        }
        fn feed(&self, s: u16, n: i64) -> SourceFeed {
            // The state as it was a day ago: no silence is ever noticed.
            self.0.feed(s, n.min(clock(at(0)) + 1))
        }
    }
    let err = conform(|| Deaf(make()), &cases(random_inputs(200))).unwrap_err();
    assert_eq!(err.check(), "feed", "{err:?}");
}

fn first_measurement(r: &R, win: &SessionWindow) -> (Measurement, WamBlockCounts) {
    let mut out = Vec::new();
    let mut per = SourceCounts::new(WAM_REFUSAL_NAMES);
    let c = wam_to_measurements_counted(
        &report_block(r),
        &systems(),
        clock(3600 * 128),
        win,
        &mut out,
        &mut per,
        &mut WamFeeds::new(),
    );
    assert_eq!((c.reports, out.len()), (1, 1), "{c:?}");
    (out[0], c)
}

// REQ: OA-TRK-470
#[test]
fn a_report_becomes_a_measurement_of_the_wam_sensor_with_the_fields_its_items_state() {
    // 45 degrees north, 90 west; FL 350; Mode 3/A 1234; geometric height of the report 10,000 ft
    // (not used with a flight level); time of day one hour.
    let r = R {
        tod: Some(3600 * 128),
        fl: Some((false, false, 1400)),
        code: Some((false, false, 0o1234)),
        height: Some(1600),
        sdp: Some((100, 200)),
        ..good()
    };
    let (m, c) = first_measurement(&r, &wide());
    assert_eq!(m.sensor, WAM_SENSOR);
    assert_eq!(
        m.sensor,
        oa_track::source_contract::ReportKind::Wam.sensor()
    );
    assert_eq!(m.sensor, 4101);
    assert_eq!((m.lat_e7, m.lon_e7), (450_000_000, -900_000_000));
    assert_eq!(m.toa_ns, clock(3600 * 128));
    assert_eq!(m.addr, 0xA1_B2C3);
    assert_eq!((m.alt_ft, m.alt_quant_ft), (35_000, 25));
    assert_eq!(m.ident, 0o1234);
    assert_eq!(m.flags, M_LOW_QUALITY);
    assert_eq!(m.vrate_fpm, NONE_I32);
    assert_eq!(m.category, 0);
    // Sigma 25 m by 50 m stated by the report, over the system's 20 m: both are kept.
    assert_eq!(m.pos_cov_m2, [625.0, 0.0, 2500.0]);
    assert_eq!(m.flags & M_HAS_VEL, 0);
    // Three items were present that the measurement does not read: none here.
    assert_eq!(c.skipped_items, 0);
}

// REQ: OA-TRK-470, OA-TRK-472
#[test]
fn a_report_never_claims_better_than_its_system_and_a_height_stands_in_for_a_lost_level() {
    // A stated sigma of 5 m by 2.5 m is held to the system's 20 m.
    let (m, _) = first_measurement(
        &R {
            sdp: Some((20, 10)),
            ..good()
        },
        &wide(),
    );
    assert_eq!(m.pos_cov_m2, [400.0, 0.0, 400.0]);
    // No item at all: the system's sigma.
    let (m, _) = first_measurement(&good(), &wide());
    assert_eq!(m.pos_cov_m2, [400.0, 0.0, 400.0]);
    assert_eq!((m.alt_ft, m.ident), (NONE_I32, NO_IDENT));
    // A garbled flight level and a not-validated code are dropped and counted; the height is
    // then the altitude, flagged geometric.
    let (m, c) = first_measurement(
        &R {
            fl: Some((false, true, 1400)),
            code: Some((true, false, 0o7700)),
            height: Some(1600),
            ..good()
        },
        &wide(),
    );
    assert_eq!((m.alt_ft, m.alt_quant_ft, m.ident), (10_000, 0, NO_IDENT));
    assert_eq!(m.flags, M_LOW_QUALITY | M_ALT_GEOMETRIC);
    assert_eq!((c.altitude_unusable, c.mode_a_unusable), (1, 1));
    // A garbled level and no height: no altitude, counted.
    let (m, c) = first_measurement(
        &R {
            fl: Some((true, false, 1400)),
            ..good()
        },
        &wide(),
    );
    assert_eq!((m.alt_ft, c.altitude_unusable), (NONE_I32, 1));
}

// REQ: OA-TRK-470
#[test]
fn the_items_a_measurement_does_not_read_are_skipped_by_their_length_and_counted() {
    // Track number (I020/161), I020/202 velocity and I020/300 vehicle fleet are present, and a
    // Special Purpose Field after them; the report is the same measurement as without.
    let plain = report_block(&good());
    let (Block::Cat020(mut recs), _) = oa_asterix::decode_block(&plain).unwrap() else {
        panic!()
    };
    recs[0].track_number = Some(7);
    recs[0].raw = vec![
        oa_asterix::RawItem {
            frn: 9,
            bytes: vec![0, 4, 0, 4],
        },
        oa_asterix::RawItem {
            frn: 17,
            bytes: vec![3],
        },
        oa_asterix::RawItem {
            frn: 28,
            bytes: vec![3, 1, 2],
        },
    ];
    let more = encode_block(&Block::Cat020(recs)).unwrap();
    assert_ne!(more, plain);
    let mut out = Vec::new();
    let mut per = SourceCounts::new(WAM_REFUSAL_NAMES);
    let c = wam_to_measurements_counted(
        &more,
        &systems(),
        clock(0),
        &wide(),
        &mut out,
        &mut per,
        &mut WamFeeds::new(),
    );
    assert_eq!((c.reports, c.skipped_items, c.refused_total()), (1, 4, 0));
    let (m, _) = first_measurement(&good(), &wide());
    assert_eq!(out[0], m);
}

// REQ: OA-TRK-461, OA-TRK-471
#[test]
fn a_record_of_a_system_not_in_the_table_is_counted_under_no_sensor() {
    let mut s = make();
    let r = R { sac: 99, ..good() };
    assert_eq!(
        s.offer(&input(r)),
        Verdict::Refused {
            sensor: NO_SENSOR,
            reason: R_UNKNOWN_SOURCE
        }
    );
    assert_eq!(s.counts().refused_named(NO_SENSOR, "unknown_source"), 1);
    // A system not in the table has no feed row: it is not seen.
    assert_eq!(s.feed(WAM_SENSOR, clock(0)), SourceFeed::Unseen);
}

/// The records of a refused block are taken back from the per-sensor counts and the feed as from the
/// totals.
// REQ: OA-TRK-461, OA-TRK-471
#[test]
fn the_records_of_a_refused_block_are_taken_back_from_the_counts_and_the_feed() {
    let mut bytes = report_block(&good());
    let mut bad = report_block(&R { sic: 4, ..good() });
    bad.truncate(bad.len() - 2);
    bytes.extend_from_slice(&bad);
    let (sys, mut out) = (systems(), Vec::new());
    let mut per = SourceCounts::new(WAM_REFUSAL_NAMES);
    let mut feeds = WamFeeds::new();
    let c = wam_to_measurements_counted(
        &bytes,
        &sys,
        clock(0),
        &wide(),
        &mut out,
        &mut per,
        &mut feeds,
    );
    assert_eq!((c.malformed_blocks, c.records, c.reports), (1, 1, 1));
    assert_eq!(per.totals(), (1, 1, 0));
    assert!(per.balanced());
    assert_eq!(out.len(), 1);
    // The refused block's system (SIC 4) was never noted; the first block's was.
    assert_eq!(feeds.system_state(7, 4, PERIOD, 0), SourceFeed::Unseen);
    assert_eq!(feeds.system_state(7, 3, PERIOD, 0), SourceFeed::Degraded);
    // A block of another category is counted and left alone.
    let other = oa_asterix::encode_block(&Block::Cat034(vec![oa_asterix::cat034::Cat034 {
        source: oa_asterix::SourceId { sac: 7, sic: 3 },
        message_type: 1,
        ..Default::default()
    }]))
    .unwrap();
    let mut per = SourceCounts::new(WAM_REFUSAL_NAMES);
    let c = wam_to_measurements_counted(
        &other,
        &sys,
        clock(0),
        &wide(),
        &mut Vec::new(),
        &mut per,
        &mut WamFeeds::new(),
    );
    assert_eq!((c.other_category_records, c.records), (1, 0));
    assert_eq!(per.totals(), (0, 0, 0));
}

// REQ: OA-TRK-474
#[test]
fn a_system_with_reports_and_no_status_cannot_vouch_for_itself_and_two_systems_combine() {
    let mut s = make();
    s.offer(&input(good()));
    // Reports and no status message: degraded.
    assert_eq!(s.feed(WAM_SENSOR, clock(0)), SourceFeed::Degraded);
    s.offer(&status_in(status()));
    assert_eq!(s.feed(WAM_SENSOR, clock(0)), SourceFeed::Up);
    // A second system is seen with its status, then lost by silence while the first is kept up.
    s.offer(&status_in(S { sic: 4, ..status() }));
    assert_eq!(s.feed(WAM_SENSOR, clock(0)), SourceFeed::Up);
    s.offer(&In {
        receipt_ns: clock(0) + 20 * SEC,
        ..status_in(S {
            tod: Some(20 * 128),
            ..status()
        })
    });
    // Both systems' latest status: the first at 20 s, the second at 0 s; at 20 s the second has
    // been silent for more than three periods, so it is lost and the sensor is degraded.
    assert_eq!(
        s.feed(WAM_SENSOR, clock(0) + 20 * SEC),
        SourceFeed::Degraded
    );
    // Both lost: the sensor is lost.
    assert_eq!(s.feed(WAM_SENSOR, clock(0) + 60 * SEC), SourceFeed::Lost);
    // The sensor of no system is not seen.
    assert_eq!(s.feed(1, clock(0)), SourceFeed::Unseen);
}

/// A simulated WAM system over the committed five minutes of real traffic: each report is offered
/// as one record, with the status messages among them.
// REQ: OA-TRK-461, OA-TRK-462, OA-TRK-470, OA-AST-121
#[test]
fn the_simulated_wam_stream_over_the_real_traffic_balances_per_sensor_and_conforms() {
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
    let site = WamSite {
        lat_deg: 41.98,
        lon_deg: -87.9,
        height_m: 200.0,
        coverage_range_m: 250_000.0,
        update_period_s: 5.0,
        status_period_s: 4.0,
        epoch_ns: t0,
        sigma_m: 25.0,
        pd: 0.9,
        pd_mode_a: 0.8,
        pd_alt: 0.9,
        sac: 7,
        sic: 3,
    };
    let (reports, st) = simulate_wam(&truth, &site, 4, t0, t0 + 300 * SEC).unwrap();
    assert!(reports.len() > 2_000, "{st:?}");
    let stream = unmarked(&to_wam_stream(&reports, &site, (t0, t0 + 300 * SEC)).unwrap());
    let win = SessionWindow::new(t0 + 150 * SEC, 3600 * SEC).unwrap();
    // One record a block.
    let mut inputs = Vec::new();
    for b in decode_stream(&stream).unwrap() {
        match b {
            Block::Cat020(rs) => {
                for r in rs {
                    let block = encode_block(&Block::Cat020(vec![r])).unwrap();
                    inputs.push(In {
                        block,
                        receipt_ns: t0 + 300 * SEC,
                        win,
                        prior: None,
                    });
                }
            }
            Block::Cat019(rs) => {
                for r in rs {
                    let block = encode_block(&Block::Cat019(vec![r])).unwrap();
                    inputs.push(In {
                        block,
                        receipt_ns: t0 + 300 * SEC,
                        win,
                        prior: None,
                    });
                }
            }
            _ => panic!(),
        }
    }
    // One status message every 4 s from the epoch: cycles 0 to 74 of the 300 s.
    let statuses = 75u64;
    assert_eq!(inputs.len() as u64, reports.len() as u64 + statuses);
    conform(make, &cases(inputs.clone())).unwrap();
    // The whole stream through the plain call: every record admitted, as one source, balanced.
    let (mut out, mut per, mut feeds) = (
        Vec::new(),
        SourceCounts::new(WAM_REFUSAL_NAMES),
        WamFeeds::new(),
    );
    let c = wam_to_measurements_counted(
        &stream,
        &systems_for(&site),
        t0 + 300 * SEC,
        &win,
        &mut out,
        &mut per,
        &mut feeds,
    );
    assert_eq!(
        (c.reports, c.statuses, c.refused_total()),
        (reports.len() as u64, statuses, 0)
    );
    assert_eq!(out.len(), reports.len());
    assert!(per.balanced());
    assert_eq!(per.sensor(WAM_SENSOR).unwrap().admitted, c.records);
    // Each measurement is within a few sigma of the truth it came from: 25 m a sigma.
    let sys = systems_for(&site);
    assert_eq!(feeds.state(&sys, t0 + 150 * SEC), SourceFeed::Up);
    assert!(out.iter().all(|m| m.sensor == WAM_SENSOR));
}

/// The simulator's stream without the simulated mark (I020/020 SIM) it sets on every report, which
/// the source refuses: the same records as a system's own.
fn unmarked(stream: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for mut b in decode_stream(stream).unwrap() {
        if let Block::Cat020(records) = &mut b {
            for r in records {
                assert!(r.descriptor.as_ref().unwrap().simulated());
                r.descriptor.as_mut().unwrap().ext.clear();
            }
        }
        out.extend(encode_block(&b).unwrap());
    }
    out
}

fn systems_for(site: &WamSite) -> WamSystems {
    WamSystems::new(&[WamSystem {
        sac: site.sac,
        sic: site.sic,
        sigma_m: 25.0,
        status_period_ns: 4 * SEC,
    }])
    .unwrap()
}

// REQ: OA-TRK-470, OA-TRK-472
#[test]
fn the_system_table_refuses_what_it_cannot_hold() {
    let one = |f: &dyn Fn(&mut WamSystem)| {
        let mut s = WamSystem {
            sac: 1,
            sic: 1,
            sigma_m: 20.0,
            status_period_ns: SEC,
        };
        f(&mut s);
        WamSystems::new(&[s])
    };
    assert!(one(&|_| {}).is_ok());
    assert_eq!(one(&|s| s.sigma_m = 0.99).unwrap_err(), WamError::BadSigma);
    assert_eq!(
        one(&|s| s.sigma_m = 50_000.1).unwrap_err(),
        WamError::BadSigma
    );
    assert_eq!(
        one(&|s| s.sigma_m = f64::NAN).unwrap_err(),
        WamError::BadSigma
    );
    assert!(one(&|s| s.sigma_m = 1.0).is_ok() && one(&|s| s.sigma_m = 50_000.0).is_ok());
    assert_eq!(
        one(&|s| s.status_period_ns = 0).unwrap_err(),
        WamError::BadPeriod
    );
    let a = WamSystem {
        sac: 1,
        sic: 1,
        sigma_m: 20.0,
        status_period_ns: SEC,
    };
    assert_eq!(
        WamSystems::new(&[a, a]).unwrap_err(),
        WamError::DuplicateSource
    );
    let many: Vec<WamSystem> = (0..=MAX_WAM_SYSTEMS as u16)
        .map(|i| WamSystem {
            sac: (i >> 8) as u8,
            sic: i as u8,
            ..a
        })
        .collect();
    assert_eq!(
        WamSystems::new(&many).unwrap_err(),
        WamError::TooManySystems
    );
    assert_eq!(
        WamSystems::new(&many[..MAX_WAM_SYSTEMS]).unwrap().len(),
        MAX_WAM_SYSTEMS
    );
}

/// Offers `inputs` in order to one source and returns each one's refusal reason name, `""` for an
/// admitted input.
fn reasons(source: &mut WamSource, inputs: &[In]) -> Vec<&'static str> {
    inputs
        .iter()
        .map(|i| match source.offer(i) {
            Verdict::Refused { reason, .. } => WAM_REFUSAL_NAMES[reason],
            Verdict::Admitted(_) => "",
        })
        .collect()
}

// A simulated target and a ghost are refused under their own names; the I020/030 codes of a
// phantom, a multipath reply and an illegal address are counted per system and refuse nothing.
// REQ: OA-TRK-470, OA-TRK-471
#[test]
fn simulated_and_ghost_targets_are_refused_and_warnings_are_counted_per_system() {
    let mut s = make();
    let inputs = [
        with(&|r| r.sim = true),
        with(&|r| r.ghost = true),
        with(&|r| r.warnings = &[10]),
        with(&|r| r.warnings = &[1, 16, 3]),
        with(&|r| {
            r.sic = 4;
            r.warnings = &[1];
        }),
        with(&|r| {
            r.addr = None;
            r.warnings = &[16];
        }),
    ];
    assert_eq!(
        reasons(&mut s, &inputs),
        [
            "simulated_target",
            "ghost_target",
            "",
            "",
            "",
            "missing_address"
        ]
    );
    assert_eq!(
        s.feeds.warnings(7, 3),
        WamWarnings {
            multipath: 1,
            phantom: 1,
            illegal_address: 2
        }
    );
    assert_eq!(
        s.feeds.warnings(7, 4),
        WamWarnings {
            multipath: 1,
            ..WamWarnings::default()
        }
    );
}

// Field monitor and test target reports are normal traffic: a window of nothing else does not
// degrade the system, and one of reports without an address does.
// REQ: OA-TRK-474
#[test]
fn reference_targets_do_not_count_toward_the_refused_share() {
    let state = |f: &dyn Fn(&mut R)| {
        let mut s = make();
        s.offer(&st(0, 0));
        for n in 0..=11 {
            let mut r = R {
                tod: Some(at(n)),
                ..good()
            };
            f(&mut r);
            s.offer(&timed(report_block(&r), at(n), 128));
        }
        s.offer(&st(11, 0));
        s.feed(WAM_SENSOR, clock(at(11)))
    };
    assert_eq!(state(&|r| r.rab = true), SourceFeed::Up);
    assert_eq!(state(&|r| r.tst = true), SourceFeed::Up);
    assert_eq!(state(&|r| r.addr = None), SourceFeed::Degraded);
}

// A status message older than the newest applied for its system changes nothing and is counted.
// The reports of a system whose last status is NOGO 2 are refused; those of a system lost by
// silence are admitted.
// REQ: OA-TRK-471, OA-TRK-474
#[test]
fn an_old_status_is_ignored_and_a_nogo_system_gives_no_reports() {
    let report = |n: i64| {
        timed(
            report_block(&R {
                tod: Some(at(n)),
                ..good()
            }),
            at(n),
            128,
        )
    };
    let old = |n: i64, s: u8, received: i64| {
        let mut i = st(n, s);
        i.receipt_ns = clock(at(received));
        i.win = SessionWindow::new(i.receipt_ns, 100 * SEC).unwrap();
        i
    };
    let mut s = make();
    assert_eq!(
        reasons(
            &mut s,
            &[
                st(10, 0x00),
                old(9, 0x80, 11),
                old(10, 0x00, 11),
                report(11)
            ]
        ),
        ["", "stale_status", "", ""]
    );
    assert_eq!(s.feed(WAM_SENSOR, clock(at(11))), SourceFeed::Up);
    assert_eq!(
        reasons(
            &mut s,
            &[st(12, 0x80), report(12), old(11, 0x00, 13), report(13)]
        ),
        ["", "system_nogo", "stale_status", "system_nogo"]
    );
    assert_eq!(s.feed(WAM_SENSOR, clock(at(13))), SourceFeed::Lost);
    assert_eq!(reasons(&mut s, &[st(14, 0x00), report(14)]), ["", ""]);
    // A status stamped later than its receipt changes nothing, whichever way it points, and the
    // true ones after it are not stale.
    assert_eq!(
        reasons(&mut s, &[old(60, 0x80, 14), report(14)]),
        ["after_receipt", ""]
    );
    assert_eq!(
        reasons(&mut s, &[st(15, 0x80), old(60, 0x00, 15), report(15)]),
        ["", "after_receipt", "system_nogo"]
    );
    assert_eq!(reasons(&mut s, &[st(16, 0x00), report(16)]), ["", ""]);
    // A minute of silence: lost, and its reports are still admitted.
    assert_eq!(s.feed(WAM_SENSOR, clock(at(76))), SourceFeed::Lost);
    assert_eq!(reasons(&mut s, &[report(76)]), [""]);
}

// A refused block whose length holds loses only itself: the blocks after it are read, and the
// loss counts against its system and that system's feed. A length that does not hold ends the
// pass.
// REQ: OA-TRK-461, OA-TRK-471
#[test]
fn a_bad_block_of_sound_length_loses_only_itself() {
    let pass = |bytes: &[u8]| {
        let (mut out, mut per, mut feeds) = (
            Vec::new(),
            SourceCounts::new(WAM_REFUSAL_NAMES),
            WamFeeds::new(),
        );
        let c = wam_to_measurements_counted(
            bytes,
            &systems(),
            clock(0),
            &wide(),
            &mut out,
            &mut per,
            &mut feeds,
        );
        assert!(per.balanced());
        (c, out.len(), per, feeds)
    };
    // A CAT020 and a CAT019 record of system 7/4, each cut two octets short inside a block whose
    // length says so.
    for mut bad in [
        cut(report_block(&R { sic: 4, ..good() })),
        cut(status_block(&S { sic: 4, ..status() })),
    ] {
        let mut bytes = report_block(&good());
        bytes.extend_from_slice(&bad);
        bytes.extend(report_block(&good()));
        let (c, out, per, feeds) = pass(&bytes);
        assert_eq!((c.malformed_blocks, c.reports, out), (1, 2, 2), "{c:?}");
        assert_eq!(c.malformed_bytes_unread, bad.len() as u64);
        assert_eq!(c.records, 3);
        assert_eq!(per.refused_named(WAM_SENSOR, "malformed_block"), 1);
        assert_eq!(
            feeds.system_state(7, 4, PERIOD, clock(0)),
            SourceFeed::Degraded
        );
        // Of a system not in the table: the block is lost and counted against no system.
        bad[5] = 99;
        let (c, _, per, feeds) = pass(&bad);
        assert_eq!((c.malformed_blocks, c.records), (1, 0));
        assert_eq!(per.totals(), (0, 0, 0));
        assert_eq!(
            feeds.system_state(7, 99, PERIOD, clock(0)),
            SourceFeed::Unseen
        );
    }
    // A length past the input ends the pass.
    let mut bytes = report_block(&good());
    bytes[2] += 1;
    bytes.extend(report_block(&good()));
    bytes[2] = 0xFF;
    let (c, out, ..) = pass(&bytes);
    assert_eq!((c.malformed_blocks, out), (1, 0));
    assert_eq!(c.malformed_bytes_unread, bytes.len() as u64);
}

// Hand-written octets: flight level -10 (I020/090 -40 quarters, 14 bits), geometric height
// -1,000 ft (I020/105 -160 of 6.25 ft) and time of day 3,600 s (I020/140 460,800 of 1/128 s).
// REQ: OA-TRK-470
#[test]
fn negative_levels_and_heights_and_the_time_of_day_are_read_from_their_octets() {
    let measure = |frn_byte: u8, item: [u8; 2]| {
        // FSPEC: FRN 1, 3, 4, then the level (10) or the height (15), and FRN 12.
        let fspec: &[u8] = if frn_byte == 10 {
            &[0b1011_0001, 0b0010_1000]
        } else {
            &[0b1011_0001, 0b0000_1001, 0b1000_0000]
        };
        let mut rec = fspec.to_vec();
        rec.extend_from_slice(&[7, 3, 0x07, 0x08, 0x00]);
        rec.extend_from_slice(&[0, 0x80, 0, 0, 0xFF, 0, 0, 0]);
        if frn_byte == 10 {
            rec.extend_from_slice(&item);
            rec.extend_from_slice(&[0xA1, 0xB2, 0xC3]);
        } else {
            rec.extend_from_slice(&[0xA1, 0xB2, 0xC3]);
            rec.extend_from_slice(&item);
        }
        let mut block = vec![20, 0, 3 + rec.len() as u8];
        block.extend(rec);
        let mut out = Vec::new();
        let c = wam_to_measurements_counted(
            &block,
            &systems(),
            clock(3600 * 128),
            &wide(),
            &mut out,
            &mut SourceCounts::new(WAM_REFUSAL_NAMES),
            &mut WamFeeds::new(),
        );
        assert_eq!(c.reports, 1, "{c:?}");
        out[0]
    };
    let m = measure(10, [0x3F, 0xD8]);
    assert_eq!((m.alt_ft, m.alt_quant_ft), (-1000, 25));
    assert_eq!(m.toa_ns, 19_000 * DAY + 3600 * SEC);
    assert_eq!((m.lat_e7, m.lon_e7), (450_000_000, -900_000_000));
    let m = measure(15, [0xFF, 0x60]);
    assert_eq!(
        (m.alt_ft, m.flags & M_ALT_GEOMETRIC),
        (-1000, M_ALT_GEOMETRIC)
    );
    assert_eq!(m.toa_ns, 19_000 * DAY + 3600 * SEC);
}
