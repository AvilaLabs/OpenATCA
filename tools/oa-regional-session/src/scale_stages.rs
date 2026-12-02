//! The stage-time table of the scale tool (performance track). Shell (B1, B3, B7).
//!
//! Only what the tool can bracket from outside a step is measured: the whole `regional_step` (wall
//! time, time on a CPU, time waiting in the run queue) and a standalone conflict-alert cycle on the
//! frame's tracks. The stages inside a step (tracker advance, row preparation, MSAW, scope build,
//! declutter, raster, digest) sit inside `runtime.rs` and `surveillance.rs` functions and are
//! listed in the table's trailer, not estimated. Timings are measurements only: they are read
//! after a frame is computed and never enter a frame, a hash or a decision (RULESET B6).

use crate::scale_run::{measured, percentile, RunResult};

/// One stage's distribution over the measured window, whole microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageStats {
    pub p50_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
    /// Sum over the window, whole microseconds.
    pub total_us: u64,
}

/// Nanoseconds as whole microseconds, half up.
pub fn us_rounded(ns: u64) -> u64 {
    ns.saturating_add(500) / 1_000
}

/// Nearest-rank p50 and p99, the maximum and the sum of `values_ns`, each in whole microseconds
/// (rounded half up). All zero for no values.
pub fn stage_stats(values_ns: &[u64]) -> StageStats {
    let mut sorted = values_ns.to_vec();
    let p50 = percentile(&mut sorted, 50);
    let p99 = percentile(&mut sorted, 99);
    StageStats {
        p50_us: us_rounded(p50),
        p99_us: us_rounded(p99),
        max_us: us_rounded(sorted.last().copied().unwrap_or(0)),
        total_us: us_rounded(values_ns.iter().fold(0u64, |a, v| a.saturating_add(*v))),
    }
}

/// `part` as parts per thousand of `whole`, rounded down; 0 when `whole` is 0.
pub fn permille(part: u64, whole: u64) -> u64 {
    if whole == 0 {
        return 0;
    }
    u64::try_from(u128::from(part) * 1000 / u128::from(whole)).unwrap_or(u64::MAX)
}

/// The stages inside a step that the tool cannot bracket without editing the runtime or the
/// surveillance module.
pub const UNBRACKETED: [&str; 7] = [
    "tracker advance",
    "prepare rows",
    "MSAW",
    "scope build",
    "declutter",
    "raster",
    "digest",
];

/// The stage table of a run's measured window, one row per stage the tool brackets from outside.
/// A run without `ca_reference` has no CA row.
pub fn stage_table(result: &RunResult) -> String {
    let frames = measured(result);
    let column = |pick: fn(&crate::scale_run::FrameSample) -> u64| -> Vec<u64> {
        frames.iter().map(pick).collect()
    };
    let wall = stage_stats(&column(|f| f.step_ns));
    let mut rows = vec![
        ("step, wall", wall),
        ("step, on a CPU", stage_stats(&column(|f| f.cpu_ns))),
        (
            "step, waiting in the run queue",
            stage_stats(&column(|f| f.wait_ns)),
        ),
    ];
    if result.config.ca_reference {
        rows.push((
            "CA cycle alone, on a CPU (outside the step)",
            stage_stats(&column(|f| f.ca_reference_ns)),
        ));
    }
    let mut out = String::from(
        "# stage times over the measured window, microseconds\nstage\tp50_us\tp99_us\tmax_us\ttotal_us\tshare_of_step_wall_permille\n",
    );
    for (name, s) in rows {
        out.push_str(&format!(
            "{name}\t{}\t{}\t{}\t{}\t{}\n",
            s.p50_us,
            s.p99_us,
            s.max_us,
            s.total_us,
            permille(s.total_us, wall.total_us)
        ));
    }
    out.push_str(&format!(
        "# not bracketed (inside runtime.rs and surveillance.rs functions): {}\n",
        UNBRACKETED.join(", ")
    ));
    out
}
