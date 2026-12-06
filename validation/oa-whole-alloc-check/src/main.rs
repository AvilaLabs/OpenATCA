//! Allocation check of the whole regional session after its start line (RULESET C1, C3, C5;
//! OA-REG-081). Shell.
//!
//! `oa-whole-alloc-check (--synthetic N | --clip FILE) [--warmup S] [--seconds S] [--no-render]
//! [--no-msaw]` builds the runtime, runs `--warmup` seconds uncounted, then counts every global
//! allocator call and free of the rest of the run, by call site. The synthetic load counts the
//! session's row parser and `regional_step` of each second; the clip counts the importer's
//! normalizer, the second batcher and `regional_step`. The load's own line generation and the
//! drop of the frame's text are outside the clip's window only where they are the harness's;
//! everything else the process does after the start line is in it. The output is one JSON line
//! and one `site` line per distinct stack, with the stack's return addresses as offsets into the
//! executable, for `tools/alloc_sites.py` to resolve with `addr2line`.
//!
//! A positive control runs first: a known allocation made while armed must be counted at a site.
//! Without it the run fails (`FAIL_CONTROL`), so a missing hook can never read as zero.
mod allocator;

use oa_regional_session::recordings_reader::RecordingSource;
use oa_regional_session::recordings_stream::{stream_normalized_events, StreamInput};
use oa_regional_session::runtime::regional_step;
use oa_regional_session::scale_clip::{Ticker, STOP};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use oa_regional_session::session::ReceiptBatch;
use oa_regional_session::{parse_event_line, NormalizedEvent};
use std::path::PathBuf;
use std::process::ExitCode;

const SEED: u64 = 20_261_201;
const SECOND_NS: i64 = 1_000_000_000;
const CENTRE: [u8; 4] = *b"ZAU1";

struct Args {
    synthetic: Option<usize>,
    clip: Option<PathBuf>,
    warmup: u32,
    seconds: u32,
    render: bool,
    msaw: bool,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        synthetic: None,
        clip: None,
        warmup: 40,
        seconds: 60,
        render: true,
        msaw: true,
    };
    while let Some(flag) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match flag.as_str() {
            "--synthetic" => {
                out.synthetic = Some(value("--synthetic")?.parse().map_err(|_| "--synthetic N")?)
            }
            "--clip" => out.clip = Some(PathBuf::from(value("--clip")?)),
            "--warmup" => out.warmup = value("--warmup")?.parse().map_err(|_| "--warmup S")?,
            "--seconds" => out.seconds = value("--seconds")?.parse().map_err(|_| "--seconds S")?,
            "--no-render" => out.render = false,
            "--no-msaw" => out.msaw = false,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if out.synthetic.is_some() == out.clip.is_some() {
        return Err("exactly one of --synthetic N and --clip FILE".into());
    }
    Ok(out)
}

/// The positive control: a known allocation, made while armed, must be counted with its size
/// and with a stack.
fn control_counts() -> bool {
    allocator::reset();
    allocator::arm();
    let held: Vec<u8> = Vec::with_capacity(4099);
    std::hint::black_box(&held);
    allocator::disarm();
    let window = allocator::read();
    drop(held);
    window.allocs >= 1
        && window.bytes >= 4099
        && window
            .sites
            .iter()
            .any(|s| s.bytes >= 4099 && !s.frames.is_empty())
}

/// What a run counted: allocator calls per second stepped, for the report.
struct Run {
    per_second: Vec<(u64, u64)>,
    /// The hash of every frame's own hash in order, folded on the stack: equal before and after
    /// a change when the frames are the same.
    digest: [u8; 32],
    /// The fewest and most open conflict alerts and open terrain warnings in a measured frame.
    ca_open: (u64, u64),
    msaw_open: (u64, u64),
}

/// A low end of a range, 0 when no frame was seen.
fn seen(low: u64) -> u64 {
    if low == u64::MAX {
        0
    } else {
        low
    }
}

/// Widens `range` to hold `value`; `u64::MAX` as the low end is "none seen yet".
fn widen(range: &mut (u64, u64), value: usize) {
    let value = value as u64;
    range.0 = range.0.min(value);
    range.1 = range.1.max(value);
}

