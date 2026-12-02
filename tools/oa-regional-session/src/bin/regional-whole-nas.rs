#![forbid(unsafe_code)]
//! First whole-NAS recorded run (shell, B1/B3/B7): one recorded ADS-B clip through the real
//! regional runtime with the CONUS airspace of the scale test, the scope drawn and, on request,
//! the synthetic-terrain terrain warning sized to the composed allowance.
//!
//! `regional-whole-nas --clip FILE --out NEW_DIR [--from S] [--to S] [--warmup S] [--no-render]
//! [--msaw] [--view conus|chicago] [--snap S,S,...]` streams the clip through the importer's own
//! normalizer (`stream_normalized_events`, no importer evidence files and no SFDPS stream), one
//! receipt cutoff per second, and prints the measurement table of `regional-scale-load`.
//! Seconds count from the first cutoff of the clip. Frames are written as PPM under `--out`.
//! Wall-clock time and memory are printed, never hashed (RULESET B6). Build and run in release.

use oa_regional_session::msaw_bridge::{
    regional_msaw_open_allowance, regional_msaw_synthetic_for_allowance,
};
use oa_regional_session::recordings_reader::RecordingSource;
use oa_regional_session::recordings_stream::{stream_normalized_events, StreamInput};
use oa_regional_session::runtime::{
    regional_attach_msaw, regional_frame_spec, regional_new_with_profile, regional_pixels,
    regional_step, RegionalRuntime,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant};
use oa_regional_session::scale_run::{
    counters_of, load_average, peak_rss_kib, percentile, profile_for, report, thread_times_ns,
    FrameSample, RunConfig, RunResult,
};
use oa_regional_session::session::ReceiptBatch;
use oa_regional_session::surveillance::SurveillanceConfig;
use oa_regional_session::NormalizedEvent;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

const SECOND_NS: i64 = 1_000_000_000;
const USAGE: &str = "usage: regional-whole-nas --clip FILE --out NEW_DIR [--from S] [--to S] [--warmup S] [--no-render] [--msaw] [--view conus|chicago] [--snap S,S,...]";
/// Returned by the visitor to end the stream at `--to`; not a failure.
const STOP: &str = "whole-nas: end of the requested window";
/// The centre code the scale test gives its runtime; the clip's events are normalized under it.
const CENTRE: [u8; 4] = *b"ZAU1";

struct Args {
    clip: PathBuf,
    out: PathBuf,
    from_s: i64,
    to_s: Option<i64>,
    warmup_s: u32,
    render: bool,
    msaw: bool,
    chicago: bool,
    snaps: Vec<i64>,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut clip = None;
    let mut out = None;
    let mut parsed = Args {
        clip: PathBuf::new(),
        out: PathBuf::new(),
        from_s: 0,
        to_s: None,
        warmup_s: 300,
        render: true,
        msaw: false,
        chicago: false,
        snaps: Vec::new(),
    };
    let number = |value: Option<String>| -> Result<i64, String> {
        value
            .ok_or_else(|| USAGE.to_string())?
            .parse()
            .map_err(|_| USAGE.to_string())
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--clip" => clip = args.next().map(PathBuf::from),
            "--out" => out = args.next().map(PathBuf::from),
            "--from" => parsed.from_s = number(args.next())?,
            "--to" => parsed.to_s = Some(number(args.next())?),
            "--warmup" => {
                parsed.warmup_s = u32::try_from(number(args.next())?).map_err(|_| USAGE)?;
            }
            "--no-render" => parsed.render = false,
            "--msaw" => parsed.msaw = true,
            "--view" => match args.next().as_deref() {
                Some("conus") => parsed.chicago = false,
                Some("chicago") => parsed.chicago = true,
                _ => return Err(USAGE.to_string()),
            },
            "--snap" => {
                for part in args.next().ok_or_else(|| USAGE.to_string())?.split(',') {
                    parsed
                        .snaps
                        .push(part.parse().map_err(|_| USAGE.to_string())?);
                }
            }
            _ => return Err(USAGE.to_string()),
        }
    }
    parsed.clip = clip.ok_or_else(|| USAGE.to_string())?;
    parsed.out = out.ok_or_else(|| USAGE.to_string())?;
    Ok(parsed)
}

