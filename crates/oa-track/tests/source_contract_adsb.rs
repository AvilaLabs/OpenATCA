//! The ADS-B adapter against the source contract (OA-TRK-461 to OA-TRK-464, OA-ADSB-180 to
//! OA-ADSB-183): every report is admitted as a measurement of its kind's sensor or removed with one
//! named reason, counted per sensor; ADS-R, TIS-B and multilateration reports are tracked in live
//! mode and removed in quality mode with their own counts.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_adsb::{
    reports_extend, reports_push, Reports, Row, F_STALE, NONE_U8, ROW_EMPTY, SOURCE_NAMES,
};
use oa_track::adsb::{
    adsb_measurements, adsb_measurements_with_cache, report_kind_of_source, AdsbConfig, AdsbFeeds,
    AdsbQualityCache, ADSB_REFUSAL_NAMES, LIVE_ADSB_CONFIG,
};
use oa_track::source_contract::{
    conform, Admission, Bound, Cases, ContractSource, FeedStep, ReportKind, SourceCounts,
    SourceFeed, Verdict, REPORT_KINDS,
};
use oa_track::M_LOW_QUALITY;

const S: i64 = 1_000_000_000;

/// The adapter as the contract drives it: one report at a time through the real adapter, its own
/// per-kind counts merged, the feed state of each kind noted at the report's time.
struct AdsbSource {
    cfg: AdsbConfig,
    cache: AdsbQualityCache,
    counts: SourceCounts,
    feeds: AdsbFeeds,
}

impl AdsbSource {
    fn new(cfg: AdsbConfig) -> Self {
        AdsbSource {
            cfg,
            cache: AdsbQualityCache::default(),
            counts: SourceCounts::new(ADSB_REFUSAL_NAMES),
            feeds: AdsbFeeds::new(),
        }
    }
}

fn reports(rows: &[Row]) -> Reports {
    let mut r = Reports::default();
    for x in rows {
        reports_push(&mut r, x);
    }
    r
}

impl ContractSource for AdsbSource {
    type Input = Row;

    fn names(&self) -> &'static [&'static str] {
        ADSB_REFUSAL_NAMES
    }

    fn offer(&mut self, row: &Row) -> Verdict {
        let (m, stats) =
            adsb_measurements_with_cache(&reports(&[*row]), &self.cfg, &mut self.cache);
        self.counts.merge(&stats.contract_counts());
        let kind = report_kind_of_source(row.source);
        self.feeds.note(kind, row.time_ns, !m.is_empty());
        match m.first() {
            Some(m) => Verdict::Admitted(Admission {
                toa_ns: m.toa_ns,
                sensor: m.sensor,
            }),
            None => {
                // Nothing past the quality reasons is ever counted.
                assert!(stats
                    .removed
                    .iter()
                    .skip(ADSB_REFUSAL_NAMES.len())
                    .all(|&c| c == 0));
                let reason = stats.removed.iter().position(|&c| c > 0).unwrap();
                Verdict::Refused {
                    sensor: kind.sensor(),
                    reason,
                }
            }
        }
    }

    fn counts(&self) -> SourceCounts {
        self.counts.clone()
    }

    fn feed(&self, sensor: u16, now_ns: i64) -> SourceFeed {
        match ReportKind::of_sensor(sensor) {
            Some(kind) => self.feeds.state(kind, now_ns),
            None => SourceFeed::Unseen,
        }
    }
}

/// A report that passes the 91.227 bar, from a direct ADS-B source, at `t_s` seconds.
fn good(t_s: i64, icao: u32) -> Row {
    Row {
        time_ns: t_s * S,
        icao,
        lat_e7: 419_000_000,
        lon_e7: -883_000_000,
        baro_alt_ft: 35_000,
        gs_dkt: 4500,
        track_ddeg: 900,
        vrate_fpm: 0,
        nic: 8,
        nac_p: 9,
        nac_v: 2,
        sil: 3,
        version: 2,
        source: 0,
        ..ROW_EMPTY
    }
}

