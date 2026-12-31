//! Five minutes of real adsb.lol traffic (2026-11-14 21:00:00Z to 21:05:00Z, the ZAU box, one
//! second frames, 681 aircraft) through the tracker path of `oa-scope-replay`, in normal CI: no
//! `OPENATCA_DATA`, no `#[ignore]`. The excerpt is committed under `testdata/adsblol` with its
//! hash, window and counts in `MANIFEST.tsv`; adsb.lol gave written permission on 2026-11-30
//! (ODbL 1.0, credited). The test reads it directly, not through the sealed guard, because the
//! guard needs a data root that CI does not have; the excerpt is a development day, and the test
//! checks that every frame is inside the manifest's window, which is far before the sealed days.
//!
//! The path is the one `oa-scope-replay` runs on a clip: the live ADS-B adapter, the interval
//! distribution of the measurements, `scoring_config`, one tracker. The accuracy measured is the
//! tracker's own prediction error: before each report is applied, the confirmed track of that
//! aircraft is predicted to the report's time and compared with the position the report gives;
//! only reports the tracker applied are scored. No earlier real-data test measures this, so
//! p50 and p95 are the measured values plus 10 %; every count is pinned exactly.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_adsb::{reports_extend, reports_len, reports_row, Reports};
use oa_sha256::{sha256, to_hex, Sha256};
use oa_track::adsb::{adsb_measurements_with_cache_indexed, AdsbQualityCache, LIVE_ADSB_CONFIG};
use oa_track::scoring::{interval_stats, scoring_config};
use oa_track::{
    output_clear, output_hash_into, output_len, output_new, source_contract::ReportKind,
    tracker_advance, tracker_flush, tracker_log, tracker_new, tracker_predict,
    tracker_shown_velocity, tracker_stats, tracker_update, DEFAULT_CONFIG, END_FLUSHED,
    END_TENTATIVE, M_HAS_VEL, REFUSE_NAMES,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const EXCERPT: &str = "zau-2026.11.14-2100-2105Z.oaf";
/// 2026-11-14T21:00:00Z and 21:05:00Z, Unix seconds; the frames are in `[FROM_S, TO_S)`.
const FROM_S: i64 = 1_794_690_000;
const TO_S: i64 = 1_794_690_300;
/// Metres per degree of latitude (the spherical value; the error is far under a metre here).
const M_PER_DEG: f64 = 111_194.9;

fn vectors(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/adsblol")
        .join(name);
    // seal-allow: a committed public excerpt (ODbL), read in CI where no data root or guard exists
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The manifest's one data row, by column name.
fn manifest() -> BTreeMap<String, String> {
    let text = String::from_utf8(vectors("MANIFEST.tsv")).unwrap();
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().unwrap().split('\t').collect();
    let row: Vec<&str> = lines.next().unwrap().split('\t').collect();
    assert!(lines.next().is_none(), "the manifest holds one excerpt");
    assert_eq!(head.len(), row.len());
    head.iter()
        .zip(&row)
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

/// What the tracker did with one report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    /// Applied to the track's filter.
    Applied,
    /// Position innovation too large; not applied.
    JumpRejected,
    /// Position innovation too large, and the filter restarted at the report (counted in
    /// `resyncs` only).
    Resynced,
    /// Same time and sensor as the newest update; dropped.
    Duplicate,
    /// Refused by validation.
    Refused,
}

/// A report that met a confirmed track: its prediction error and what became of it.
#[derive(Clone, Copy, Debug)]
struct Compared {
    err_m: f64,
    /// Time since the track's newest update, ns.
    age_ns: i64,
    outcome: Outcome,
    /// Whether the report lies outside the 95 % radius of the predicted position covariance plus
    /// the report's own measurement variance (the innovation consistency test).
    outside_innovation_r95: bool,
    /// The age bin and the source type of the report, as `age_bin` and `source_name` give them.
    age_bin: &'static str,
    source: &'static str,
}

/// The age of the track's newest update at the report, as a bin name.
fn age_bin(age_ns: i64) -> &'static str {
    match age_ns {
        ..2_000_000_000 => "age <2s",
        2_000_000_000..5_000_000_000 => "age 2-5s",
        5_000_000_000..9_000_000_000 => "age 5-9s",
        _ => "age >=9s",
    }
}

/// A report's source type: ADS-B, ADS-R, TIS-B or MLAT, with or without a reported NACp (a
/// position variance under 100,000 m2 is the reported accuracy; the unknown one is far larger).
fn source_name(source: u8, with_nacp: bool) -> &'static str {
    match (with_nacp, source) {
        (true, 0 | 1) => "NACp / ADS-B",
        (true, _) => "NACp / other",
        (false, 0 | 1) => "no NACp / ADS-B",
        (false, 2 | 9) => "no NACp / ADS-R",
        (false, 3 | 10 | 11) => "no NACp / TIS-B",
        (false, 5) => "no NACp / MLAT",
        (false, _) => "no NACp / other",
    }
}