/// The scale test's CONUS view, or a 150 NM view of the Chicago terminal area.
fn view(chicago: bool) -> SurveillanceConfig {
    if chicago {
        SurveillanceConfig {
            centre_lat_e7: 419_786_000,
            centre_lon_e7: -879_048_000,
            range_nm: 150.0,
        }
    } else {
        SurveillanceConfig {
            centre_lat_e7: 390_000_000,
            centre_lon_e7: -960_000_000,
            range_nm: 1_600.0,
        }
    }
}

fn write_ppm(path: &Path, runtime: &RegionalRuntime) -> Result<(), String> {
    let pixels = regional_pixels(runtime)?;
    let spec = regional_frame_spec(runtime)?;
    let mut ppm = Vec::new();
    oa_display::ppm::write_ppm(&mut ppm, &spec, pixels).map_err(|e| format!("PPM: {e}"))?;
    oa_sealed::refuse(path).map_err(|e| format!("guarded output: {e}"))?;
    // A repeated busiest-frame snapshot replaces the earlier one.
    let _ = fs::remove_file(path);
    // seal-allow: create-new frame output after guard refusal; it is never used as input.
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    oa_sealed::Sealed::production()
        .verify_open(path, &file)
        .map_err(|e| e.to_string())?;
    file.write_all(&ppm)
        .and_then(|()| file.sync_all())
        .map_err(|e| e.to_string())
}

/// What the run accumulates beside the per-frame samples.
#[derive(Default)]
struct Totals {
    frames: Vec<FrameSample>,
    previous_rows: u64,
    first_receipt_ns: Option<i64>,
    last_receipt_ns: i64,
    stepped: i64,
    peak_tracks: u32,
    peak_tracks_second: i64,
    busiest_displayed: u32,
    ca_open_peak: u64,
    ca_closed_total: u64,
    msaw_open_peak: u64,
    msaw_closed_total: u64,
    msaw_degraded_frames: u64,
    msaw_frames: u64,
    empty_ticks: u64,
    events_total: u64,
    step_ns_total: u64,
    warnings: BTreeMap<String, u64>,
    last_warning: String,
    snap_done: Vec<i64>,
}

struct Session<'a> {
    args: &'a Args,
    runtime: RegionalRuntime,
    totals: Totals,
    pending: Vec<NormalizedEvent>,
    pending_receipt_ns: i64,
    started: Instant,
}

