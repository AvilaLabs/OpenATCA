//! The memory of the whole-NAS session over time, with a counting allocator linked (row w2-66).
//! Shell. Validation only: the product binary links no allocator hook and cannot be touched by it.
//!
//! `oa-whole-memory-check --out DIR (--clip FILE [--snapshot FILE] | --soak SECONDS [--aircraft N])
//! [--seconds N] [--pace] [--commands] [--grade-files] [--safety-digest] [--warmup-min M]
//! [--max-live-growth-kib K] [--max-rss-growth-kib K]` runs the session into the new folder
//! `DIR` with `memory-series.tsv` on, the live heap of the counting allocator in every sample.
//! A clip run names, at its end, every big buffer alive (`heap-big.tsv`: size and the stack as
//! offsets into the executable, for `addr2line`). A soak runs a synthetic load of constant
//! traffic for the given simulated seconds and then judges the series: from `--warmup-min`
//! (default 30) to the last sample, the live heap and the resident memory may grow no more than
//! the given limits (default 1,024 KiB each); the verdict line is `SOAK PASS` or `SOAK FAIL`.
mod allocator;

use oa_regional_session::memory_series::{set_heap_probe, set_sample_hook};
use oa_regional_session::parse_event_line;
use oa_regional_session::recordings_stream::NormalizedStreamSummary;
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::whole_nas::{
    run_whole_nas_events, run_whole_nas_file, WholeNasConfig, FRAME_SIZE,
};
use oa_regional_session::whole_nas_commands::{CommandConfig, EVERY_S};
use oa_regional_session::whole_nas_pace::{RealAdaptation, ZJX_VIEW};
use oa_regional_session::NormalizedEvent;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::OnceLock;

static OUT: OnceLock<PathBuf> = OnceLock::new();

const SEED: u64 = 20_261_201;
const DEFAULT_LIMIT_KIB: u64 = 1_024;

