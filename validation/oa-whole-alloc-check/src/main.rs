//! Allocation check of the whole regional session after its start line (RULESET C1, C3, C5;
//! OA-REG-081). Shell.
//!
//! `oa-whole-alloc-check (--synthetic N | --clip FILE) [--warmup S] [--seconds S] [--no-render]
//! [--no-msaw] [--route-texts K]` builds the runtime, runs `--warmup` seconds uncounted, then counts every global
//! allocator call and free of the rest of the run, by call site. The synthetic load counts the
//! session's row parser and `regional_step` of each second, with `K` filed-route texts in each
//! second (default 0; the CI run adds none; 1 is the route-text fraction, kept in the batch's own store, which the harness
//! reuses from second to second); the clip counts the importer's
//! normalizer, the second batcher and `regional_step`. The load's own line generation and the
//! drop of the frame's text are outside the clip's window only where they are the harness's;
//! everything else the process does after the start line is in it. The output is one JSON line
//! and one `site` line per distinct stack, with the stack's return addresses as offsets into the
//! executable, for `tools/alloc_sites.py` to resolve with `addr2line`.
//!
//! A positive control runs first: a known allocation made while armed must be counted at a site.
//! Without it the run fails (`FAIL_CONTROL`), so a missing hook can never read as zero.
mod allocator;

use oa_regional_measure::scale_clip::{Ticker, STOP};
use oa_regional_session::recordings_reader::RecordingSource;
use oa_regional_session::recordings_stream::{stream_normalized_events, StreamInput};
use oa_regional_session::runtime::{regional_reclaim, regional_step};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use oa_regional_session::session::ReceiptBatch;
use oa_regional_session::{parse_event_line_into, NormalizedEvent, RouteTexts};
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
    /// Filed-route text rows added to each second of the synthetic load.
    route_texts: u32,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        synthetic: None,
        clip: None,
        warmup: 40,
        seconds: 60,
        render: true,
        msaw: true,
        route_texts: 0,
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
            "--route-texts" => {
                out.route_texts = value("--route-texts")?
                    .parse()
                    .map_err(|_| "--route-texts K")?
            }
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
}

/// Folds one frame's hash into the run's, without allocating.
fn fold(digest: &mut [u8; 32], frame_sha256: &[u8; 32]) {
    let mut both = [0u8; 64];
    let (head, tail) = both.split_at_mut(32);
    head.copy_from_slice(digest);
    tail.copy_from_slice(frame_sha256);
    *digest = oa_sha256::sha256(&both);
}

/// The `k`th filed-route row of second `second`: a Route-source row for one of four flights in
/// turn, whose text names two fixes, on the second (source half a second before receipt).
fn route_text_row(second: u32, k: u32) -> String {
    let flight = (u64::from(second) + u64::from(k)) % 4 + 1;
    let receipt = i64::from(second) * SECOND_NS;
    format!(
        "v1\t{receipt}\t{}\t{}\tROUTE\t{:032X}\t{:06X}\tZAU1\tFILED_ROUTE\tPLAN{:08}\t-\tFIX:FIXA:K1:1:- FIX:FIXB:K1:1:-\t-",
        receipt - SECOND_NS / 2,
        u64::from(second) * 1_000 + u64::from(k) + 1,
        flight,
        0xAB_0000 + flight,
        flight,
    )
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
    };
    allocator::reset();
    // The batch's route texts, one store for the whole run: cleared each second, so it keeps the
    // capacity its largest second needed.
    let mut texts = RouteTexts::new();
    for second in 1..=args.warmup + args.seconds {
        let mut lines = load.lines(second);
        // The route-text fraction: filed-route rows of the Route source, each a text of the
        // synthetic model's fixes, for a few flights in turn (so the route store stays within its
        // bound); the receipt and source times are on the second.
        for k in 0..args.route_texts {
            lines.push(route_text_row(second, k));
        }
        let measured = second > args.warmup;
        if measured {
            allocator::arm();
        }
        let before = allocator::counts();
        // One allocation for the second's events, sized to its rows: a collect over a fallible
        // iterator has no size hint, so it grew the vector from a capacity of 1 once an event
        // passed 1,024 bytes (the filed-route text made it 1,168), twice as many reallocations and
        // two and a half times the bytes of one allocation.
        texts.clear();
        let events = lines
            .iter()
            .try_fold(Vec::with_capacity(lines.len()), |mut events, line| {
                events.push(
                    parse_event_line_into(line, &mut texts)
                        .map_err(|e| format!("row refused: {e:?}"))?,
                );
                Ok::<_, String>(events)
            });
        let result = events.and_then(|events| {
            let batch = ReceiptBatch {
                receipt_ns: i64::from(second) * SECOND_NS,
                source_clock_regressions: 0,
                events,
                route_text: std::mem::take(&mut texts),
            };
            let stepped = regional_step(&mut runtime, &batch);
            // The store goes back to the harness with its capacity, whatever the step did.
            texts = batch.route_text;
            let frame = stepped?;
            fold(&mut run.digest, &frame.surveillance.frame_sha256);
            // The frame's rows go back to the runtime, as the session's own reader does.
            regional_reclaim(&mut runtime, frame);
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
    let mut step = |receipt_ns: i64,
                    events: Vec<NormalizedEvent>,
                    route_text: RouteTexts|
     -> Result<(), String> {
        let second = {
            let origin = *first.get_or_insert(receipt_ns);
            u32::try_from((receipt_ns - origin) / SECOND_NS).unwrap_or(u32::MAX)
        };
        if second >= end {
            return Err(STOP.to_string());
        }
        index = second;
        let batch = ReceiptBatch {
            route_text,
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
    let fed = stream_normalized_events(&inputs, None, CENTRE, |event, _, texts| {
        ticker.push_with_text(event, texts, &mut step)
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
        "{{\"status\":\"{status}\",\"mode\":\"{}\",\"seconds\":{},\"warmup\":{},\"allocs\":{},\"reallocs\":{},\"frees\":{},\"bytes\":{},\"sites\":{},\"lost_sites\":{},\"allocs_per_second_min\":{amin},\"allocs_per_second_max\":{amax},\"frees_per_second_min\":{fmin},\"frees_per_second_max\":{fmax},\"digest\":\"{digest}\",\"exe_base\":\"{base:#x}\"}}",
        if args.synthetic.is_some() { "synthetic" } else { "clip" },
        run.per_second.len(),
        args.warmup,
        window.allocs,
        window.reallocs,
        window.frees,
        window.bytes,
        window.sites.len(),
        window.lost_sites,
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