impl Session<'_> {
    fn second_of(&self, receipt_ns: i64) -> i64 {
        let first = self.totals.first_receipt_ns.unwrap_or(receipt_ns);
        (receipt_ns - first) / SECOND_NS
    }

    /// One receipt cutoff through the runtime, measured. `Err(STOP)` past `--to`.
    fn step(&mut self, receipt_ns: i64, events: Vec<NormalizedEvent>) -> Result<(), String> {
        if self.totals.first_receipt_ns.is_none() {
            self.totals.first_receipt_ns = Some(receipt_ns);
        }
        let second = self.second_of(receipt_ns);
        if self.args.to_s.is_some_and(|to| second >= to) {
            return Err(STOP.to_string());
        }
        if second < self.args.from_s {
            return Ok(());
        }
        let count = u32::try_from(events.len()).unwrap_or(u32::MAX);
        if events.is_empty() {
            self.totals.empty_ticks += 1;
        }
        let batch = ReceiptBatch {
            receipt_ns,
            source_clock_regressions: 0,
            events,
        };
        let (cpu_before, wait_before) = thread_times_ns();
        let before = Instant::now();
        let frame = regional_step(&mut self.runtime, &batch)?;
        let step_ns = u64::try_from(before.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let (cpu_after, wait_after) = thread_times_ns();
        let s = &frame.surveillance;
        let tracks = u32::try_from(s.tracks.len()).unwrap_or(u32::MAX);
        let t = &mut self.totals;
        t.stepped += 1;
        t.last_receipt_ns = receipt_ns;
        t.events_total += u64::from(count);
        t.step_ns_total = t.step_ns_total.saturating_add(step_ns);
        t.ca_open_peak = t.ca_open_peak.max(s.ca_open.len() as u64);
        t.ca_closed_total += s.ca_closed.len() as u64;
        if let Some(m) = &s.msaw {
            t.msaw_frames += 1;
            t.msaw_open_peak = t.msaw_open_peak.max(m.open.len() as u64);
            t.msaw_closed_total += m.closed.len() as u64;
            if m.report != oa_safety::net::NetReport::Running {
                t.msaw_degraded_frames += 1;
            }
        }
        for text in &s.warnings {
            let key = text.chars().take(160).collect::<String>();
            if t.warnings.len() < 24 || t.warnings.contains_key(&key) {
                *t.warnings.entry(key).or_insert(0) += 1;
            }
        }
        if let Some(text) = s.warnings.first() {
            t.last_warning.clone_from(text);
        }
        let sample = FrameSample {
            second: u32::try_from(second - self.args.from_s).unwrap_or(u32::MAX),
            events: count,
            step_ns,
            cpu_ns: cpu_after.saturating_sub(cpu_before),
            wait_ns: wait_after.saturating_sub(wait_before),
            ca_reference_ns: 0,
            peak_rss_kib: peak_rss_kib(),
            tracks,
            tentative: s.tentative_tracks,
            displayed: s.displayed,
            counters: counters_of(&frame, &mut t.previous_rows),
        };
        let busiest = tracks > t.peak_tracks;
        if busiest {
            t.peak_tracks = tracks;
            t.peak_tracks_second = second;
            t.busiest_displayed = s.displayed;
        }
        let progress = sample.second % 10 == 0;
        if progress {
            eprintln!(
                "second {} wall {:.0} s runtime {:.0} s tracks {} events {} step {:.0} ms rss {} MiB ca_open {}",
                second,
                self.started.elapsed().as_secs_f64(),
                t.step_ns_total as f64 / 1.0e9,
                sample.tracks,
                count,
                step_ns as f64 / 1.0e6,
                sample.peak_rss_kib / 1024,
                sample.counters.ca_open
            );
        }
        t.frames.push(sample);
        if self.args.render {
            let past_warmup = second - self.args.from_s >= i64::from(self.args.warmup_s);
            if busiest && past_warmup {
                write_ppm(&self.args.out.join("busiest.ppm"), &self.runtime)?;
            }
            if self.args.snaps.contains(&second) && !self.totals.snap_done.contains(&second) {
                self.totals.snap_done.push(second);
                write_ppm(
                    &self.args.out.join(format!("second-{second:04}.ppm")),
                    &self.runtime,
                )?;
            }
        }
        Ok(())
    }

    /// Closes the pending receipt group and ticks every empty second before `next_ns`.
    fn flush(&mut self, next_ns: Option<i64>) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let events = std::mem::take(&mut self.pending);
        let receipt_ns = self.pending_receipt_ns;
        self.step(receipt_ns, events)?;
        if let Some(next) = next_ns {
            let mut tick = receipt_ns + SECOND_NS;
            while tick < next {
                self.step(tick, Vec::new())?;
                tick += SECOND_NS;
            }
        }
        Ok(())
    }

    fn visit(&mut self, event: NormalizedEvent) -> Result<(), String> {
        if event.receipt_ns % SECOND_NS != 0 {
            return Err("recorded receipt is not on a one-second cutoff".into());
        }
        if !self.pending.is_empty() && event.receipt_ns != self.pending_receipt_ns {
            if event.receipt_ns < self.pending_receipt_ns {
                return Err("recorded cutoffs are not in order".into());
            }
            self.flush(Some(event.receipt_ns))?;
        }
        self.pending_receipt_ns = event.receipt_ns;
        self.pending.push(event);
        Ok(())
    }
}