fn admits(row: &Row, kind: ReportKind) -> Admission {
    Admission {
        toa_ns: row.time_ns,
        sensor: kind.sensor(),
    }
}

/// The feed script of the direct kind: seen, up, a window that refuses most of it, lost, back.
fn feed_script() -> Vec<FeedStep<Row>> {
    let step = |offer: Vec<Row>, now_s: i64, expect| FeedStep {
        offer,
        now_ns: now_s * S,
        sensor: ReportKind::Direct.sensor(),
        expect,
    };
    let stale = |t_s: i64| Row {
        flags: F_STALE,
        ..good(t_s, 0x400001)
    };
    vec![
        step(vec![], 0, SourceFeed::Unseen),
        step(vec![good(1, 1), good(2, 1), good(3, 1)], 4, SourceFeed::Up),
        // Twelve refusals in the window that opens at 61 s: not judged until it ends.
        step(
            std::iter::once(good(62, 1))
                .chain((63..75).map(stale))
                .collect(),
            74,
            SourceFeed::Up,
        ),
        step(vec![good(125, 1)], 126, SourceFeed::Degraded),
        step(vec![], 186, SourceFeed::Lost),
        step(
            (190..200).map(|t| good(t, 1)).collect(),
            199,
            SourceFeed::Degraded,
        ),
        step(vec![good(245, 1)], 246, SourceFeed::Up),
    ]
}

/// A fixed-seed stream of reports of every source type, valid and not, with every field varied.
fn random_rows(n: usize) -> Vec<Row> {
    let mut x = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    (0..n)
        .map(|i| {
            let r = next();
            let mut row = good(i as i64 / 4, (r >> 40) as u32 & 0xff);
            row.source = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, NONE_U8][(r % 15) as usize];
            row.nac_p = [NONE_U8, 5, 7, 8, 9, 11][((r >> 8) % 6) as usize];
            row.nic = [NONE_U8, 5, 6, 7, 8][((r >> 12) % 5) as usize];
            row.sil = [NONE_U8, 1, 2, 3][((r >> 16) % 4) as usize];
            row.version = [NONE_U8, 0, 1, 2][((r >> 20) % 4) as usize];
            if (r >> 24) % 11 == 0 {
                row.flags |= F_STALE;
            }
            if (r >> 28) % 13 == 0 {
                row.lat_e7 = 900_000_001;
            }
            row
        })
        .collect()
}

fn cases() -> Cases<Row> {
    let base = good(10, 0xABCDEF);
    let with = |f: &dyn Fn(&mut Row)| {
        let mut r = base;
        f(&mut r);
        r
    };
    // One report for each reason of the adapter (`oa_truth::REMOVE_NAMES` 0 to 7).
    let refusals = vec![
        (with(&|r| r.lat_e7 = 900_000_001), 0),
        (with(&|r| r.flags |= F_STALE), 1),
        (with(&|r| r.source = 2), 2),
        (
            with(&|r| {
                r.nac_p = NONE_U8;
                r.nic = NONE_U8;
                r.sil = NONE_U8;
            }),
            3,
        ),
        (with(&|r| r.nac_p = 7), 4),
        (with(&|r| r.nic = 6), 5),
        (with(&|r| r.sil = 2), 6),
        (with(&|r| r.version = 1), 7),
    ];
    let bound = |name, edge: Row, past: Row, reason| Bound {
        name,
        edge,
        edge_admits: admits(&edge, ReportKind::Direct),
        past,
        past_refuses: reason,
    };
    Cases {
        exact: vec![
            (base, admits(&base, ReportKind::Direct)),
            // A file with no source column is direct ADS-B.
            (
                with(&|r| r.source = NONE_U8),
                admits(&with(&|r| r.source = NONE_U8), ReportKind::Direct),
            ),
            (
                with(&|r| r.source = 1),
                admits(&with(&|r| r.source = 1), ReportKind::Direct),
            ),
        ],
        refusals,
        random: random_rows(4_000),
        bounds: vec![
            bound(
                "latitude",
                with(&|r| r.lat_e7 = 900_000_000),
                with(&|r| r.lat_e7 = 900_000_001),
                0,
            ),
            bound(
                "latitude south",
                with(&|r| r.lat_e7 = -900_000_000),
                with(&|r| r.lat_e7 = -900_000_001),
                0,
            ),
            bound(
                "longitude",
                with(&|r| r.lon_e7 = 1_800_000_000),
                with(&|r| r.lon_e7 = 1_800_000_001),
                0,
            ),
            bound("NACp", with(&|r| r.nac_p = 8), with(&|r| r.nac_p = 7), 4),
            bound(
                "NACp top",
                with(&|r| r.nac_p = 11),
                with(&|r| r.nac_p = 12),
                4,
            ),
            bound("NIC", with(&|r| r.nic = 7), with(&|r| r.nic = 6), 5),
            bound("SIL", with(&|r| r.sil = 3), with(&|r| r.sil = 2), 6),
            bound(
                "version",
                with(&|r| r.version = 2),
                with(&|r| r.version = 1),
                7,
            ),
        ],
        feed: feed_script(),
    }
}

