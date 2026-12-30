//! What the tracker did with every report of a recorded interval (a measurement). Shell.
//!
//! `velocity-heard CLIP SNAPSHOT CENTER SFDPS START,END RECORD_DIR TRACE_FILE` runs the session
//! `regional-scale-load --whole-nas --grade-files --cut-to-center` runs, on the same files, with
//! the same settings, and beside its record writes one record per report offered to the tracker
//! (`oa_track_core::velocity_trace`). The aircraft are chosen by the reader of the file: what a
//! session does with a report depends on the others (its clock, its sources' order), so all of
//! them are fed.

use oa_fresh_day::centre::Centre;
use oa_regional_measure::whole_nas::{run_whole_nas_days_with_plans, WholeNasConfig};
use oa_regional_measure::whole_nas_pace::RealAdaptation;
use oa_track_core::velocity_trace;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str =
    "usage: velocity-heard CLIP SNAPSHOT CENTER SFDPS START,END RECORD_DIR TRACE_FILE";

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [clip, snapshot, centre, sfdps, window, record, trace] = args.as_slice() else {
        return Err(USAGE.to_string());
    };
    let window = window
        .split_once(',')
        .and_then(|(a, b)| Some((a.parse::<i64>().ok()?, b.parse::<i64>().ok()?)))
        .filter(|(a, b)| 0 < *a && a < b)
        .ok_or(USAGE)?;
    let config = WholeNasConfig {
        real: Some(RealAdaptation {
            cut: true,
            ..RealAdaptation::new(PathBuf::from(snapshot), Centre::named(centre)?)
        }),
        record: Some(PathBuf::from(record)),
        grade_files: true,
        ..WholeNasConfig::default()
    };
    let file = std::fs::File::create(trace).map_err(|e| format!("{trace}: {e}"))?;
    velocity_trace::open(Box::new(std::io::BufWriter::with_capacity(1 << 20, file)));
    let done = run_whole_nas_days_with_plans(
        &config,
        &[PathBuf::from(clip)],
        &[PathBuf::from(sfdps)],
        Some(window),
    );
    if !velocity_trace::close() {
        return Err(format!("{trace}: a record could not be written"));
    }
    done.map(|_| ())
}

fn main() -> ExitCode {
    // The allocator setting comes before anything of size is allocated (OA-REG-064).
    oa_malloc_tune::fix_large_block_threshold();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("velocity-heard: {message}");
            ExitCode::from(1)
        }
    }
}