fn four(values: &mut [u64]) -> String {
    let min = values.iter().copied().min().unwrap_or(0);
    let max = values.iter().copied().max().unwrap_or(0);
    format!(
        "min {min}  p50 {}  p99 {}  max {max}",
        percentile(values, 50),
        percentile(values, 99)
    )
}

fn run(args: &Args) -> Result<(), String> {
    let load_start = load_average();
    let started = Instant::now();
    let profile = profile_for(args.render);
    let model = oa_regional_session::cli::synthetic_model()?;
    let snapshot = oa_airspace::core::snapshot::encode(&model)
        .map_err(|error| format!("snapshot encode: {error:?}"))?;
    let mut runtime = regional_new_with_profile(
        model,
        oa_sha256::sha256(&snapshot),
        CENTRE,
        view(args.chicago),
        profile,
    )?;
    let surveillance = profile.surveillance;
    if args.msaw {
        let allowance =
            regional_msaw_open_allowance(surveillance.max_tracks, surveillance.render_scope);
        let service = regional_msaw_synthetic_for_allowance(
            surveillance.max_tracks,
            allowance,
            surveillance.max_frames,
        )?;
        regional_attach_msaw(&mut runtime, service)?;
        println!("terrain warning: synthetic terrain, open-alert table {allowance}");
    }
    fs::create_dir_all(&args.out).map_err(|e| e.to_string())?;
    let setup_s = started.elapsed().as_secs_f64();
    let mut session = Session {
        args,
        runtime,
        totals: Totals::default(),
        pending: Vec::new(),
        pending_receipt_ns: 0,
        started,
    };
    let inputs = [StreamInput {
        source: RecordingSource::Adsb,
        path: args.clip.clone(),
    }];
    let outcome = stream_normalized_events(&inputs, None, CENTRE, |event, _provenance| {
        session.visit(event)
    });
    let summary = match outcome {
        Ok(summary) => Some(summary),
        Err(text) if text.contains(STOP) => None,
        Err(text) => return Err(text),
    };
    if summary.is_some() {
        match session.flush(None) {
            Ok(()) => {}
            Err(text) if text.contains(STOP) => {}
            Err(text) => return Err(text),
        }
    }
    let wall_s = session.started.elapsed().as_secs_f64();
    let t = session.totals;
    let window_s = t.stepped.max(1);
    println!(
        "== whole-NAS recorded run: {} cutoffs stepped ({} empty), {} reports, view {}, {} ==",
        t.stepped,
        t.empty_ticks,
        t.events_total,
        if args.chicago { "chicago" } else { "conus" },
        if args.render {
            "scope drawn"
        } else {
            "analysis only"
        }
    );
    let result = RunResult {
        config: RunConfig {
            load: LoadSpec {
                seed: 0,
                aircraft: 0,
                variant: LoadVariant::Conus,
            },
            seconds: u32::try_from(t.stepped).unwrap_or(u32::MAX),
            warmup_s: args.warmup_s,
            render: args.render,
            msaw: args.msaw,
            ca_reference: false,
        },
        profile_tracks: surveillance.max_tracks,
        frames: t.frames.clone(),
        wall_s,
        setup_s,
        load_start,
        load_end: load_average(),
        last_warning: t.last_warning.clone(),
    };
    // The first line of the table names the synthetic load; this run names its own above.
    println!("(table below: frames after the first {} s)", args.warmup_s);
    for line in report(&result).lines().skip(1) {
        println!("{line}");
    }
    let mut all_ms: Vec<u64> = t.frames.iter().map(|f| f.step_ns / 1000).collect();
    println!("whole window frame compute us: {}", four(&mut all_ms));
    let mut events: Vec<u64> = t.frames.iter().map(|f| u64::from(f.events)).collect();
    println!("whole window reports per frame: {}", four(&mut events));
    let mut tracks: Vec<u64> = t.frames.iter().map(|f| u64::from(f.tracks)).collect();
    println!("whole window live tracks: {}", four(&mut tracks));
    println!(
        "peak live tracks {} (second {}, displayed {})",
        t.peak_tracks, t.peak_tracks_second, t.busiest_displayed
    );
    println!(
        "CA: peak open {}  closed episodes {}  open at end {}",
        t.ca_open_peak,
        t.ca_closed_total,
        t.frames.last().map_or(0, |f| f.counters.ca_open)
    );
    if args.msaw {
        println!(
            "MSAW: frames {}  degraded frames {}  peak open {}  closed episodes {}",
            t.msaw_frames, t.msaw_degraded_frames, t.msaw_open_peak, t.msaw_closed_total
        );
    }
    // Frames (and the first and last of them) in which a loss counter was not zero.
    let losses: [(&str, fn(&FrameSample) -> u64); 8] = [
        ("CA work_short", |f| f.counters.ca_work_short),
        ("CA tracks_unscanned", |f| f.counters.ca_tracks_unscanned),
        ("CA input_short", |f| f.counters.ca_input_short),
        ("CA candidates_dropped", |f| {
            f.counters.ca_candidates_dropped
        }),
        ("tracks_not_shown", |f| f.counters.tracks_not_shown),
        ("MSAW open_table_refused", |f| {
            f.counters.msaw_open_table_refused
        }),
        ("tracker capacity_refused", |f| {
            f.counters.tracker_capacity_refused
        }),
        ("display refused", |f| f.counters.display_refused),
    ];
    for (label, pick) in losses {
        let hit: Vec<u32> = t
            .frames
            .iter()
            .filter(|f| pick(f) != 0)
            .map(|f| f.second)
            .collect();
        println!(
            "loss counter {label}: nonzero in {} frames (first second {:?}, last {:?})",
            hit.len(),
            hit.first(),
            hit.last()
        );
    }
    let csv = {
        let mut text = String::from(
            "second,reports,tracks,tentative,step_ms,ca_open,ca_grid_work,ca_work_short\n",
        );
        for f in &t.frames {
            text.push_str(&format!(
                "{},{},{},{},{:.1},{},{},{}\n",
                f.second,
                f.events,
                f.tracks,
                f.tentative,
                f.step_ns as f64 / 1.0e6,
                f.counters.ca_open,
                f.counters.ca_grid_work,
                f.counters.ca_work_short
            ));
        }
        text
    };
    let csv_path = args.out.join("frames.csv");
    oa_sealed::refuse(&csv_path).map_err(|e| format!("guarded output: {e}"))?;
    let _ = fs::remove_file(&csv_path);
    fs::write(&csv_path, csv).map_err(|e| e.to_string())?; // seal-allow: aggregate per-second counts, never input
    for (text, frames) in &t.warnings {
        println!("warning in {frames} frames: {text}");
    }
    println!(
        "stepped runtime time {:.1} s of {:.1} s wall for {} s of traffic: real-time factor {:.2} wall/traffic ({:.2} runtime-only)",
        t.step_ns_total as f64 / 1.0e9,
        wall_s,
        window_s,
        wall_s / window_s as f64,
        t.step_ns_total as f64 / 1.0e9 / window_s as f64
    );
    println!("process peak RSS MiB {}", peak_rss_kib() / 1024);
    if let Some(summary) = summary {
        println!(
            "normalizer: events {} quarantine_rows {} manual_handling {} unprocessed_frames {}",
            summary.normalized_events,
            summary.quarantine_rows,
            summary.manual_handling_required,
            summary.unprocessed_frames
        );
        for counts in summary
            .source_counts
            .iter()
            .filter(|c| c.message_frames > 0)
        {
            println!("normalizer ADS-B counts: {counts:#?}");
        }
    } else {
        println!("normalizer: stream ended early at --to");
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("run failed: {message}");
            ExitCode::from(1)
        }
    }
}