struct Args {
    out: PathBuf,
    clip: Option<PathBuf>,
    snapshot: Option<PathBuf>,
    soak: Option<u32>,
    aircraft: usize,
    seconds: Option<i64>,
    pace: bool,
    commands: bool,
    grade_files: bool,
    safety_digest: bool,
    warmup_min: u32,
    max_live_kib: u64,
    max_rss_kib: u64,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        out: PathBuf::new(),
        clip: None,
        snapshot: None,
        soak: None,
        aircraft: 650,
        seconds: None,
        pace: false,
        commands: false,
        grade_files: false,
        safety_digest: false,
        warmup_min: 30,
        max_live_kib: DEFAULT_LIMIT_KIB,
        max_rss_kib: DEFAULT_LIMIT_KIB,
    };
    let mut have_out = false;
    while let Some(flag) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match flag.as_str() {
            "--out" => {
                out.out = PathBuf::from(value("--out")?);
                have_out = true;
            }
            "--clip" => out.clip = Some(PathBuf::from(value("--clip")?)),
            "--snapshot" => out.snapshot = Some(PathBuf::from(value("--snapshot")?)),
            "--soak" => out.soak = Some(value("--soak")?.parse().map_err(|_| "--soak SECONDS")?),
            "--aircraft" => {
                out.aircraft = value("--aircraft")?.parse().map_err(|_| "--aircraft N")?
            }
            "--seconds" => {
                out.seconds = Some(value("--seconds")?.parse().map_err(|_| "--seconds N")?)
            }
            "--pace" => out.pace = true,
            "--commands" => out.commands = true,
            "--grade-files" => out.grade_files = true,
            "--safety-digest" => out.safety_digest = true,
            "--warmup-min" => {
                out.warmup_min = value("--warmup-min")?
                    .parse()
                    .map_err(|_| "--warmup-min M")?
            }
            "--max-live-growth-kib" => {
                out.max_live_kib = value("--max-live-growth-kib")?
                    .parse()
                    .map_err(|_| "--max-live-growth-kib K")?
            }
            "--max-rss-growth-kib" => {
                out.max_rss_kib = value("--max-rss-growth-kib")?
                    .parse()
                    .map_err(|_| "--max-rss-growth-kib K")?
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if !have_out {
        return Err("--out DIR is needed".into());
    }
    if out.clip.is_some() == out.soak.is_some() {
        return Err("exactly one of --clip FILE and --soak SECONDS".into());
    }
    if out.commands && !out.pace {
        return Err("--commands needs --pace".into());
    }
    Ok(out)
}

fn config(args: &Args) -> WholeNasConfig {
    WholeNasConfig {
        real: args.snapshot.as_ref().map(|snapshot| RealAdaptation {
            snapshot: snapshot.clone(),
            view: ZJX_VIEW,
        }),
        pace: args.pace,
        record: Some(args.out.clone()),
        commands: args.commands.then(|| CommandConfig {
            dir: args.out.join("input-log"),
            seed: 0,
            every_s: EVERY_S,
        }),
        safety_digest: args.safety_digest,
        grade_files: args.grade_files,
        memory_series: true,
        to_s: args.seconds,
        size: FRAME_SIZE,
        progress: true,
        ..WholeNasConfig::default()
    }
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

/// `heap-big.tsv`: the big buffers alive now, one line each, largest first. Rewritten at every
/// sample, so the file left at the end is the last sample's, taken while the session was alive.
fn write_big(out: &std::path::Path) -> Result<usize, String> {
    let base = exe_base();
    let mut live = allocator::big_live();
    live.sort_by(|a, b| b.size.cmp(&a.size));
    let mut text = format!(
        "size_bytes\tframes (offsets into the executable)\n# exe_base {base:#x}; allocations of {} bytes or more; {} not remembered\n",
        allocator::BIG,
        allocator::lost()
    );
    for item in &live {
        let frames: Vec<String> = item
            .frames
            .iter()
            .map(|address| format!("{:x}", address.wrapping_sub(base)))
            .collect();
        text.push_str(&format!("{}\t{}\n", item.size, frames.join(",")));
    }
    std::fs::write(out.join("heap-big.tsv"), text)
        .map_err(|e| format!("write heap-big.tsv: {e}"))?;
    Ok(live.len())
}

/// The value of one process line of the series at each sample: `(second, value)`.
fn process_series(text: &str, name: &str) -> Vec<(u32, u64)> {
    text.lines()
        .filter_map(|line| {
            let mut cols = line.split('\t');
            let second: u32 = cols.next()?.parse().ok()?;
            (cols.next()? == "process" && cols.next()? == name).then_some(())?;
            Some((second, cols.next()?.parse().ok()?))
        })
        .collect()
}

/// Growth of a series from its first sample at or after `from_s` to its last, or `None` when
/// there is no such sample.
fn growth_after(series: &[(u32, u64)], from_s: u32) -> Option<(u64, u64)> {
    let first = series.iter().find(|(second, _)| *second >= from_s)?;
    let last = series.last()?;
    Some((first.1, last.1))
}

fn judge(args: &Args) -> Result<bool, String> {
    let text = std::fs::read_to_string(args.out.join("memory-series.tsv"))
        .map_err(|e| format!("read memory-series.tsv: {e}"))?;
    let from_s = args.warmup_min * 60;
    let mut pass = true;
    for (name, scale, limit) in [
        ("heap live bytes", 1024, args.max_live_kib),
        ("VmRSS KiB", 1, args.max_rss_kib),
    ] {
        let series = process_series(&text, name);
        let Some((first, last)) = growth_after(&series, from_s) else {
            println!(
                "SOAK FAIL: no {name} sample at or after minute {}",
                args.warmup_min
            );
            return Ok(false);
        };
        let grown = last.saturating_sub(first) / scale;
        let ok = grown <= limit;
        pass &= ok;
        println!(
            "{name}: minute {} {first}, last {last}, grew {grown} KiB, limit {limit} KiB: {}",
            args.warmup_min,
            if ok { "ok" } else { "OVER" }
        );
    }
    Ok(pass)
}

fn sample_hook(_second: u32) {
    if let Some(out) = OUT.get() {
        let _ = write_big(out);
    }
}

type Feed = Result<Option<NormalizedStreamSummary>, String>;

fn run(args: &Args) -> Result<(), String> {
    let config = config(args);
    if let Some(dir) = config.commands.as_ref().map(|c| c.dir.clone()) {
        std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    if let Some(clip) = &args.clip {
        let run = run_whole_nas_file(&config, clip)?;
        println!(
            "updates {}, peak resident {} KiB",
            run.updates.len(),
            run.peak_rss_kib
        );
    } else if let Some(seconds) = args.soak {
        let load = ScaleLoad::new(LoadSpec {
            seed: SEED,
            aircraft: args.aircraft,
            variant: LoadVariant::Conus,
        });
        let run = run_whole_nas_events(
            &config,
            |sink: &mut dyn FnMut(NormalizedEvent) -> Result<(), String>| -> Feed {
                for second in 1..=seconds {
                    for line in load.lines(second) {
                        let event =
                            parse_event_line(&line).map_err(|e| format!("row refused: {e:?}"))?;
                        sink(event)?;
                    }
                }
                Ok(None)
            },
        )?;
        println!(
            "updates {}, peak resident {} KiB",
            run.updates.len(),
            run.peak_rss_kib
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(text) => {
            eprintln!("{text}");
            return ExitCode::from(2);
        }
    };
    if let Err(text) = std::fs::create_dir(&args.out) {
        eprintln!("create {}: {text}", args.out.display());
        return ExitCode::from(2);
    }
    allocator::warm();
    let _ = OUT.set(args.out.clone());
    set_heap_probe(allocator::numbers);
    set_sample_hook(sample_hook);
    if let Err(text) = run(&args) {
        eprintln!("run failed: {text}");
        return ExitCode::from(1);
    }
    println!("heap-big.tsv: the big buffers alive at the last sample");
    if args.soak.is_some() {
        return match judge(&args) {
            Ok(true) => {
                println!("SOAK PASS");
                ExitCode::SUCCESS
            }
            Ok(false) => {
                println!("SOAK FAIL");
                ExitCode::from(1)
            }
            Err(text) => {
                eprintln!("{text}");
                ExitCode::from(1)
            }
        };
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(|w| w.to_string())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn the_arguments_are_read_and_a_bad_one_is_refused() {
        let a = parse(words(&["--out", "x", "--soak", "60", "--aircraft", "10"])).expect("args");
        assert_eq!((a.soak, a.aircraft, a.warmup_min), (Some(60), 10, 30));
        assert!(parse(words(&["--soak", "60"])).is_err());
        assert!(parse(words(&["--out", "x"])).is_err());
        assert!(parse(words(&["--out", "x", "--soak", "1", "--clip", "c"])).is_err());
        assert!(parse(words(&["--out", "x", "--soak", "1", "--commands"])).is_err());
        assert!(parse(words(&["--out", "x", "--nope"])).is_err());
    }

    #[test]
    fn the_series_is_read_by_name_and_judged_from_the_warmup() {
        let text = "0\tprocess\tVmRSS KiB\t10\t10\t10\n\
                    1800\tprocess\tVmRSS KiB\t100\t100\t100\n\
                    3600\tprocess\tVmRSS KiB\t160\t160\t160\n\
                    3600\trun\tVmRSS KiB\t999\t0\t0\n";
        let series = process_series(text, "VmRSS KiB");
        assert_eq!(series, vec![(0, 10), (1800, 100), (3600, 160)]);
        assert_eq!(growth_after(&series, 1800), Some((100, 160)));
        assert_eq!(growth_after(&series, 3601), None);
    }

    #[test]
    fn the_counter_sees_a_big_buffer_with_its_stack_until_it_is_freed() {
        allocator::warm();
        let before = allocator::big_live().len();
        let held: Vec<u8> = Vec::with_capacity(1 << 20);
        std::hint::black_box(&held);
        let during = allocator::big_live();
        assert_eq!(during.len(), before + 1);
        assert!(during
            .iter()
            .any(|b| b.size == 1 << 20 && !b.frames.is_empty()));
        let live = allocator::numbers()[0];
        assert!(live >= 1 << 20);
        drop(held);
        assert_eq!(allocator::big_live().len(), before);
    }
}