/// What one run measured.
struct Run {
    /// Every report that met a confirmed track, in time order.
    compared: Vec<Compared>,
    /// Prediction errors in metres, sorted.
    errors: Vec<f64>,
    /// Reports with no live track of their address (the first report of a track).
    no_track: u64,
    /// Reports whose track was still tentative.
    tentative: u64,
    /// Addresses whose reports were scored at least once.
    scored: BTreeSet<u32>,
    /// Reports per address (with a valid position, admitted by the adapter).
    reports: BTreeMap<u32, u64>,
    /// Addresses with a confirmed track at some time.
    confirmed: BTreeSet<u32>,
    /// Addresses whose every track ended unconfirmed, with the end reasons of those tracks.
    never: BTreeMap<u32, Vec<u8>>,
    /// Digest of every tracker output row, in order.
    hash: String,
    stats: oa_track::TrackerStats,
    log_len: usize,
    log_overflow: u64,
    out_overflow: u64,
    removed: u64,
    measurements: usize,
}

fn run(reports: &Reports) -> Run {
    let mut quality = AdsbQualityCache::new(usize::MAX);
    let (indexed, ast) =
        adsb_measurements_with_cache_indexed(reports, &LIVE_ADSB_CONFIG, &mut quality);
    let meas: Vec<_> = indexed.iter().map(|(_, m)| *m).collect();
    let cfg = match interval_stats(&meas) {
        Some(iv) => scoring_config(&DEFAULT_CONFIG, &iv),
        None => DEFAULT_CONFIG,
    };
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut h = Sha256::new();
    let (mut errors, mut no_track, mut tentative) = (Vec::new(), 0, 0);
    let mut scored = BTreeSet::new();
    let mut per: BTreeMap<u32, u64> = BTreeMap::new();
    let mut last = 0;
    let mut compared = Vec::new();
    let mut pending = None;
    for (idx, m) in &indexed {
        *per.entry(m.addr).or_default() += 1;
        last = m.toa_ns;
        match tracker_predict(&t, m.addr, m.toa_ns) {
            None => no_track += 1,
            Some((_, false, _)) => tentative += 1,
            Some((row, true, last_ns)) => {
                let cov = [
                    row.pos_cov_m2[0] + m.pos_cov_m2[0],
                    row.pos_cov_m2[1],
                    row.pos_cov_m2[2] + m.pos_cov_m2[2],
                ];
                let dn = f64::from(row.lat_e7 - m.lat_e7) * 1e-7 * M_PER_DEG;
                let cos = (f64::from(m.lat_e7) * 1e-7).to_radians().cos();
                let de = f64::from(row.lon_e7 - m.lon_e7) * 1e-7 * M_PER_DEG * cos;
                let err = dn.hypot(de);
                let age = m.toa_ns - last_ns;
                let with_nacp = m.pos_cov_m2[0] < 100_000.0;
                let source = reports_row(reports, *idx).unwrap().source;
                let cls = (
                    err > oa_track::r95_m_of(&cov),
                    age_bin(age),
                    source_name(source, with_nacp),
                );
                pending = Some((err, m.addr, m.toa_ns, age, cls));
            }
        }
        let before = *tracker_stats(&t);
        tracker_update(&mut t, m, &mut out);
        let after = tracker_stats(&t);
        if let Some((err_m, addr, toa_ns, age_ns, cls)) = pending.take() {
            let outcome = if after.duplicates > before.duplicates {
                Outcome::Duplicate
            } else if after.resyncs > before.resyncs {
                Outcome::Resynced
            } else if after.jump_rejected > before.jump_rejected {
                Outcome::JumpRejected
            } else if after.refused.iter().sum::<u64>() > before.refused.iter().sum::<u64>() {
                Outcome::Refused
            } else {
                assert!(after.applied > before.applied, "{addr:06x} at {toa_ns}");
                Outcome::Applied
            };
            if outcome == Outcome::Applied {
                errors.push(err_m);
                scored.insert(addr);
            }
            compared.push(Compared {
                err_m,
                age_ns,
                outcome,
                outside_innovation_r95: cls.0,
                age_bin: cls.1,
                source: cls.2,
            });
        }
        if output_len(&out) > 4096 {
            output_hash_into(&mut h, &out);
            output_clear(&mut out);
        }
    }
    tracker_advance(&mut t, last, &mut out);
    // The flush ends every live track, so each one is in the log with a reason.
    tracker_flush(&mut t, last, &mut out);
    output_hash_into(&mut h, &out);
    errors.sort_by(f64::total_cmp);
    let log = tracker_log(&t);
    let mut confirmed = BTreeSet::new();
    let mut never: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    for i in 0..log.addr.len() {
        if log.confirmed_ns[i] == i64::MIN {
            never.entry(log.addr[i]).or_default().push(log.reason[i]);
        } else {
            confirmed.insert(log.addr[i]);
        }
    }
    never.retain(|a, _| !confirmed.contains(a));
    Run {
        compared,
        errors,
        no_track,
        tentative,
        scored,
        reports: per,
        confirmed,
        never,
        hash: to_hex(&h.finalize()),
        stats: *tracker_stats(&t),
        log_len: log.addr.len(),
        log_overflow: log.overflow,
        out_overflow: out.overflow,
        removed: ast.removed.iter().sum(),
        measurements: meas.len(),
    }
}

