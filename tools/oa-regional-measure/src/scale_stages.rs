//! The stage-time table of the scale tool (performance track). Shell (B1, B3, B7).
//!
//! The whole `regional_step` (wall time, time on a CPU, time waiting in the run queue), a
//! standalone conflict-alert cycle on the frame's tracks, and each stage inside the step as the
//! stage clock (`stage_clock.rs`) brackets it: tracker advance, row preparation, conflict alert,
//! MSAW, scope build, declutter, raster, digest. A last row, "step, not in any stage", is the step
//! wall time less the stages, so the stage rows and that row add up to the step. Timings are
//! measurements only: they are read after a frame is computed and never enter a frame, a hash or
//! a decision (RULESET B6).

use crate::scale_run::{measured, percentile, FrameSample, RunResult};
use crate::stage_clock::{STAGE_COUNT, STAGE_NAMES};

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

/// The stages inside a step that the tool cannot bracket. Every stage is bracketed now.
pub const UNBRACKETED: [&str; 0] = [];

/// The row of the step time that is in no stage.
pub const OUTSIDE_STAGES: &str = "step, not in any stage";

/// The step's wall nanoseconds less the stages' nanoseconds, 0 where the stages sum to more.
pub fn outside_stages_ns(sample: &FrameSample) -> u64 {
    let inside = sample
        .stage_ns
        .iter()
        .fold(0u64, |sum, ns| sum.saturating_add(*ns));
    sample.step_ns.saturating_sub(inside)
}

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
    // A run with the stage clock off has every stage at zero and no stage rows.
    if frames.iter().any(|f| f.stage_ns.iter().any(|ns| *ns != 0)) {
        for at in 0..STAGE_COUNT {
            let values: Vec<u64> = frames
                .iter()
                .map(|f| f.stage_ns.get(at).copied().unwrap_or(0))
                .collect();
            rows.push((
                STAGE_NAMES.get(at).copied().unwrap_or("?"),
                stage_stats(&values),
            ));
        }
        let outside: Vec<u64> = frames.iter().map(outside_stages_ns).collect();
        rows.push((OUTSIDE_STAGES, stage_stats(&outside)));
    }
    let mut counts = String::new();
    if frames
        .iter()
        .any(|f| f.pass_counts.iter().any(|p| p.groups != 0))
    {
        counts.push_str("# declutter passes of a step, blocks (p50, p99, max over the window)\npass\tcounter\tp50\tp99\tmax\n");
        for pass in 0..crate::stage_clock::PASS_SLOTS {
            for (name, pick) in PASS_ROWS {
                let mut values: Vec<u64> = frames
                    .iter()
                    .map(|f| f.pass_counts.get(pass).map_or(0, pick))
                    .collect();
                if values.iter().all(|v| *v == 0) {
                    continue;
                }
                let p50 = percentile(&mut values, 50);
                let p99 = percentile(&mut values, 99);
                let max = values.last().copied().unwrap_or(0);
                counts.push_str(&format!("{}\t{name}\t{p50}\t{p99}\t{max}\n", pass + 1));
            }
        }
    }
    if frames
        .iter()
        .any(|f| f.shadow.skipped != 0 || f.shadow.full != 0)
    {
        counts.push_str(
            "# tracker shadow scans of a step, confirmed tracks checked (p50, p99, max over the window)\ncheck\tp50\tp99\tmax\n",
        );
        type ShadowRow = (&'static str, fn(&crate::scale_run::FrameSample) -> u64);
        let rows: [ShadowRow; 2] = [
            ("passed over by the reach bound", |f| f.shadow.skipped),
            ("full prediction run", |f| f.shadow.full),
        ];
        for (name, pick) in rows {
            let mut values: Vec<u64> = frames.iter().map(pick).collect();
            let p50 = percentile(&mut values, 50);
            let p99 = percentile(&mut values, 99);
            let max = values.last().copied().unwrap_or(0);
            counts.push_str(&format!("{name}\t{p50}\t{p99}\t{max}\n"));
        }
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
    out.push_str(&counts);
    out
}

/// One counter of a declutter pass: its label and how to read it.
type PassRow = (&'static str, fn(&crate::stage_clock::PassCounts) -> u64);

/// The counters of a declutter pass, as rows of the stage output.
const PASS_ROWS: [PassRow; 11] = [
    ("blocks handled", |p| u64::from(p.groups)),
    (
        "clear-place search skipped, flag kept from the pass before",
        |p| u64::from(p.skipped_by_kept_flag),
    ),
    ("every place found taken afresh", |p| {
        u64::from(p.taken_afresh)
    }),
    ("came in with a flag from the pass before", |p| {
        u64::from(p.flagged_before)
    }),
    ("flag unusable, a block placed before it differed", |p| {
        u64::from(p.flag_lost_to_placed)
    }),
    ("places tested for every place taken", |p| {
        u64::from(p.taken_probes)
    }),
    ("places tested for a clear one", |p| {
        u64::from(p.clear_probes)
    }),
    ("places scored for the shortened block", |p| {
        u64::from(p.scored_probes)
    }),
    ("pass time, microseconds", |p| p.pass_ns / 1_000),
    ("  of it the every-place-taken test, microseconds", |p| {
        p.taken_ns / 1_000
    }),
    ("  of it choosing the block, microseconds", |p| {
        p.choose_ns / 1_000
    }),
];
