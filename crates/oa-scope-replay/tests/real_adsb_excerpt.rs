//! Five minutes of real adsb.lol traffic (2026-11-14 21:00:00Z to 21:05:00Z, the ZAU box, one
//! second frames, 681 aircraft) through the tracker path of `oa-scope-replay`, in normal CI: no
//! `OPENATCA_DATA`, no `#[ignore]`. The excerpt is committed under `vectors/adsblol` with its
//! hash, window and counts in `MANIFEST.tsv`; adsb.lol gave written permission on 2026-11-30
//! (ODbL 1.0, credited). The test reads it directly, not through the sealed guard, because the
//! guard needs a data root that CI does not have; the excerpt is a development day, and the test
//! checks that every frame is inside the manifest's window, which is far before the sealed days.
//!
//! The path is the one `oa-scope-replay` runs on a clip: the live ADS-B adapter, the interval
//! distribution of the measurements, `scoring_config`, one tracker. The accuracy measured is the
//! tracker's own prediction error: before each report is applied, the confirmed track of that
//! aircraft is predicted to the report's time and compared with the position the report gives.
//! No earlier real-data test measures this, so the bounds below are the measured values plus
//! 10 %; every count is pinned exactly from the first run.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_adsb::{reports_extend, reports_len, Reports};
use oa_sha256::{sha256, to_hex, Sha256};
use oa_track::adsb::{adsb_measurements, LIVE_ADSB_CONFIG};
use oa_track::scoring::{interval_stats, scoring_config};
use oa_track::{
    output_clear, output_hash_into, output_len, output_new, tracker_advance, tracker_flush,
    tracker_log, tracker_new, tracker_predict, tracker_stats, tracker_update, DEFAULT_CONFIG,
    END_FLUSHED, END_TENTATIVE, REFUSE_NAMES,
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
        .join("../../vectors/adsblol")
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

/// What one run measured.
struct Run {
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
    let (meas, ast) = adsb_measurements(reports, &LIVE_ADSB_CONFIG);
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
    for m in &meas {
        *per.entry(m.addr).or_default() += 1;
        last = m.toa_ns;
        match tracker_predict(&t, m.addr, m.toa_ns) {
            None => no_track += 1,
            Some((_, false, _)) => tentative += 1,
            Some((row, true, _)) => {
                let dn = f64::from(row.lat_e7 - m.lat_e7) * 1e-7 * M_PER_DEG;
                let cos = (f64::from(m.lat_e7) * 1e-7).to_radians().cos();
                let de = f64::from(row.lon_e7 - m.lon_e7) * 1e-7 * M_PER_DEG * cos;
                errors.push(dn.hypot(de));
                scored.insert(m.addr);
            }
        }
        tracker_update(&mut t, m, &mut out);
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

fn check_refusals(st: &oa_track::TrackerStats) {
    // The tracker's refusals and rejections, by reason.
    assert_eq!(st.offered, 27_271, "measurements offered");
    assert_eq!(st.applied, 27_085, "measurements applied to a filter");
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
        st.jump_rejected, 73,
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
        st.resyncs, 1,
        "filters re-initialised after repeated rejections"
    );
    assert_eq!(st.late_window + st.late_ring, 0, "reports too old to apply");
    assert_eq!(st.capacity_refused + st.numerical_refused, 0);
    // Nothing was lost beside those counts: every offered measurement is applied, refused, a
    // duplicate or a rejected jump (alt_rejected is in `applied`: the position was applied).
    let refused_total: u64 = st.refused.iter().sum();
    assert_eq!(
        st.applied + refused_total + st.duplicates + st.jump_rejected,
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
    assert_eq!(
        a.errors.len(),
        25_866,
        "reports compared with a confirmed track"
    );
    assert_eq!(
        a.no_track, 726,
        "reports with no track yet (each track's first)"
    );
    assert_eq!(a.tentative, 679, "reports of a track still tentative");
    assert_eq!(
        a.errors.len() as u64 + a.no_track + a.tentative,
        27_271,
        "every report is scored or counted"
    );
}

fn check_accuracy(a: &Run) {
    // Accuracy: the track's prediction against the next reported position, in metres. Bounds
    // are the first run (p50 7.520, p95 49.713, max 4868.394) plus 10 %: no earlier real-data
    // test pins these. The maximum is a report far from its track: the tracker rejected 73
    // such jumps (above) and re-initialised one filter.
    let (p50, p95, max) = (
        pct(&a.errors, 50),
        pct(&a.errors, 95),
        *a.errors.last().unwrap(),
    );
    assert!(p50 > 0.0 && p50 <= 7.521 * 1.1, "p50 {p50}");
    assert!(p95 <= 49.714 * 1.1, "p95 {p95}");
    assert!(max <= 4868.4 * 1.1, "max {max}");
}

// REQ: OA-RPL-039, OA-TRK-025, OA-TRUTH-015
#[test]
fn five_minutes_of_real_adsb_traffic_track_with_every_loss_counted() {
    let reports = load_excerpt();
    let m = manifest();
    let a = run(&reports);
    let b = run(&reports);
    check_aircraft(&a, &m);
    check_refusals(&a.stats);
    check_no_track_lost(&a);
    check_accuracy(&a);
    // The same run twice gives the same output rows, and the digest is pinned.
    assert_eq!(a.hash, b.hash);
    assert_eq!(a.errors, b.errors);
    assert_eq!(
        a.hash, "4fc49b572ae0d6db902c875e81f3442cb65a606fd8035c08e5400c5c5466c082",
        "digest of every tracker output row"
    );
}
