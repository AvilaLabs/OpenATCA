//! Measured simultaneous-track scale test (CAP gate J1c). Shell (B1/B3/B7).
//!
//! `regional-scale-load [--variant conus|dense|both] [--aircraft N] [--seconds N] [--warmup N]
//! [--seed N] [--render] [--msaw] [--memory] [--heap] [--stages] [--clip FILE ...]` runs a deterministic synthetic ADS-B load through the real
//! regional runtime, one receipt cutoff per simulated second, and prints the measurement table.
//! The load and every product are deterministic; wall-clock time and memory are printed, never
//! hashed (RULESET B6). Build and run in release.

use oa_regional_session::scale_clip::{run_clip_report, ClipArgs, ClipConfig};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant};
use oa_regional_session::scale_run::{report, run, run_with_report, RunConfig};
use oa_regional_session::scale_stages::stage_table;
use std::process::ExitCode;

const USAGE: &str = "usage: regional-scale-load [--variant conus|dense|both] [--aircraft N] [--seconds N] [--warmup N] [--seed N] [--render] [--msaw] [--ca-reference] [--progress] [--memory] [--heap] [--stages] [--clip FILE [--out DIR] [--from S] [--to S] [--snap S,S] [--view conus|chicago]]";

struct Args {
    variants: Vec<LoadVariant>,
    aircraft: usize,
    seconds: u32,
    warmup_s: u32,
    seed: u64,
    render: bool,
    msaw: bool,
    ca_reference: bool,
    progress: bool,
    clip: ClipArgs,
    memory: bool,
    heap: bool,
    stages: bool,
}

fn number<T: std::str::FromStr>(value: Option<String>) -> Result<T, String> {
    value
        .ok_or_else(|| USAGE.to_string())?
        .parse()
        .map_err(|_| USAGE.to_string())
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        variants: vec![LoadVariant::Conus, LoadVariant::Dense],
        aircraft: 10_000,
        seconds: 600,
        warmup_s: 30,
        seed: 20_261_201,
        render: false,
        msaw: false,
        ca_reference: false,
        progress: false,
        clip: ClipArgs::default(),
        memory: false,
        heap: false,
        stages: false,
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--variant" => {
                let name = args.next().ok_or_else(|| USAGE.to_string())?;
                out.variants = if name == "both" {
                    vec![LoadVariant::Conus, LoadVariant::Dense]
                } else {
                    vec![LoadVariant::parse(&name).ok_or_else(|| USAGE.to_string())?]
                };
            }
            "--aircraft" => out.aircraft = number(args.next())?,
            "--seconds" => out.seconds = number(args.next())?,
            "--warmup" => out.warmup_s = number(args.next())?,
            "--seed" => out.seed = number(args.next())?,
            "--render" => out.render = true,
            "--msaw" => out.msaw = true,
            "--ca-reference" => out.ca_reference = true,
            "--progress" => out.progress = true,
            "--memory" => out.memory = true,
            "--heap" => out.heap = true,
            "--stages" => {
                out.stages = true;
                out.ca_reference = true;
            }
            other => {
                if !out.clip.accept(other, &mut args)? {
                    return Err(USAGE.to_string());
                }
            }
        }
    }
    Ok(out)
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    // seal-allow: a /proc file naming the host CPU for the measurement record; never an input
    let cpu = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|l| {
                l.strip_prefix("model name")
                    .map(|r| r.trim_start_matches([' ', '\t', ':']).to_string())
            })
        })
        .unwrap_or_default();
    let cores = std::thread::available_parallelism().map_or(0, usize::from);
    println!("machine: {cpu}, {cores} logical cores, single-threaded run");
    if let Some(clip) = &args.clip.clip {
        let config = ClipConfig {
            from_s: args.clip.from_s,
            to_s: args.clip.to_s,
            warmup_s: args.warmup_s,
            render: args.render,
            msaw: args.msaw,
            chicago: args.clip.chicago,
            snaps: args.clip.snaps.clone(),
            out: args.clip.out.clone(),
            progress: args.progress,
            memory: args.memory,
            heap: args.heap,
            stages: args.stages,
        };
        return match run_clip_report(&config, clip) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("run failed: {message}");
                ExitCode::from(1)
            }
        };
    }
    for variant in args.variants {
        let config = RunConfig {
            load: LoadSpec {
                seed: args.seed,
                aircraft: args.aircraft,
                variant,
            },
            seconds: args.seconds,
            warmup_s: args.warmup_s,
            render: args.render,
            msaw: args.msaw,
            ca_reference: args.ca_reference,
        };
        let progress = args.progress;
        let show = |sample: &oa_regional_session::scale_run::FrameSample| {
            if progress {
                eprintln!(
                    "second {} tracks {} step {:.0} ms rss {} MiB",
                    sample.second,
                    sample.tracks,
                    sample.step_ns as f64 / 1.0e6,
                    sample.peak_rss_kib / 1024
                );
            }
        };
        let result = if args.memory {
            run_with_report(&config, show).map(|(result, memory)| (result, Some(memory)))
        } else {
            run(&config, show).map(|result| (result, None))
        };
        match result {
            Ok((result, memory)) => {
                println!("{}", report(&result));
                if args.stages {
                    println!("{}", stage_table(&result));
                }
                if let Some(memory) = memory {
                    println!("{}", memory.to_tsv());
                }
            }
            Err(message) => {
                eprintln!("run failed: {message}");
                return ExitCode::from(1);
            }
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn parse(flags: &[&str]) -> Result<Args, String> {
        parse_args(flags.iter().map(|f| f.to_string()))
    }

    // REQ: OA-REG-061
    #[test]
    fn a_flag_neither_the_run_nor_the_clip_takes_is_refused_with_the_usage() {
        assert_eq!(parse(&["--no-such-flag"]).err(), Some(USAGE.to_string()));
        assert_eq!(parse(&["--seconds"]).err(), Some(USAGE.to_string()));
    }

    // REQ: OA-REG-061
    #[test]
    fn a_clip_flag_reaches_the_clip_arguments_and_a_run_flag_does_not() {
        let args = parse(&["--clip", "a.clip", "--render", "--seconds", "7"]).unwrap();
        assert_eq!(
            args.clip.clip.as_deref(),
            Some(std::path::Path::new("a.clip"))
        );
        assert!(args.render);
        assert_eq!(args.seconds, 7);
        assert!(parse(&[]).unwrap().clip.clip.is_none());
    }
}
