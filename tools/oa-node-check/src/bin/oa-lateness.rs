//! Measures how long after its measurement time each report reached the receiver, per source
//! kind, over a window of a recorded stream: the figure `LATE_NS` is set from.
//!
//! Usage: `oa-lateness <adsb.oaf> <sfdps.oaf> <from_unix_ns> <to_unix_ns> [threshold_ns]`; the
//! session's reader needs both streams, so a recording with only one is given a status-only file
//! for the other.
//! The window is on receipt time and passes the sealed-data guard like every other reader. Prints
//! one line per source kind: count, mean, percentiles, maximum (milliseconds), and how many
//! reports were later than the threshold (default: `LATE_NS`).

use oa_node_check::LATE_NS;
use oa_regional_session::input::{source_name, SourceKind};
use oa_regional_session::recordings_reader::RecordingSource;
use oa_regional_session::recordings_stream::{stream_normalized_events, StreamInput};
use std::path::PathBuf;
use std::process::ExitCode;

const KINDS: [SourceKind; 5] = [
    SourceKind::Surveillance,
    SourceKind::Flight,
    SourceKind::Route,
    SourceKind::Weather,
    SourceKind::Adaptation,
];

fn kind_index(kind: SourceKind) -> usize {
    KINDS.iter().position(|k| *k == kind).unwrap_or(0)
}

fn percentile(sorted: &[i64], per_million: usize) -> i64 {
    let last = sorted.len().saturating_sub(1);
    let at = last.saturating_mul(per_million) / 1_000_000;
    sorted.get(at).copied().unwrap_or(0)
}

fn run(args: &[String]) -> Result<(), String> {
    let [adsb, sfdps, from, to, rest @ ..] = args else {
        return Err(
            "usage: oa-lateness <adsb.oaf> <sfdps.oaf> <from_ns> <to_ns> [threshold_ns]".into(),
        );
    };
    let parse = |text: &str| text.parse::<i64>().map_err(|e| format!("{text}: {e}"));
    let (from, to) = (parse(from)?, parse(to)?);
    // The recordings are opened once through the guard, which refuses a sealed path before the
    // stream reads anything.
    for path in [adsb, sfdps] {
        oa_sealed::open(std::path::Path::new(path)).map_err(|e| format!("{path}: {e:?}"))?;
    }
    let threshold = rest.first().map_or(Ok(LATE_NS), |t| parse(t))?;
    let mut delays: [Vec<i64>; 5] = Default::default();
    let inputs = [
        StreamInput {
            source: RecordingSource::Adsb,
            path: PathBuf::from(adsb),
        },
        StreamInput {
            source: RecordingSource::Sfdps,
            path: PathBuf::from(sfdps),
        },
    ];
    let summary = stream_normalized_events(&inputs, Some((from, to)), *b"ZAU1", |event, _, _| {
        if let Some(list) = delays.get_mut(kind_index(event.source)) {
            list.push(event.receipt_ns.saturating_sub(event.source_ns));
        }
        Ok(())
    })?;
    println!(
        "window {from}..{to} ns, {} normalized events, threshold {threshold} ns",
        summary.normalized_events
    );
    for (kind, list) in KINDS.iter().zip(delays.iter_mut()) {
        if list.is_empty() {
            println!("{}: no reports", source_name(*kind));
            continue;
        }
        list.sort_unstable();
        let late = list.iter().filter(|d| **d > threshold).count();
        let mean = list.iter().map(|d| i128::from(*d)).sum::<i128>() / list.len() as i128;
        println!(
            "{}: n {} mean {} ms p50 {} p90 {} p99 {} p99.9 {} p99.99 {} max {} min {}; later than threshold {}",
            source_name(*kind),
            list.len(),
            mean / 1_000_000,
            percentile(list, 500_000) / 1_000_000,
            percentile(list, 900_000) / 1_000_000,
            percentile(list, 990_000) / 1_000_000,
            percentile(list, 999_000) / 1_000_000,
            percentile(list, 999_900) / 1_000_000,
            percentile(list, 1_000_000) / 1_000_000,
            list.first().copied().unwrap_or(0) / 1_000_000,
            late
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oa-lateness: {error}");
            ExitCode::FAILURE
        }
    }
}