// REQ: OA-TRK-462, OA-TRK-464, OA-ADSB-180, OA-ADSB-183
#[test]
fn the_adsb_adapter_in_quality_mode_passes_the_contract() {
    conform(|| AdsbSource::new(AdsbConfig::default()), &cases()).unwrap();
}

// REQ: OA-ADSB-181
#[test]
fn every_readsb_source_type_has_one_kind_and_each_kind_its_own_sensor() {
    let expect = |name: &str| match name {
        "adsb_icao" | "adsb_icao_nt" | "adsb_other" => ReportKind::Direct,
        "adsr_icao" | "adsr_other" => ReportKind::Adsr,
        "tisb_icao" | "tisb_trackfile" | "tisb_other" => ReportKind::Tisb,
        "mlat" => ReportKind::Mlat,
        "adsc" | "other" | "mode_s" | "mode_ac" | "unknown" => ReportKind::Other,
        _ => panic!("a source type with no kind: {name}"),
    };
    for (i, name) in SOURCE_NAMES.iter().enumerate() {
        assert_eq!(report_kind_of_source(i as u8), expect(name), "{name}");
    }
    // A column that is absent is direct ADS-B; a value past the table is no ADS-B source.
    assert_eq!(report_kind_of_source(NONE_U8), ReportKind::Direct);
    assert_eq!(
        report_kind_of_source(SOURCE_NAMES.len() as u8),
        ReportKind::Other
    );
    // Each kind reaches the tracker as its own sensor, in live mode, whatever its quality.
    let rows: Vec<Row> = (0..SOURCE_NAMES.len() as u8)
        .map(|s| Row {
            source: s,
            ..good(1, 0x500000 + u32::from(s))
        })
        .collect();
    let (m, stats) = adsb_measurements(&reports(&rows), &LIVE_ADSB_CONFIG);
    assert_eq!(m.len(), rows.len());
    for (mm, row) in m.iter().zip(&rows) {
        assert_eq!(mm.sensor, report_kind_of_source(row.source).sensor());
        let not_adsb = report_kind_of_source(row.source) != ReportKind::Direct;
        assert_eq!(
            mm.flags & M_LOW_QUALITY != 0,
            not_adsb,
            "source {}",
            row.source
        );
    }
    let sensors: std::collections::BTreeSet<u16> = m.iter().map(|m| m.sensor).collect();
    // The readsb source types name five kinds; the sixth, multilateration by WAM, comes from CAT020.
    assert_eq!(sensors.len(), REPORT_KINDS - 1);
    assert!(!sensors.contains(&ReportKind::Wam.sensor()));
    assert_eq!(stats.passed, rows.len() as u64);
}