/// The error at percentile `p`, nearest rank.
fn pct(sorted: &[f64], p: usize) -> f64 {
    sorted[(p * sorted.len()).div_ceil(100).clamp(1, sorted.len()) - 1]
}

/// Checks the committed excerpt against the manifest and decodes it.
fn load_excerpt() -> Reports {
    // The committed file is the file the manifest describes.
    let m = manifest();
    assert_eq!(m["file"], EXCERPT);
    let bytes = vectors(EXCERPT);
    assert_eq!(m["bytes"], bytes.len().to_string());
    assert_eq!(
        to_hex(&sha256(&bytes)),
        m["sha256"],
        "the excerpt differs from MANIFEST.tsv"
    );
    assert_eq!(m["window_from_utc"], "2026-11-14T21:00:00Z");
    assert_eq!(m["window_to_utc"], "2026-11-14T21:05:00Z");

    // Every frame is inside the window and so outside every sealed day and window.
    let mut reports = Reports::default();
    let mut frames = 0u64;
    let damaged = oa_feed::read_frames(&mut std::io::Cursor::new(&bytes), &mut |fr| {
        let s = fr.recv_unix_ns.div_euclid(1_000_000_000);
        assert!(
            (FROM_S..TO_S).contains(&s),
            "frame at {s} is outside the window"
        );
        frames += 1;
        let mut rows = Reports::default();
        oa_adsb::decode_payload_lenient(fr.payload, &mut rows).unwrap();
        reports_extend(&mut reports, &rows);
    })
    .unwrap();
    assert_eq!(damaged, 0, "damaged frames in the excerpt");
    assert_eq!(m["frames"], frames.to_string());
    assert_eq!(m["rows"], reports_len(&reports).to_string());
    assert_eq!(frames, 297, "frames in the excerpt (manifest)");
    assert_eq!(
        reports_len(&reports),
        27_271,
        "rows in the excerpt (manifest)"
    );
    reports
}

