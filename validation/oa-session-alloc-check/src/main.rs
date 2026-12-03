//! Allocation check of the regional session's frame loop (RULESET C1, C3, C5; OA-REG-081). Shell.
//!
//! `oa-session-alloc-check [--aircraft N] [--warmup N] [--frames N] [--max-calls N] [--max-bytes N]
//! [--sizes]` runs the synthetic scale load through the real `regional_step`, counts the global
//! allocator calls of every measured frame after the warm-up, and fails when a frame is above
//! the stated numbers. Load building and frame disposal are outside the counted window. One JSON
//! line is printed. A positive control (a known allocation must be counted) runs first; without
//! it the check fails, so a missing hook can never read as zero allocations.
mod allocator;

use oa_regional_session::runtime::regional_step;
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use std::collections::BTreeMap;
use std::process::ExitCode;

const SEED: u64 = 20_261_201;

struct Args {
    aircraft: usize,
    warmup: u32,
    frames: u32,
    max_calls: Option<u64>,
    max_bytes: Option<u64>,
    sizes: bool,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        aircraft: 500,
        warmup: 40,
        frames: 10,
        max_calls: None,
        max_bytes: None,
        sizes: false,
    };
    while let Some(flag) = args.next() {
        let mut number = |name: &str| -> Result<u64, String> {
            args.next()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| format!("{name} needs a number"))
        };
        match flag.as_str() {
            "--aircraft" => out.aircraft = number("--aircraft")? as usize,
            "--warmup" => out.warmup = number("--warmup")? as u32,
            "--frames" => out.frames = number("--frames")? as u32,
            "--max-calls" => out.max_calls = Some(number("--max-calls")?),
            "--max-bytes" => out.max_bytes = Some(number("--max-bytes")?),
            "--sizes" => out.sizes = true,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(out)
}

/// The positive control: a known allocation, made while armed, must be counted with its size.
fn control_counts() -> bool {
    allocator::start();
    let held: Vec<u8> = Vec::with_capacity(4099);
    std::hint::black_box(&held);
    let window = allocator::stop();
    window.calls >= 1 && window.bytes >= 4099 && window.sizes.contains(&4099)
}

/// `PASS`, or the first thing wrong, as a status word.
fn verdict(
    args: &Args,
    windows: usize,
    logged_all: bool,
    max_calls: u64,
    max_bytes: u64,
    control: bool,
) -> &'static str {
    if !control {
        "FAIL_CONTROL"
    } else if windows == 0 || !logged_all {
        "FAIL_NO_WINDOW"
    } else if args.max_calls.is_some_and(|limit| max_calls > limit)
        || args.max_bytes.is_some_and(|limit| max_bytes > limit)
    {
        "FAIL_ALLOCATIONS"
    } else {
        "PASS"
    }
}

fn run(args: &Args) -> Result<(Vec<allocator::Window>, String), String> {
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: args.aircraft,
        variant: LoadVariant::Conus,
    });
    let mut runtime = new_runtime(centre_for(LoadVariant::Conus), profile_for(false), false)?;
    let mut digest = Vec::new();
    let mut windows = Vec::new();
    for second in 1..=args.warmup + args.frames {
        let batch = load.batch(second)?;
        let measured = second > args.warmup;
        if measured {
            allocator::start();
        }
        let frame = regional_step(&mut runtime, &batch);
        if measured {
            windows.push(allocator::stop());
        }
        let frame = frame?;
        let s = &frame.surveillance;
        digest.extend_from_slice(&s.frame_sha256);
        digest.extend_from_slice(format!("{:?}{:?}", s.tracks, s.flags).as_bytes());
        digest = oa_sha256::sha256(&digest).to_vec();
    }
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Ok((windows, hex))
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
    let (windows, digest) = match run(&args) {
        Ok(done) => done,
        Err(text) => {
            eprintln!("run failed: {text}");
            return ExitCode::from(2);
        }
    };
    let calls: Vec<u64> = windows.iter().map(|w| w.calls).collect();
    let bytes: Vec<u64> = windows.iter().map(|w| w.bytes).collect();
    let max_calls = calls.iter().copied().max().unwrap_or(0);
    let max_bytes = bytes.iter().copied().max().unwrap_or(0);
    let logged_all = windows.iter().all(|w| w.sizes.len() as u64 == w.calls);
    let verdict = verdict(
        &args,
        windows.len(),
        logged_all,
        max_calls,
        max_bytes,
        control,
    );
    println!(
        "{{\"status\":\"{verdict}\",\"aircraft\":{},\"warmup\":{},\"frames\":{},\"calls_per_frame\":{calls:?},\"bytes_per_frame\":{bytes:?},\"max_calls\":{max_calls},\"max_bytes\":{max_bytes},\"digest\":\"{digest}\"}}",
        args.aircraft, args.warmup, args.frames
    );
    if args.sizes {
        // By request size over the measured frames, per frame (the average).
        let mut by_size: BTreeMap<usize, u64> = BTreeMap::new();
        for w in &windows {
            for &size in &w.sizes {
                *by_size.entry(size).or_insert(0) += 1;
            }
        }
        let n = windows.len().max(1) as u64;
        for (size, count) in by_size {
            println!(
                "size {size:>9} B  calls/frame {:>8.2}  bytes/frame {:>10}",
                count as f64 / n as f64,
                count * size as u64 / n
            );
        }
    }
    if verdict == "PASS" {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn args(max_calls: Option<u64>, max_bytes: Option<u64>) -> Args {
        Args {
            aircraft: 500,
            warmup: 40,
            frames: 10,
            max_calls,
            max_bytes,
            sizes: false,
        }
    }

    // REQ: OA-REG-081
    #[test]
    fn the_limits_pass_at_the_number_and_fail_one_over() {
        let a = args(Some(14), Some(100));
        assert_eq!(verdict(&a, 10, true, 14, 100, true), "PASS");
        assert_eq!(verdict(&a, 10, true, 15, 100, true), "FAIL_ALLOCATIONS");
        assert_eq!(verdict(&a, 10, true, 14, 101, true), "FAIL_ALLOCATIONS");
        assert_eq!(
            verdict(&args(None, None), 10, true, u64::MAX, u64::MAX, true),
            "PASS"
        );
    }

    // REQ: OA-REG-081
    #[test]
    fn a_missing_control_window_or_size_log_fails_before_the_limits_are_read() {
        let a = args(Some(14), None);
        assert_eq!(verdict(&a, 10, true, 0, 0, false), "FAIL_CONTROL");
        assert_eq!(verdict(&a, 0, true, 0, 0, true), "FAIL_NO_WINDOW");
        assert_eq!(verdict(&a, 10, false, 0, 0, true), "FAIL_NO_WINDOW");
    }

    // REQ: OA-REG-081
    #[test]
    fn the_arguments_are_read_and_a_bad_one_is_refused() {
        let words = |list: &[&str]| list.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let a = parse(words(&["--aircraft", "5000", "--max-calls", "7", "--sizes"]).into_iter())
            .expect("arguments");
        assert_eq!((a.aircraft, a.max_calls, a.sizes), (5000, Some(7), true));
        assert_eq!((a.warmup, a.frames, a.max_bytes), (40, 10, None));
        assert!(parse(words(&["--frames"]).into_iter()).is_err());
        assert!(parse(words(&["--frames", "x"]).into_iter()).is_err());
        assert!(parse(words(&["--nope"]).into_iter()).is_err());
    }

    // REQ: OA-REG-081
    #[test]
    fn the_counter_sees_a_known_allocation() {
        assert!(control_counts());
    }
}