// REQ: OA-ADSB-182
#[test]
fn adsr_tisb_and_mlat_reports_are_tracked_in_live_mode_and_removed_with_their_own_count_in_quality_mode(
) {
    let rows: Vec<Row> = [0u8, 2, 2, 3, 3, 3, 5, 5, 5, 5]
        .iter()
        .enumerate()
        .map(|(i, &s)| Row {
            source: s,
            ..good(i as i64 + 1, 0x600000 + i as u32)
        })
        .collect();
    let (live, ls) = adsb_measurements(&reports(&rows), &LIVE_ADSB_CONFIG);
    assert_eq!((live.len(), ls.passed), (10, 10));
    let by = |k: ReportKind| (ls.by_kind[k.index()].rows_in, ls.by_kind[k.index()].passed);
    assert_eq!(
        [
            by(ReportKind::Direct),
            by(ReportKind::Adsr),
            by(ReportKind::Tisb),
            by(ReportKind::Mlat)
        ],
        [(1, 1), (2, 2), (3, 3), (4, 4)]
    );
    // Quality mode: removed, counted under the kind's own sensor as `source_not_adsb`.
    let (quality, qs) = adsb_measurements(&reports(&rows), &AdsbConfig::default());
    assert_eq!(quality.len(), 1);
    let counts = qs.contract_counts();
    assert!(counts.balanced());
    for (kind, n) in [
        (ReportKind::Adsr, 2),
        (ReportKind::Tisb, 3),
        (ReportKind::Mlat, 4),
    ] {
        assert_eq!(
            counts.refused_named(kind.sensor(), "source_not_adsb"),
            n,
            "{kind:?}"
        );
        assert_eq!(counts.sensor(kind.sensor()).unwrap().admitted, 0);
    }
    assert_eq!(
        counts.sensor(ReportKind::Direct.sensor()).unwrap().admitted,
        1
    );
    assert!(counts.sensor(ReportKind::Other.sensor()).is_none());
}

// REQ: OA-TRK-461, OA-ADSB-180
#[test]
fn counts_balance_per_sensor_over_random_reports_in_both_modes() {
    let rows = random_rows(6_000);
    for cfg in [AdsbConfig::default(), LIVE_ADSB_CONFIG] {
        let (m, stats) = adsb_measurements(&reports(&rows), &cfg);
        let counts = stats.contract_counts();
        assert!(counts.balanced());
        let (received, admitted, refused) = counts.totals();
        assert_eq!(
            (received, admitted + refused),
            (rows.len() as u64, rows.len() as u64)
        );
        assert_eq!(admitted, m.len() as u64);
        // The per-kind counts add up to the totals the adapter always kept.
        assert_eq!(
            stats.by_kind.iter().map(|k| k.rows_in).sum::<u64>(),
            stats.rows_in
        );
        assert_eq!(
            stats.by_kind.iter().map(|k| k.passed).sum::<u64>(),
            stats.passed
        );
        for (i, name) in ADSB_REFUSAL_NAMES.iter().enumerate() {
            let sum: u64 = stats.by_kind.iter().map(|k| k.removed[i]).sum();
            assert_eq!(sum, stats.removed[i], "{name}");
        }
        assert!(stats
            .removed
            .iter()
            .skip(ADSB_REFUSAL_NAMES.len())
            .all(|&c| c == 0));
    }
}

/// The committed real excerpt, as the scope replay reads it.
fn real_reports() -> Reports {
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
    all
}