fn check_aircraft(a: &Run, m: &BTreeMap<String, String>) {
    // Every row has a valid position and is admitted: the adapter removed none, by any reason.
    assert_eq!(a.removed, 0, "reports the adapter removed, all reasons");
    assert_eq!(
        a.measurements, 27_271,
        "measurements offered to the tracker"
    );
    assert_eq!(
        a.reports.len(),
        681,
        "aircraft (distinct addresses) in the excerpt"
    );
    assert_eq!(m["aircraft"], a.reports.len().to_string());
    let two: Vec<u32> = a
        .reports
        .iter()
        .filter(|(_, n)| **n >= 2)
        .map(|(k, _)| *k)
        .collect();
    assert_eq!(two.len(), 673, "aircraft with at least two valid positions");

    // Every one of them is tracked, or counted as never confirmed with the reason.
    let scored = two.iter().filter(|x| a.scored.contains(x)).count();
    let confirmed_unscored = two
        .iter()
        .filter(|x| a.confirmed.contains(x) && !a.scored.contains(x))
        .count();
    let unconfirmed = two.iter().filter(|x| a.never.contains_key(x)).count();
    assert_eq!(scored, 655, "aircraft confirmed and scored at least once");
    assert_eq!(
        confirmed_unscored, 10,
        "aircraft confirmed only by their last report, so with no later report to score"
    );
    assert_eq!(
        unconfirmed, 8,
        "aircraft whose every track ended before it was confirmed"
    );
    assert_eq!(scored + confirmed_unscored + unconfirmed, two.len());
    for (addr, reasons) in &a.never {
        // Each track ended tentative (the confirmation window passed) or was still tentative
        // when the run was flushed; none was confirmed and then dropped.
        assert!(
            reasons
                .iter()
                .all(|r| *r == END_TENTATIVE || *r == END_FLUSHED),
            "{addr:06x}: {reasons:?}"
        );
    }
    assert_eq!(a.confirmed.len(), 665, "aircraft with a confirmed track");
}

fn check_refusals(a: &Run) {
    let st = &a.stats;
    // applied (27,085 to 27,103), jump_rejected (73 to 39) and resyncs (1 to 15) changed because
    // resync_consistent_k is now 2 in DEFAULT_CONFIG (consistent refusals restart the filter) and
    // a restart is now counted in `resyncs` only, not also as a jump rejection and as applied.
    // Then applied 27,103 to 27,112, jump_rejected 39 to 32 and resyncs 15 to 13 (approved by
    // Connor Avila, 5 Dec 2026): the position gate's timing term (OA-TRK-341) keeps 14 reports of 7
    // aircraft (a7243c, a06293, a6aec4, a1a9bc, a83be8, acc5cd, a06f83) that were refused as jumps.
    // The tracker's refusals and rejections, by reason.
    assert_eq!(st.offered, 27_271, "measurements offered");
    assert_eq!(st.applied, 27_136, "measurements applied to a filter");
    let mut refused = BTreeMap::new();
    for (i, n) in st.refused.iter().enumerate() {
        if *n > 0 {
            refused.insert(REFUSE_NAMES[i], *n);
        }
    }
    assert_eq!(
        refused,
        BTreeMap::from([("bad_altitude", 3)]),
        "refused by validation, by reason"
    );
    assert_eq!(
        st.duplicates, 110,
        "same time and sensor as the newest update"
    );
    assert_eq!(
        st.jump_rejected, 15,
        "position innovation too large, not applied"
    );
    assert_eq!(
        st.alt_rejected, 237,
        "altitude innovation too large, altitude not applied"
    );
    assert_eq!(
        st.alt_geometric_skipped, 429,
        "geometric altitudes not used"
    );
    assert_eq!(
        st.resyncs, 6,
        "filters re-initialised: after repeated rejections or consistent ones, or a failed update"
    );
    assert_eq!(st.late_window + st.late_ring, 0, "reports too old to apply");
    assert_eq!(st.capacity_refused + st.numerical_refused, 0);
    // Nothing was lost beside those counts: every offered measurement has exactly one outcome
    // count, with no correction term (alt_rejected is in `applied`: the position was applied; a
    // restart is in `resyncs` only; a tentative track's restart is in `init_implausible` or
    // `init_window_expired`).
    assert_eq!(
        (st.init_implausible, st.init_window_expired),
        (1, 0),
        "tentative tracks restarted by a report: implausible, window expired"
    );
    let refused_total: u64 = st.refused.iter().sum();
    assert_eq!(
        st.applied
            + refused_total
            + st.duplicates
            + st.jump_rejected
            + st.resyncs
            + st.init_implausible
            + st.init_window_expired,
        st.offered
    );
}

