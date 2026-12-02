//! What the input log costs a session at scale, on synthetic traffic only: bytes logged per second
//! of traffic and the time the log adds to a frame (append, flush, fsync and the evidence line),
//! at 1,000 and 10,000 aircraft. The measurement runs in release mode (the lane workflow with
//! `release` and the filter `input_log_cost`) and writes its lines to stderr, which the test
//! harness does not capture; a debug run only checks the measurement itself at a small size.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input_log::LogInput;
use crate::input_log_file::FileLog;
use crate::runtime::{regional_adaptation_sha256, regional_step};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use std::io::Write;
use std::time::Instant;

/// The result for one load.
struct Cost {
    aircraft: usize,
    frames: usize,
    log_bytes_per_second: f64,
    evidence_bytes_per_second: f64,
    free_ms: (f64, f64),
    logged_ms: (f64, f64),
    added_ms: (f64, f64),
}

fn percentiles(mut values: Vec<f64>) -> (f64, f64) {
    values.sort_by(f64::total_cmp);
    let at = |q: f64| values[(((values.len() - 1) as f64) * q).round() as usize];
    (at(0.5), at(0.99))
}

fn measure(aircraft: usize, warmup: u32, frames: u32) -> Cost {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft,
        variant: LoadVariant::Conus,
    });
    let view = centre_for(LoadVariant::Conus);
    let batches: Vec<_> = (1..=warmup + frames)
        .map(|second| load.batch(second).unwrap())
        .collect();
    // No log.
    let mut runtime = new_runtime(view, profile_for(true), false).unwrap();
    let mut free = Vec::new();
    for (index, batch) in batches.iter().enumerate() {
        let before = Instant::now();
        regional_step(&mut runtime, batch).unwrap();
        if index >= warmup as usize {
            free.push(before.elapsed().as_secs_f64() * 1000.0);
        }
    }
    drop(runtime);
    // The file log: append, flush, fsync at the cutoff, evidence line.
    let dir = std::env::temp_dir().join(format!("oa-log-cost-{}-{aircraft}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cost.oalog");
    let mut runtime = new_runtime(view, profile_for(true), false).unwrap();
    let mut log = FileLog::create(&path, regional_adaptation_sha256(&runtime)).unwrap();
    let mut logged = Vec::new();
    for (index, batch) in batches.iter().enumerate() {
        let input = LogInput::Step {
            batch: batch.clone(),
            stamp: crate::commands::read_stamp(),
        };
        let before = Instant::now();
        log.apply(&mut runtime, &input);
        if index >= warmup as usize {
            logged.push(before.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let summary = log.finish();
    assert!(summary.stop.is_none(), "{}", summary.line());
    let seconds = f64::from(warmup + frames);
    let size = |path: &std::path::Path| std::fs::metadata(path).unwrap().len() as f64;
    let log_bytes = size(&path);
    let evidence_bytes = size(&crate::input_log_file::evidence_path(&path));
    let added: Vec<f64> = logged.iter().zip(&free).map(|(l, f)| l - f).collect();
    let _ = std::fs::remove_dir_all(&dir);
    Cost {
        aircraft,
        frames: frames as usize,
        log_bytes_per_second: log_bytes / seconds,
        evidence_bytes_per_second: evidence_bytes / seconds,
        free_ms: percentiles(free),
        logged_ms: percentiles(logged),
        added_ms: percentiles(added),
    }
}

fn report(cost: &Cost) -> String {
    format!(
        "input log cost, synthetic, {} aircraft, {} measured frames: log {:.0} bytes/s ({:.2} MiB/s, {:.1} GiB/hour), evidence {:.0} bytes/s; frame p50/p99 {:.1}/{:.1} ms without the log, {:.1}/{:.1} ms with it; added p50/p99 {:.2}/{:.2} ms",
        cost.aircraft,
        cost.frames,
        cost.log_bytes_per_second,
        cost.log_bytes_per_second / 1_048_576.0,
        cost.log_bytes_per_second * 3600.0 / 1_073_741_824.0,
        cost.evidence_bytes_per_second,
        cost.free_ms.0,
        cost.free_ms.1,
        cost.logged_ms.0,
        cost.logged_ms.1,
        cost.added_ms.0,
        cost.added_ms.1,
    )
}

// REQ: OA-REG-006
#[test]
fn input_log_cost_is_measured_at_a_small_size() {
    let cost = measure(60, 3, 6);
    assert!(cost.log_bytes_per_second > 0.0);
    assert!(report(&cost).contains("60 aircraft"));
}

// Release only: the lane workflow with `release` and the filter `input_log_cost`.
// REQ: OA-REG-006
#[test]
fn input_log_cost_at_one_thousand_and_ten_thousand_aircraft() {
    if cfg!(debug_assertions) {
        return;
    }
    for aircraft in [1_000, 10_000] {
        let line = report(&measure(aircraft, 12, 60));
        let _ = writeln!(std::io::stderr(), "{line}");
    }
}