// REQ: OA-TRK-461, OA-ADSB-180
#[test]
fn the_real_five_minutes_balance_per_kind_and_the_conformance_holds_on_real_rows() {
    let all = real_reports();
    assert_eq!(all.icao.len(), 27_271);
    let (m, live) = adsb_measurements(&all, &LIVE_ADSB_CONFIG);
    let counts = live.contract_counts();
    assert!(counts.balanced());
    // Live mode tracks every report with a valid position: nothing of any kind is removed.
    assert_eq!(live.removed.iter().sum::<u64>(), 0);
    assert_eq!(m.len(), 27_271);
    let rows_in: Vec<(ReportKind, u64)> = ReportKind::ALL
        .iter()
        .map(|&k| (k, live.by_kind[k.index()].rows_in))
        .collect();
    assert_eq!(rows_in.iter().map(|(_, n)| n).sum::<u64>(), 27_271);
    for (kind, n) in &rows_in {
        let on_sensor = m.iter().filter(|m| m.sensor == kind.sensor()).count() as u64;
        assert_eq!(on_sensor, *n, "{kind:?}");
    }
    // Quality mode: no report of any kind but direct is admitted; each is removed for the first
    // rule it fails, which is `source_not_adsb` unless an earlier rule (invalid, stale) applies.
    let (_, quality) = adsb_measurements(&all, &AdsbConfig::default());
    let q = quality.contract_counts();
    assert!(q.balanced());
    for (kind, n) in &rows_in {
        if *kind != ReportKind::Direct && *n > 0 {
            let t = q.sensor(kind.sensor()).unwrap();
            assert_eq!((t.admitted, t.refused_total()), (0, *n), "{kind:?}");
            let named: u64 = ["invalid", "stale_flag", "source_not_adsb"]
                .iter()
                .map(|r| q.refused_named(kind.sensor(), r))
                .sum();
            assert_eq!(named, *n, "{kind:?}");
            assert!(
                q.refused_named(kind.sensor(), "source_not_adsb") > 0,
                "{kind:?}"
            );
        }
    }
    // The same rows, one at a time through the contract's driver, in quality mode: the counts are
    // those of the verdicts, sensor by sensor, and balance.
    let mut c = cases();
    c.random = (0..all.icao.len())
        .map(|i| oa_adsb::reports_row(&all, i).unwrap())
        .collect();
    conform(|| AdsbSource::new(AdsbConfig::default()), &c).unwrap();
}

/// An adapter that keeps its counts wrongly, in two ways the contract must see: one that counts a
/// removed report of a kind under the direct sensor, and one that leaves the stale-flag removals
/// out of its counts.
// REQ: OA-TRK-462, OA-ADSB-180
#[test]
fn an_adapter_that_counts_under_the_wrong_kind_or_forgets_a_removal_fails_the_contract() {
    struct Wrong {
        inner: AdsbSource,
        mode: u8,
    }
    impl ContractSource for Wrong {
        type Input = Row;
        fn names(&self) -> &'static [&'static str] {
            ADSB_REFUSAL_NAMES
        }
        fn offer(&mut self, row: &Row) -> Verdict {
            let before = self.inner.counts.clone();
            let v = self.inner.offer(row);
            if self.mode == 1 && matches!(v, Verdict::Refused { reason: 1, .. }) {
                self.inner.counts = before;
            }
            v
        }
        fn counts(&self) -> SourceCounts {
            if self.mode == 0 {
                // Everything counted under the direct sensor.
                let mut out = SourceCounts::new(ADSB_REFUSAL_NAMES);
                for t in self.inner.counts.sensors() {
                    out.add_tally(
                        ReportKind::Direct.sensor(),
                        t.received,
                        t.admitted,
                        &t.refused,
                    );
                }
                out
            } else {
                self.inner.counts.clone()
            }
        }
        fn feed(&self, sensor: u16, now_ns: i64) -> SourceFeed {
            self.inner.feed(sensor, now_ns)
        }
    }
    for mode in [0, 1] {
        let err = conform(
            || Wrong {
                inner: AdsbSource::new(AdsbConfig::default()),
                mode,
            },
            &cases(),
        )
        .unwrap_err();
        assert!(
            matches!(err.check(), "exact" | "refusal" | "random"),
            "{mode}: {err:?}"
        );
    }
}