fn check_no_track_lost(a: &Run) {
    let st = &a.stats;
    // No track is lost without being counted: every track started is in the log with a reason.
    assert_eq!(st.started, 726, "tracks started");
    assert_eq!(st.confirmed, 675, "tracks confirmed");
    assert_eq!(
        st.ended,
        [75, 41, 610],
        "tracks ended: dropped, tentative expired, flushed"
    );
    assert_eq!(st.ended.iter().sum::<u64>(), st.started);
    assert_eq!(a.log_len as u64, st.started);
    assert_eq!(st.ended[usize::from(END_FLUSHED)], 610, "live at the end");
    assert_eq!(
        (a.log_overflow, a.out_overflow),
        (0, 0),
        "log or output rows lost"
    );
    assert_eq!(st.rows_unrepresentable + st.nan_covariance, 0);

    // Reports scored against a track, and those that could not be.
    // The scored (25,683 to 25,702) and jump-rejected (73 to 39 plus 15 restarted) counts changed
    // for the same reason (resync_consistent_k 2); the compared total did not.
    // The timing term (OA-TRK-341) moved the outcomes of 14 reports of 7 aircraft: scored 25,702 to
    // 25,711, jump-rejected 39 to 32, restarted 15 to 13; the compared total did not change.
    let count = |o| a.compared.iter().filter(|c| c.outcome == o).count();
    assert_eq!(
        count(Outcome::Applied),
        25_735,
        "compared and applied (scored)"
    );
    assert_eq!(
        count(Outcome::JumpRejected),
        15,
        "compared, position innovation too large (not scored)"
    );
    assert_eq!(
        count(Outcome::Resynced),
        6,
        "compared, position innovation too large and the filter restarted at the report (not scored)"
    );
    assert_eq!(
        count(Outcome::Duplicate),
        107,
        "compared, duplicate (not scored)"
    );
    assert_eq!(count(Outcome::Refused), 3, "compared, refused (not scored)");
    assert_eq!(
        a.compared.len(),
        25_866,
        "reports compared with a confirmed track"
    );
    assert_eq!(
        a.errors.len(),
        25_735,
        "errors scored: the applied reports only"
    );
    assert_eq!(
        a.no_track, 726,
        "reports with no track yet (each track's first)"
    );
    assert_eq!(a.tentative, 679, "reports of a track still tentative");
    assert_eq!(
        a.compared.len() as u64 + a.no_track + a.tentative,
        27_271,
        "every report is scored or counted"
    );
}

fn check_accuracy(a: &Run) {
    // Accuracy of the applied reports: the track's prediction, made before the report is
    // applied, against the position the report gives, in metres. Reports the tracker did not
    // apply (jump-rejected, duplicate, refused) are counted above and not scored. No earlier
    // real-data test pins these, so p50 and p95 are the first run (7.486 and 48.104) plus 10 %.
    let (p50, p95) = (pct(&a.errors, 50), pct(&a.errors, 95));
    assert!(p50 > 0.0 && p50 <= 7.487 * 1.1, "p50 {p50}");
    assert!(p95 <= 48.105 * 1.1, "p95 {p95}");
    // Open finding TRK-F1 (2026-12-01): applied reports 0.5-1.5 km off a track updated under
    // 10 s earlier. The consistent-run resync (`resync_consistent_k` 2, now the default) took the
    // p99 from 199.999768 to 195.751503 m and those reports from 24 to 22; the rows without NACp
    // are still modelled at sigma 378 m, so tracks lag them after a turn. These pins lock current
    // behaviour and must change when the rest of the finding is resolved.
    // p99 and the maximum are pinned to a micrometre (the float maths is not bit-reproducible
    // across platforms). The maximum, 4868.39 m (address a0b43c, 181 s into the window), is a
    // report applied 88 s after its track's previous update, as an unconfirmed move.
    // The timing term (OA-TRK-341) moved the p99 from 195.751503 to 195.893751 m; the maximum did not move.
    let (p99, max) = (pct(&a.errors, 99), *a.errors.last().unwrap());
    assert!((p99 - 197.916_129_499_381_47).abs() < 1e-6, "p99 {p99}");
    assert!((max - 4_868.393_710_025_901).abs() < 1e-6, "max {max}");
    assert_eq!(
        a.stats.moves_unconfirmed, 36,
        "applied reports taken as unconfirmed moves"
    );
    let near = a
        .compared
        .iter()
        .filter(|c| c.outcome == Outcome::Applied && c.err_m > 500.0 && c.age_ns < 10_000_000_000)
        .count();
    assert_eq!(
        near, 21,
        "applied reports over 500 m whose track was updated under 10 s before"
    );
}