/// Folds one frame's hash into the run's, without allocating.
fn fold(digest: &mut [u8; 32], frame_sha256: &[u8; 32]) {
    let mut both = [0u8; 64];
    let (head, tail) = both.split_at_mut(32);
    head.copy_from_slice(digest);
    tail.copy_from_slice(frame_sha256);
    *digest = oa_sha256::sha256(&both);
}

fn run_synthetic(args: &Args, aircraft: usize) -> Result<Run, String> {
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft,
        variant: LoadVariant::Conus,
    });
    let mut runtime = new_runtime(
        centre_for(LoadVariant::Conus),
        profile_for(args.render),
        args.msaw,
    )?;
    let mut run = Run {
        per_second: Vec::with_capacity(args.seconds as usize + 1),
        digest: [0; 32],
        ca_open: (u64::MAX, 0),
        msaw_open: (u64::MAX, 0),
    };
    allocator::reset();
    for second in 1..=args.warmup + args.seconds {
        let lines = load.lines(second);
        let measured = second > args.warmup;
        if measured {
            allocator::arm();
        }
        let before = allocator::counts();
        let events = lines
            .iter()
            .map(|line| parse_event_line(line).map_err(|e| format!("row refused: {e:?}")))
            .collect::<Result<Vec<_>, _>>();
        let result = events.and_then(|events| {
            let batch = ReceiptBatch {
                receipt_ns: i64::from(second) * SECOND_NS,
                source_clock_regressions: 0,
                events,
            };
            let frame = regional_step(&mut runtime, &batch)?;
            fold(&mut run.digest, &frame.surveillance.frame_sha256);
            if measured {
                widen(&mut run.ca_open, frame.surveillance.ca_open.len());
                let terrain = frame.surveillance.msaw.as_ref().map_or(0, |m| m.open.len());
                widen(&mut run.msaw_open, terrain);
            }
            Ok(())
        });
        let after = allocator::counts();
        if measured {
            allocator::disarm();
            run.per_second
                .push((after.0 - before.0, after.1 - before.1));
        }
        result?;
    }
    Ok(run)
}

fn run_clip(args: &Args, clip: &PathBuf) -> Result<Run, String> {
    let mut runtime = new_runtime(
        centre_for(LoadVariant::Conus),
        profile_for(args.render),
        args.msaw,
    )?;
    let mut run = Run {
        per_second: Vec::with_capacity(args.seconds as usize + 4),
        digest: [0; 32],
        ca_open: (u64::MAX, 0),
        msaw_open: (u64::MAX, 0),
    };
    allocator::reset();
    let inputs = [StreamInput {
        source: RecordingSource::Adsb,
        path: clip.clone(),
    }];
    let mut ticker = Ticker::default();
    let mut index: u32 = 0;
    let mut first: Option<i64> = None;
    let mut last = allocator::counts();
    let mut digest = [0u8; 32];
    let end = args.warmup + args.seconds;
    let mut step = |receipt_ns: i64, events: Vec<NormalizedEvent>| -> Result<(), String> {
        let second = {
            let origin = *first.get_or_insert(receipt_ns);
            u32::try_from((receipt_ns - origin) / SECOND_NS).unwrap_or(u32::MAX)
        };
        if second >= end {
            return Err(STOP.to_string());
        }
        index = second;
        let batch = ReceiptBatch {
            receipt_ns,
            source_clock_regressions: 0,
            events,
        };
        let frame = regional_step(&mut runtime, &batch)?;
        fold(&mut digest, &frame.surveillance.frame_sha256);
        drop(frame);
        if second + 1 == args.warmup {
            // The start line: everything after this step is counted.
            allocator::arm();
            last = allocator::counts();
        } else if second >= args.warmup && run.per_second.len() < run.per_second.capacity() {
            let now = allocator::counts();
            run.per_second.push((now.0 - last.0, now.1 - last.1));
            last = now;
        }
        Ok(())
    };
    let fed = stream_normalized_events(&inputs, None, CENTRE, |event, _| {
        ticker.push(event, &mut step)
    });
    let result = match fed {
        Ok(_) => ticker.finish(&mut step),
        Err(text) if text.contains(STOP) => Ok(()),
        Err(text) => Err(text),
    };
    allocator::disarm();
    let _ = index;
    run.digest = digest;
    result.map(|()| run)
}

