//! The soak: hours of constant traffic through the whole-NAS session, judged by its memory series
//! (row w2-66). Ignored in an ordinary run (it takes minutes in release); the `lane` workflow runs
//! it with `-f release=true -f ignored=true -f filter=simulated_hours`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::memory_series::{growth_after, process_series, row_growth};
use crate::recordings_stream::NormalizedStreamSummary;
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::whole_nas::{run_whole_nas_events, WholeNasConfig};

/// Simulated hours of the soak that is a guard, and of the run that only reports (the session's
/// presentation budget of 8,192 updates ends a run before 2.28 hours, until it is replaced).
const GUARD_HOURS: u32 = 6;
const REPORT_HOURS: u32 = 2;
/// Minutes the session has to settle before growth is counted.
const WARMUP_MINUTES: u32 = 30;
/// Aircraft in the load, constant for the whole run.
const AIRCRAFT: usize = 650;
/// The most the process may grow after the warm-up, KiB.
const RSS_LIMIT_KIB: u64 = 1_024;
/// The most the itemised structures may grow after the warm-up, bytes, summed.
const ROWS_LIMIT_BYTES: u64 = 1_048_576;

/// Runs `hours` of the load and returns the growth report and the limits' verdict.
fn soak(hours: u32) -> (String, bool) {
    let dir = std::env::temp_dir().join(format!("oa-memory-soak-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let load = ScaleLoad::new(LoadSpec {
        seed: 20_261_201,
        aircraft: AIRCRAFT,
        variant: LoadVariant::Conus,
    });
    let config = WholeNasConfig {
        record: Some(dir.clone()),
        memory_series: true,
        ..WholeNasConfig::default()
    };
    let run = run_whole_nas_events(
        &config,
        |sink| -> Result<Option<NormalizedStreamSummary>, String> {
            for second in 1..=hours * 3_600 {
                for line in load.lines(second) {
                    sink(crate::parse_event_line(&line).map_err(|e| format!("{e:?}"))?)?;
                }
            }
            Ok(None)
        },
    )
    .unwrap();
    assert_eq!(run.updates.len(), (hours * 3_600) as usize);
    let text = std::fs::read_to_string(dir.join("memory-series.tsv")).unwrap();
    let from_s = WARMUP_MINUTES * 60;
    let rss = process_series(&text, "VmRSS KiB");
    let (rss_first, rss_last) = growth_after(&rss, from_s).unwrap();
    let rss_grew = rss_last.saturating_sub(rss_first);
    let rows = row_growth(&text, from_s);
    let rows_grew: u64 = rows.iter().map(|r| r.grew()).sum();
    let mut report = format!(
        "resident {rss_first} to {rss_last} KiB (+{rss_grew}, limit {RSS_LIMIT_KIB}); itemised structures +{rows_grew} bytes (limit {ROWS_LIMIT_BYTES}); growers:\n"
    );
    for row in rows.iter().filter(|r| r.grew() > 0).take(12) {
        report.push_str(&format!(
            "  {} / {}: {} to {} (+{})\n",
            row.holder,
            row.structure,
            row.first,
            row.last,
            row.grew()
        ));
    }
    let _ = std::fs::remove_dir_all(&dir);
    (
        report,
        rss_grew <= RSS_LIMIT_KIB && rows_grew <= ROWS_LIMIT_BYTES,
    )
}

// REQ: OA-REG-097
#[test]
#[ignore = "two simulated hours of load; run through the lane workflow in release"]
fn two_simulated_hours_of_constant_traffic_hold_the_session_memory_flat() {
    // The session's presentation budget ends a longer run; two hours fit under it. A failure lists
    // the structures that grew.
    let (report, within) = soak(REPORT_HOURS);
    assert!(within, "{report}");
}

// REQ: OA-REG-097
#[test]
#[ignore = "six simulated hours of load; run through the lane workflow in release"]
fn six_simulated_hours_of_constant_traffic_hold_the_session_memory_flat() {
    let (report, within) = soak(GUARD_HOURS);
    assert!(within, "{report}");
}