/// The smallest number of reports in a bin for its share to be asserted.
const MIN_BIN: usize = 30;
/// The most reports on confirmed tracks that may lie outside the innovation's 95 % radius.
const MAX_OUTSIDE_SHARE: f64 = 0.05;

/// The innovation consistency of the applied reports on confirmed tracks: the share whose
/// distance from the track's prediction exceeds the 95 % radius of the predicted position
/// covariance plus the report's own measurement variance. A calibrated filter has 5 % outside,
/// so at most 5 % is the acceptance measure, overall, per age bin and per source type (the
/// radius alone is the wrong test: a noisy report against a radius of a few metres). Bins under
/// `MIN_BIN` reports are skipped, and the skip is asserted. Every measured share is also pinned.
fn check_innovation_consistency(a: &Run) {
    let mut bins: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for c in a.compared.iter().filter(|c| c.outcome == Outcome::Applied) {
        for key in ["ALL", c.age_bin, c.source] {
            let e = bins.entry(key).or_default();
            e.0 += 1;
            e.1 += usize::from(c.outside_innovation_r95);
        }
    }
    // (bin, reports, share outside); a bin of fewer than `MIN_BIN` reports has no share.
    // The timing term (OA-TRK-341) moved four bins: ALL 25,702 to 25,711 (share 0.025523 to 0.026214),
    // NACp / ADS-B 23,382 to 23,391 (0.027885 to 0.028643), age 2-5s 6,877 to 6,875 (0.024720 to
    // 0.024727), age <2s 9,827 to 9,838 (0.044673 to 0.046453); the other bins did not move.
    let pinned: &[(&str, usize, Option<f64>)] = &[
        ("ALL", 25_735, Some(0.025_801_437_730_716_92)),
        ("NACp / ADS-B", 23_415, Some(0.028_187_059_577_194_105)),
        ("age 2-5s", 6_876, Some(0.023_414_776_032_577_078)),
        ("age 5-9s", 3_493, Some(0.005_153_163_469_796_736)),
        ("age <2s", 9_863, Some(0.046_537_564_635_506_436)),
        ("age >=9s", 5_503, Some(0.004_724_695_620_570_598)),
        ("no NACp / ADS-B", 435, Some(0.004_597_701_149_425_287)),
        ("no NACp / ADS-R", 1_579, Some(0.000_633_312_222_925_902_5)),
        ("no NACp / MLAT", 45, Some(0.022_222_222_222_222_223)),
        ("no NACp / TIS-B", 251, Some(0.0)),
        ("no NACp / other", 10, None),
    ];
    assert_eq!(
        bins.keys().copied().collect::<Vec<_>>(),
        pinned.iter().map(|p| p.0).collect::<Vec<_>>(),
        "bins"
    );
    for (key, n, share) in pinned {
        let (count, outside) = bins[key];
        assert_eq!(count, *n, "{key}: reports");
        let measured = outside as f64 / count as f64;
        match share {
            None => assert!(count < MIN_BIN, "{key}: skipped with {count} reports"),
            Some(s) => {
                assert!(count >= MIN_BIN, "{key}: {count} reports");
                assert!(measured <= MAX_OUTSIDE_SHARE, "{key}: {measured}");
                assert!((measured - s).abs() < 1e-9, "{key}: {measured}");
            }
        }
    }
}

// REQ: OA-RPL-039, OA-RPL-278, OA-TRK-025, OA-TRK-414, OA-TRUTH-015
#[test]
fn five_minutes_of_real_adsb_traffic_track_with_every_loss_counted() {
    let reports = load_excerpt();
    let m = manifest();
    let a = run(&reports);
    let b = run(&reports);
    check_aircraft(&a, &m);
    check_refusals(&a);
    check_no_track_lost(&a);
    check_accuracy(&a);
    check_innovation_consistency(&a);
    // The same run twice gives the same output rows, and the digest is pinned.
    assert_eq!(a.hash, b.hash);
    assert_eq!(a.errors, b.errors);
    assert_eq!(
        a.hash, "e43d3a60b1d1c2f659c036b0817606978f695e0029cab75a54410a0fb17317fe",
        // Changed from e1662f9e... for the gate's timing term (OA-TRK-341, approved 5 Dec 2026).
        // Changed from 4fc49b57... because resync_consistent_k is now 2 in DEFAULT_CONFIG, and again
        // (7c41f0b7... to dffc770f...) because a resync now carries a vertical channel that agrees,
        // and again because the window of a tentative track of an ICAO address is now the drop age
        // (60 s, the excerpt's plain window being 58.44 s): the sweep ends such a track 1.56 s later,
        // so a slot is freed later and new tracks take other slots, which reorders the rows of a
        // tick. Confirmed by dumping every output row of the old (ICAO window 1 ns) and new runs:
        // 192,052 rows each, the same rows in the same 16,932 ticks, 226 ticks in a different order
        // and none with different content. The counts are those above (no window extended, no
        // speed repaired, no restart). Changed from e9418150... for the velocity taken after a gap
        // (OA-TRK-494): no count, error or share above moves, only what rows state.
        "digest of every tracker output row"
    );
}