fn exe_base() -> usize {
    let Ok(exe) = std::env::current_exe() else {
        return 0;
    };
    let exe = exe.to_string_lossy().into_owned();
    let Ok(maps) = std::fs::read_to_string("/proc/self/maps") else {
        return 0;
    };
    for line in maps.lines() {
        if line.contains(&exe) {
            let start = line.split('-').next().unwrap_or("");
            return usize::from_str_radix(start, 16).unwrap_or(0);
        }
    }
    0
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(text) => {
            eprintln!("{text}");
            return ExitCode::from(2);
        }
    };
    let control = control_counts();
    let outcome = match (&args.synthetic, &args.clip) {
        (Some(n), _) => run_synthetic(&args, *n),
        (_, Some(clip)) => run_clip(&args, clip),
        _ => Err("no load".to_string()),
    };
    let run = match outcome {
        Ok(run) => run,
        Err(text) => {
            eprintln!("run failed: {text}");
            return ExitCode::from(2);
        }
    };
    let window = allocator::read();
    let base = exe_base();
    let status = if !control {
        "FAIL_CONTROL"
    } else if run.per_second.is_empty() {
        "FAIL_NO_WINDOW"
    } else {
        "COUNTED"
    };
    let allocs: Vec<u64> = run.per_second.iter().map(|p| p.0).collect();
    let frees: Vec<u64> = run.per_second.iter().map(|p| p.1).collect();
    let stat = |v: &[u64]| {
        (
            v.iter().copied().min().unwrap_or(0),
            v.iter().copied().max().unwrap_or(0),
        )
    };
    let (amin, amax) = stat(&allocs);
    let (fmin, fmax) = stat(&frees);
    let digest: String = run.digest.iter().map(|b| format!("{b:02x}")).collect();
    println!(
        "{{\"status\":\"{status}\",\"mode\":\"{}\",\"seconds\":{},\"warmup\":{},\"allocs\":{},\"reallocs\":{},\"frees\":{},\"bytes\":{},\"sites\":{},\"lost_sites\":{},\"allocs_per_second_min\":{amin},\"allocs_per_second_max\":{amax},\"frees_per_second_min\":{fmin},\"frees_per_second_max\":{fmax},\"ca_open_min\":{},\"ca_open_max\":{},\"msaw_open_min\":{},\"msaw_open_max\":{},\"digest\":\"{digest}\",\"exe_base\":\"{base:#x}\"}}",
        if args.synthetic.is_some() { "synthetic" } else { "clip" },
        run.per_second.len(),
        args.warmup,
        window.allocs,
        window.reallocs,
        window.frees,
        window.bytes,
        window.sites.len(),
        window.lost_sites,
        seen(run.ca_open.0),
        run.ca_open.1,
        seen(run.msaw_open.0),
        run.msaw_open.1,
    );
    for site in &window.sites {
        let frames: Vec<String> = site
            .frames
            .iter()
            .map(|a| format!("{:x}", a.wrapping_sub(base)))
            .collect();
        println!(
            "site calls={} bytes={} frames={}",
            site.calls,
            site.bytes,
            frames.join(",")
        );
    }
    if status == "COUNTED" {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(|w| w.to_string())
            .collect::<Vec<_>>()
            .into_iter()
    }

    // REQ: OA-REG-081
    #[test]
    fn the_arguments_are_read_and_a_bad_one_is_refused() {
        let a = parse(words(&[
            "--synthetic",
            "500",
            "--seconds",
            "7",
            "--no-msaw",
        ]))
        .expect("args");
        assert_eq!(
            (a.synthetic, a.seconds, a.warmup, a.msaw, a.render),
            (Some(500), 7, 40, false, true)
        );
        assert!(parse(words(&[])).is_err());
        assert!(parse(words(&["--synthetic", "5", "--clip", "x"])).is_err());
        assert!(parse(words(&["--synthetic"])).is_err());
        assert!(parse(words(&["--synthetic", "x"])).is_err());
        assert!(parse(words(&["--nope"])).is_err());
    }

    // REQ: OA-REG-081
    #[test]
    fn the_counter_sees_a_known_allocation_at_a_site() {
        assert!(control_counts());
    }
}