/// Gives 1,000 real reports of confirmed tracks a velocity turned by `by` degrees: what is shown of
/// those still shown so after the aircraft's next own report, and by how many of the rows' own.
fn forged_shown(reports: &Reports, by: f64) -> (Vec<String>, usize) {
    let mut quality = AdsbQualityCache::new(usize::MAX);
    let (indexed, _) =
        adsb_measurements_with_cache_indexed(reports, &LIVE_ADSB_CONFIG, &mut quality);
    let mut t = tracker_new(&DEFAULT_CONFIG).unwrap();
    let mut out = output_new(DEFAULT_CONFIG.out_capacity);
    let heading = |(e, n): (f32, f32)| f64::from(e).atan2(f64::from(n)).to_degrees();
    let apart = |a: f64, b: f64| ((a - b + 540.0).rem_euclid(360.0) - 180.0).abs();
    // The heading each aircraft's newest report was forged to, until its next one.
    let mut open: BTreeMap<u32, (f64, i64)> = BTreeMap::new();
    let (mut offered, mut forged, mut still, mut rows) = (0, 0, Vec::new(), 0);
    let own = [ReportKind::Direct.sensor(), ReportKind::Adsr.sensor()];
    for (_, real) in indexed.iter().filter(|(_, m)| own.contains(&m.sensor)) {
        let mut m = *real;
        let stated = (m.vel_east_mps, m.vel_north_mps);
        let before = open.remove(&m.addr);
        let confirmed = tracker_predict(&t, m.addr, m.toa_ns).is_some_and(|(_, sure, _)| sure);
        let moving = m.flags & M_HAS_VEL != 0 && stated.0.hypot(stated.1) > 30.0;
        if before.is_none() && confirmed && moving {
            offered += 1;
            if offered % 15 == 0 && forged < 1_000 {
                let (sin, cos) = by.to_radians().sin_cos();
                let (e, n) = (f64::from(stated.0), f64::from(stated.1));
                m.vel_east_mps = (e * cos + n * sin) as f32;
                m.vel_north_mps = (n * cos - e * sin) as f32;
                forged += 1;
                let turned = heading((m.vel_east_mps, m.vel_north_mps));
                open.insert(m.addr, (turned, m.toa_ns));
            }
        }
        tracker_update(&mut t, &m, &mut out);
        output_clear(&mut out);
        let row = tracker_predict(&t, m.addr, m.toa_ns);
        let row = row.map(|(row, ..)| heading((row.vel_east_mps, row.vel_north_mps)));
        let own = tracker_shown_velocity(&t, m.addr, m.toa_ns).map(heading);
        let Some((to, at)) = before else { continue };
        let near = |shown: Option<f64>| {
            shown.is_some_and(|s| apart(s, to) < 15.0) && apart(heading(stated), to) > 20.0
        };
        rows += usize::from(near(row));
        if near(own.or(row)) {
            let (s, has) = ((m.toa_ns - at) as f64 / 1e9, m.flags & M_HAS_VEL != 0);
            still.push(format!(
                "{s} s on: forged {to:.0}, stated {has} {:.0}, shown {own:.0?}, row {row:.0?}",
                heading(stated)
            ));
        }
    }
    assert_eq!(forged, 1_000);
    (still, rows)
}

// REQ: OA-TRK-493
#[test]
fn a_velocity_forged_on_a_real_track_is_not_shown_past_the_next_report() {
    let reports = load_excerpt();
    for by in [40.0, 90.0] {
        let (still, rows) = forged_shown(&reports, by);
        assert!(still.len() <= 1, "{by}: {still:#?}, the rows' own {rows}");
    }
}
