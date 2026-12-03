//! What the input log costs a session at scale, on synthetic traffic only: bytes logged per second
//! of traffic and the time the log adds to a frame (append, flush, fsync and the evidence line),
//! at 1,000 and 10,000 aircraft. The measurement runs in release mode (the lane workflow with
//! `release` and the filter `input_log_cost`) and writes its lines to stderr, which the test
//! harness does not capture; a debug run only checks the measurement itself at a small size.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input_log::{Durable, LogInput, SessionLog};
use crate::input_log_file::FileLog;
use crate::runtime::{regional_adaptation_sha256, regional_step};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use std::io::Write;
use std::time::Instant;

/// The release measurements time the machine; one at a time, so they do not time each other.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The result for one load.
struct Cost {
    aircraft: usize,
    frames: usize,
    log_bytes_per_second: f64,
    evidence_bytes_per_second: f64,
    free_ms: (f64, f64),
    logged_ms: (f64, f64),
    added_ms: (f64, f64),
    /// The worst frames by added time, with what else happened in them (empty at small sizes).
    worst: String,
}

/// This thread's page faults and involuntary context switches, from /proc (no dependency).
#[derive(Clone, Copy, Default)]
struct Os {
    minor: u64,
    major: u64,
    involuntary: u64,
}

impl Os {
    fn read() -> Self {
        let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap_or_default();
        // After the command name in parentheses: state is field 3, minflt 10, majflt 12.
        let rest: Vec<&str> = stat
            .rsplit_once(')')
            .map_or("", |p| p.1)
            .split_whitespace()
            .collect();
        let field = |n: usize| rest.get(n - 3).and_then(|v| v.parse().ok()).unwrap_or(0);
        let status = std::fs::read_to_string("/proc/thread-self/status").unwrap_or_default();
        let involuntary = status
            .lines()
            .find_map(|l| l.strip_prefix("nonvoluntary_ctxt_switches:"))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        Self {
            minor: field(10),
            major: field(12),
            involuntary,
        }
    }

    fn since(self, before: Self) -> Self {
        Self {
            minor: self.minor - before.minor,
            major: self.major - before.major,
            involuntary: self.involuntary - before.involuntary,
        }
    }
}

/// One measured frame: both passes, the OS counters of each, and the log's stages repeated on a
/// shadow file for the same frame (encode, record hash, write, fsync, state digest, evidence).
struct Frame {
    index: usize,
    bare_ms: f64,
    logged_ms: f64,
    bare_os: Os,
    logged_os: Os,
    stages_ms: [f64; 6],
}

fn percentiles(mut values: Vec<f64>) -> (f64, f64) {
    values.sort_by(f64::total_cmp);
    let at = |q: f64| values[(((values.len() - 1) as f64) * q).round() as usize];
    (at(0.5), at(0.99))
}

fn measure(aircraft: usize, warmup: u32, frames: u32) -> Cost {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft,
        variant: LoadVariant::Conus,
    });
    let view = centre_for(LoadVariant::Conus);
    let batches: Vec<_> = (1..=warmup + frames)
        .map(|second| load.batch(second).unwrap())
        .collect();
    // One runtime without the log and one with it, stepped on the same batch one after the other,
    // in alternating order, so a slow stretch of the machine falls on both.
    let mut bare = new_runtime(view, profile_for(true), false).unwrap();
    let dir = std::env::temp_dir().join(format!("oa-log-cost-{}-{aircraft}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cost.oalog");
    let mut runtime = new_runtime(view, profile_for(true), false).unwrap();
    let mut log = FileLog::create(&path, regional_adaptation_sha256(&runtime)).unwrap();
    let (mut free, mut logged) = (Vec::new(), Vec::new());
    let mut shadow = std::fs::File::create(dir.join("shadow")).unwrap();
    let mut shadow_evidence =
        std::io::BufWriter::new(std::fs::File::create(dir.join("shadow.ev")).unwrap());
    let mut frames_seen: Vec<Frame> = Vec::new();
    for (index, batch) in batches.iter().enumerate() {
        let input = LogInput::Step {
            batch: batch.clone(),
            stamp: crate::commands::read_stamp(),
        };
        let (mut bare_ms, mut logged_ms) = (0.0, 0.0);
        let (mut bare_os, mut logged_os) = (Os::default(), Os::default());
        let mut applied = None;
        for pass in 0..2 {
            let os_before = Os::read();
            let before = Instant::now();
            if (pass == 0) == (index % 2 == 0) {
                regional_step(&mut bare, batch).unwrap();
                bare_ms = before.elapsed().as_secs_f64() * 1000.0;
                bare_os = Os::read().since(os_before);
            } else {
                applied = Some(log.apply(&mut runtime, &input));
                logged_ms = before.elapsed().as_secs_f64() * 1000.0;
                logged_os = Os::read().since(os_before);
            }
        }
        if index >= warmup as usize {
            free.push(bare_ms);
            logged.push(logged_ms);
            let mut stages_ms = [0.0; 6];
            if let Some(Some(frame)) = applied.as_mut().map(|a| a.frame.as_deref_mut()) {
                let mut lap = |slot: usize, work: &mut dyn FnMut()| {
                    let t = Instant::now();
                    work();
                    stages_ms[slot] = t.elapsed().as_secs_f64() * 1000.0;
                };
                let mut record = Vec::new();
                lap(0, &mut || {
                    record = crate::input_log::encode_input(&input).unwrap().1
                });
                record.extend_from_slice(&[0; 32]);
                let mut digest = [0; 32];
                lap(1, &mut || digest = oa_sha256::sha256(&record));
                record.extend_from_slice(&digest);
                lap(2, &mut || {
                    shadow.write_all(&record).unwrap();
                    shadow.flush().unwrap();
                });
                lap(3, &mut || shadow.sync_data().unwrap());
                lap(4, &mut || {
                    let _ = crate::input_log_state::state_digest(&mut *frame);
                });
                let line = applied
                    .as_ref()
                    .map(|a| a.evidence.line())
                    .unwrap_or_default();
                lap(5, &mut || {
                    writeln!(shadow_evidence, "{index}\t{line}").unwrap()
                });
            }
            frames_seen.push(Frame {
                index,
                bare_ms,
                logged_ms,
                bare_os,
                logged_os,
                stages_ms,
            });
        }
    }
    drop(bare);
    let summary = log.finish();
    assert!(summary.stop.is_none(), "{}", summary.line());
    let seconds = f64::from(warmup + frames);
    let size = |path: &std::path::Path| std::fs::metadata(path).unwrap().len() as f64;
    let log_bytes = size(&path);
    let evidence_bytes = size(&crate::input_log_file::evidence_path(&path));
    let added: Vec<f64> = logged.iter().zip(&free).map(|(l, f)| l - f).collect();
    let _ = std::fs::remove_dir_all(&dir);
    Cost {
        aircraft,
        frames: frames as usize,
        log_bytes_per_second: log_bytes / seconds,
        evidence_bytes_per_second: evidence_bytes / seconds,
        free_ms: percentiles(free),
        logged_ms: percentiles(logged),
        added_ms: percentiles(added),
        worst: if aircraft >= 10_000 {
            worst_frames(&frames_seen)
        } else {
            String::new()
        },
    }
}

/// The 20 frames that cost most, each with its counters, and how the frames that cost more than
/// 20 ms split by what else was true of them.
fn worst_frames(frames: &[Frame]) -> String {
    let added = |f: &Frame| f.logged_ms - f.bare_ms;
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let bare_median = median(frames.iter().map(|f| f.bare_ms).collect());
    let minor_median = median(frames.iter().map(|f| f.logged_os.minor as f64).collect());
    let mut order: Vec<&Frame> = frames.iter().collect();
    order.sort_by(|a, b| added(b).total_cmp(&added(a)));
    let mut out = format!(
        "  worst frames by added ms (bare median {bare_median:.1} ms, logged-pass minor faults median {minor_median:.0}); stages = encode, record sha, write, fsync, state digest, evidence line (shadow, same frame)\n"
    );
    for f in order.iter().take(20) {
        out.push_str(&format!(
            "    frame {:>3} added {:>7.2} logged {:>7.2} bare {:>7.2} | logged pass: minflt {:>5} majflt {} invol {} | bare pass: minflt {:>5} majflt {} invol {} | stages {:.2?}\n",
            f.index, added(f), f.logged_ms, f.bare_ms, f.logged_os.minor, f.logged_os.major,
            f.logged_os.involuntary, f.bare_os.minor, f.bare_os.major, f.bare_os.involuntary,
            f.stages_ms
        ));
    }
    let slow: Vec<&Frame> = frames.iter().filter(|f| added(f) > 20.0).collect();
    let count = |test: &dyn Fn(&Frame) -> bool| slow.iter().filter(|f| test(f)).count();
    out.push_str(&format!(
        "  frames over 20 ms added: {} of {}; of them: bare pass over 1.3x its median {}, logged pass invol switches > 0 {}, bare pass invol > 0 {}, logged pass major faults > 0 {}, logged pass minor faults over 2x median {}, shadow fsync over 5 ms {}, shadow state digest over 2x its median {}, logged over bare by > 20 ms with logged pass invol = 0 and bare pass invol = 0 {}\n",
        slow.len(),
        frames.len(),
        count(&|f| f.bare_ms > 1.3 * bare_median),
        count(&|f| f.logged_os.involuntary > 0),
        count(&|f| f.bare_os.involuntary > 0),
        count(&|f| f.logged_os.major > 0),
        count(&|f| f.logged_os.minor as f64 > 2.0 * minor_median),
        count(&|f| f.stages_ms[3] > 5.0),
        count(&|f| f.stages_ms[4] > 2.0 * median(frames.iter().map(|g| g.stages_ms[4]).collect())),
        count(&|f| f.logged_os.involuntary == 0 && f.bare_os.involuntary == 0),
    ));
    let total_invol: u64 = frames
        .iter()
        .map(|f| f.logged_os.involuntary + f.bare_os.involuntary)
        .sum();
    out.push_str(&format!(
        "  involuntary switches over all measured frames: {total_invol}\n"
    ));
    out
}

fn report(cost: &Cost) -> String {
    format!(
        "input log cost, synthetic, {} aircraft, {} measured frames: log {:.0} bytes/s ({:.2} MiB/s, {:.1} GiB/hour), evidence {:.0} bytes/s; frame p50/p99 {:.1}/{:.1} ms without the log, {:.1}/{:.1} ms with it; added p50/p99 {:.2}/{:.2} ms",
        cost.aircraft,
        cost.frames,
        cost.log_bytes_per_second,
        cost.log_bytes_per_second / 1_048_576.0,
        cost.log_bytes_per_second * 3600.0 / 1_073_741_824.0,
        cost.evidence_bytes_per_second,
        cost.free_ms.0,
        cost.free_ms.1,
        cost.logged_ms.0,
        cost.logged_ms.1,
        cost.added_ms.0,
        cost.added_ms.1,
    )
}

// REQ: OA-REG-078
#[test]
fn input_log_cost_is_measured_at_a_small_size() {
    let cost = measure(60, 3, 6);
    assert!(cost.log_bytes_per_second > 0.0);
    assert!(report(&cost).contains("60 aircraft"));
}

// A measurement: the lane workflow with `release`, `ignored` and the filter `input_log_cost`.
// REQ: OA-REG-078
#[test]
#[ignore = "a release measurement at 10,000 aircraft, minutes long, run on request"]
fn input_log_cost_at_one_thousand_and_ten_thousand_aircraft() {
    let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for aircraft in [1_000, 10_000] {
        let mut added = Vec::new();
        for repeat in 1..=3 {
            let cost = measure(aircraft, 12, 60);
            added.push(cost.added_ms);
            let _ = writeln!(
                std::io::stderr(),
                "repeat {repeat}: {}\n{}",
                report(&cost),
                cost.worst
            );
        }
        let p50s: Vec<f64> = added.iter().map(|a| a.0).collect();
        let p99s: Vec<f64> = added.iter().map(|a| a.1).collect();
        let range = |v: &[f64]| {
            let low = v.iter().copied().fold(f64::INFINITY, f64::min);
            let high = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            format!("{low:.2}..{high:.2}")
        };
        let _ = writeln!(
            std::io::stderr(),
            "input log added over 3 interleaved repeats, {aircraft} aircraft: p50 {} ms, p99 {} ms",
            range(&p50s),
            range(&p99s)
        );
    }
}

/// Mean, p50 and p99 of one stage, in milliseconds.
struct Stage {
    name: &'static str,
    ms: Vec<f64>,
}

impl Stage {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            ms: Vec::new(),
        }
    }

    fn time<T>(&mut self, work: impl FnOnce() -> T) -> T {
        let before = Instant::now();
        let out = work();
        self.ms.push(before.elapsed().as_secs_f64() * 1000.0);
        out
    }

    fn mean(&self) -> f64 {
        self.ms.iter().sum::<f64>() / self.ms.len().max(1) as f64
    }

    fn line(&self) -> String {
        let (p50, p99) = percentiles(self.ms.clone());
        format!(
            "  {:<28} p50 {:>8.3}  p99 {:>8.3}  mean {:>8.3} ms",
            self.name,
            p50,
            p99,
            self.mean()
        )
    }
}

/// Times every stage of the log's work on one frame's input, per frame, on a real file log. The
/// stages repeat the log's own steps on a shadow file with the same bytes (the log's steps are
/// private to one call), after the real call has run, so the sum is compared with the real added
/// time and the gap is stated.
fn stage_table(aircraft: usize, warmup: u32, frames: u32) -> String {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft,
        variant: LoadVariant::Conus,
    });
    let view = centre_for(LoadVariant::Conus);
    let batches: Vec<_> = (1..=warmup + frames)
        .map(|s| load.batch(s).unwrap())
        .collect();
    let mut runtime = new_runtime(view, profile_for(true), false).unwrap();
    let mut free = Vec::new();
    for (index, batch) in batches.iter().enumerate() {
        let before = Instant::now();
        regional_step(&mut runtime, batch).unwrap();
        if index >= warmup as usize {
            free.push(before.elapsed().as_secs_f64() * 1000.0);
        }
    }
    drop(runtime);
    let dir = std::env::temp_dir().join(format!("oa-log-stage-{}-{aircraft}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut runtime = new_runtime(view, profile_for(true), false).unwrap();
    let mut log =
        FileLog::create(&dir.join("s.oalog"), regional_adaptation_sha256(&runtime)).unwrap();
    let mut shadow = std::fs::File::create(dir.join("shadow")).unwrap();
    let mut shadow_evidence =
        std::io::BufWriter::new(std::fs::File::create(dir.join("shadow.ev")).unwrap());
    let names = [
        "encode",
        "record sha256",
        "write+flush",
        "fsync",
        "pixel digest",
        "state format",
        "state sha256",
        "alerts digest",
        "evidence line write",
        "state canonical+text (now)",
        "pixel reuse (now)",
        "state Debug streamed (before)",
    ];
    let mut stages: Vec<Stage> = names.into_iter().map(Stage::new).collect();
    let mut old = Vec::new();
    let (mut open_alerts, mut breakdown) = (0, String::new());
    let mut list_sizes = Vec::new();
    let (mut total, mut added, mut debug_bytes, mut record_bytes, mut sum) =
        (Vec::new(), Vec::new(), 0, 0, Vec::new());
    for (index, batch) in batches.iter().enumerate() {
        let input = LogInput::Step {
            batch: batch.clone(),
            stamp: crate::commands::read_stamp(),
        };
        let before = Instant::now();
        let mut applied = log.apply(&mut runtime, &input);
        let whole = before.elapsed().as_secs_f64() * 1000.0;
        let Some(frame) = applied.frame.as_deref_mut() else {
            continue;
        };
        let at = |stage: &Stage| stage.ms.last().copied().unwrap_or(0.0);
        let (_, body) = stages[0].time(|| crate::input_log::encode_input(&input).unwrap());
        record_bytes = body.len();
        let mut record = body.clone();
        record.extend_from_slice(&[0; 32]);
        let digest = stages[1].time(|| oa_sha256::sha256(&record));
        record.extend_from_slice(&digest);
        stages[2].time(|| {
            shadow.write_all(&record).unwrap();
            shadow.flush().unwrap();
        });
        stages[3].time(|| shadow.sync_data().unwrap());
        stages[4].time(|| oa_sha256::sha256(crate::runtime::regional_pixels(&runtime).unwrap()));
        let text = stages[5].time(|| format!("{frame:?}"));
        debug_bytes = text.len();
        stages[6].time(|| oa_sha256::sha256(text.as_bytes()));
        stages[7]
            .time(|| oa_sha256::sha256(format!("{:?}", frame.surveillance.ca_open).as_bytes()));
        stages[8]
            .time(|| writeln!(shadow_evidence, "{index}\t{}", applied.evidence.line()).unwrap());
        stages[9].time(|| crate::input_log_state::state_digest(&mut *frame));
        stages[10].time(|| crate::input_log::pixel_digest(&runtime, frame));
        stages[11].time(|| crate::input_log_state::debug_sha256(frame));
        // The scope's own frame digest is the hash of the pixels after the whole cutoff, with
        // real open alerts at this scale.
        assert_eq!(
            oa_sha256::sha256(crate::runtime::regional_pixels(&runtime).unwrap()),
            frame.surveillance.frame_sha256
        );
        open_alerts = open_alerts.max(frame.surveillance.ca_open.len());
        if index + 1 == batches.len() {
            breakdown = debug_breakdown(frame);
            list_sizes = crate::input_log_state::list_bytes(frame);
        }
        if index >= warmup as usize {
            old.push(stages[..9].iter().map(at).sum::<f64>());
            total.push(whole);
            added.push(whole - free[index - warmup as usize]);
            sum.push(
                stages[..4]
                    .iter()
                    .chain(&stages[7..11])
                    .map(at)
                    .sum::<f64>(),
            );
        } else {
            for stage in &mut stages {
                stage.ms.pop();
            }
        }
    }
    let _ = log.finish();
    let _ = std::fs::remove_dir_all(&dir);
    let (added50, added99) = percentiles(added.clone());
    let (sum50, sum99) = percentiles(sum.clone());
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let mut out = format!(
        "input log stages, synthetic, {aircraft} aircraft, {} frames (ms per frame)\n",
        added.len()
    );
    for stage in &stages {
        out.push_str(&stage.line());
        out.push('\n');
    }
    out.push_str(&format!(
        "  sum, old path (format+hash, pixels hashed) mean {:>8.3} ms\n  sum of stages, path now      p50 {sum50:>8.3}  p99 {sum99:>8.3}  mean {:>8.3} ms\n  added by log (logged - free) p50 {added50:>8.3}  p99 {added99:>8.3}  mean {:>8.3} ms\n  gap added - sum, mean        {:>8.3} ms (stages run on a shadow file after the real call; cache and fsync state differ)\n  whole logged frame mean      {:>8.3} ms\n  one record body {record_bytes} bytes; the state Debug text {debug_bytes} bytes, so the String peaks at {debug_bytes}..{} bytes (growth doubling) beside the frame\n",
        mean(&old), mean(&sum), mean(&added), mean(&added) - mean(&sum), mean(&total), debug_bytes * 2,
    ));
    out.push_str(&format!(
        "  bytes hashed per canonical list, last frame: {list_sizes:?}\n  most open alerts in one frame: {open_alerts}\n{breakdown}"
    ));
    out
}

/// A text sink that only counts.
struct Counter(usize);

impl std::fmt::Write for Counter {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0 += text.len();
        Ok(())
    }
}

fn text_len(value: &dyn std::fmt::Debug) -> usize {
    let mut counter = Counter(0);
    let _ = std::fmt::Write::write_fmt(&mut counter, format_args!("{value:?}"));
    counter.0
}

/// Bytes of Debug text per field of the frame, largest first, then the part no listed field holds.
fn debug_breakdown(frame: &crate::runtime::RegionalFrame) -> String {
    let s = &frame.surveillance;
    let mut rows: Vec<(&str, usize)> = Vec::new();
    macro_rules! field {
        ($prefix:literal, $base:expr, $($name:ident),+ $(,)?) => {
            $( rows.push((concat!($prefix, stringify!($name)), text_len(&$base.$name))); )+
        };
    }
    field!(
        "frame.",
        frame,
        flight_operations,
        flight_data,
        flight_data_as_of,
        flight_report,
        controller_views,
        controller_dispatches,
        console_text,
        quarantine,
        final_monitor,
        automation,
        cutoff_audit,
        input
    );
    field!(
        "surveillance.",
        s,
        tracks,
        flags,
        ca_open,
        ca_closed,
        ca_altitude_lost,
        ca_suppressed,
        msaw,
        feeds,
        track_loss,
        warnings,
        ca_stats,
        tracker_stats,
        tracker_stats_delta
    );
    rows.sort_by_key(|row| std::cmp::Reverse(row.1));
    let total = text_len(frame);
    let mut out = format!("  Debug text per field, total {total} bytes (largest first):\n");
    let listed: usize = rows.iter().map(|row| row.1).sum();
    out.push_str(&format!(
        "    (sum of the listed fields {listed}, not listed {})\n",
        total.saturating_sub(listed)
    ));
    for (name, len) in rows.iter().take(20) {
        out.push_str(&format!("    {name:<34} {len:>10}\n"));
    }
    let growing: Vec<String> = rows
        .iter()
        .filter(|row| row.1 > 2_000)
        .map(|row| row.0.to_string())
        .collect();
    out.push_str(&format!(
        "  fields over 2,000 bytes: {}\n",
        growing.join(", ")
    ));
    out.push_str(&format!(
        "  lengths: tracks {}, flags {}, open {}, closed {}, altitude lost {}, suppressed {}, flight_data {}, controller_views {}, feeds {}\n",
        s.tracks.len(), s.flags.len(), s.ca_open.len(), s.ca_closed.len(), s.ca_altitude_lost.len(),
        s.ca_suppressed.len(), frame.flight_data.len(), frame.controller_views.len(), s.feeds.len()
    ));
    out
}

// REQ: OA-REG-078
#[test]
fn input_log_stages_are_measured_at_a_small_size() {
    assert!(stage_table(60, 2, 4).contains("60 aircraft"));
}

// A measurement: the lane workflow with `release`, `ignored` and the filter `input_log_stages`.
// REQ: OA-REG-078
#[test]
#[ignore = "a release measurement at 10,000 aircraft, minutes long, run on request"]
fn input_log_stages_at_one_thousand_and_ten_thousand_aircraft() {
    let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for aircraft in [1_000, 10_000] {
        let _ = writeln!(std::io::stderr(), "{}", stage_table(aircraft, 12, 60));
    }
}

// The streamed Debug digest is the digest of the Debug String it replaces, on every frame of a
// synthetic run (state and alerts) and on text that crosses block boundaries.
// REQ: OA-REG-077
#[test]
fn the_streamed_debug_digest_equals_the_digest_of_the_string_on_real_frames() {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 300,
        variant: LoadVariant::Conus,
    });
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap();
    let mut frames = 0;
    let mut open_alerts = 0;
    for second in 1..=40 {
        let batch = load.batch(second).unwrap();
        let frame = regional_step(&mut runtime, &batch).unwrap();
        frames += 1;
        open_alerts += frame.surveillance.ca_open.len();
        let state = crate::input_log_state::debug_sha256(&frame);
        assert_eq!(state, oa_sha256::sha256(format!("{frame:?}").as_bytes()));
        let alerts = crate::input_log_state::debug_sha256(&frame.surveillance.ca_open);
        assert_eq!(
            alerts,
            oa_sha256::sha256(format!("{:?}", frame.surveillance.ca_open).as_bytes())
        );
    }
    assert_eq!(frames, 40);
    let _ = writeln!(
        std::io::stderr(),
        "streamed digest compared on {frames} frames, {open_alerts} open alerts seen"
    );
    for length in [0, 1, 55, 56, 63, 64, 65, 1000] {
        let text = vec!['x'; length];
        assert_eq!(
            crate::input_log_state::debug_sha256(&text),
            oa_sha256::sha256(format!("{text:?}").as_bytes())
        );
    }
}

// The pixel digest the evidence carries is the SHA-256 of the pixels, whether it is hashed again
// or taken from the scope's own frame digest, on every frame of a synthetic run, with and without
// the log-stopped strip drawn.
// REQ: OA-REG-077
#[test]
fn the_reused_pixel_digest_equals_the_digest_of_the_pixels_on_real_frames() {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 300,
        variant: LoadVariant::Conus,
    });
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap();
    for second in 1..=40 {
        if second == 21 {
            crate::runtime::regional_set_log_stopped(&mut runtime, Some(3));
        }
        let frame = regional_step(&mut runtime, &load.batch(second).unwrap()).unwrap();
        let pixels = crate::runtime::regional_pixels(&runtime).unwrap();
        let spec = crate::runtime::regional_frame_spec(&runtime).unwrap();
        assert_eq!(spec.stride, spec.width * 4);
        assert_eq!(pixels.len() as u32, spec.stride * spec.height);
        assert!(frame.surveillance.raster_rendered);
        let hashed = oa_sha256::sha256(pixels);
        assert_eq!(frame.surveillance.frame_sha256, hashed, "second {second}");
        assert_eq!(crate::input_log::pixel_digest(&runtime, &frame), hashed);
    }
}

/// The log's file with its own write and fsync timed, the two added into `lap` (write, fsync) for
/// the call being measured (the fsync runs on the session's worker thread). The session writes through it exactly as it writes to a plain file.
struct TimedFile {
    file: std::fs::File,
    lap: std::sync::Arc<std::sync::Mutex<[f64; 2]>>,
}

impl TimedFile {
    fn add(&self, slot: usize, since: Instant) {
        let mut lap = self.lap.lock().unwrap_or_else(|e| e.into_inner());
        lap[slot] += since.elapsed().as_secs_f64() * 1000.0;
    }
}

impl Write for TimedFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let since = Instant::now();
        let written = self.file.write(buf);
        self.add(0, since);
        written
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let since = Instant::now();
        let flushed = self.file.flush();
        self.add(0, since);
        flushed
    }
}

impl Durable for TimedFile {
    fn make_durable(&mut self) -> std::io::Result<()> {
        let since = Instant::now();
        let made = self.file.sync_data();
        self.add(1, since);
        made
    }
}

/// One measured frame of a long run: the frame without the log, with it, and the real log's own
/// write and fsync inside the logged frame.
struct Slow {
    second: u32,
    bare_ms: f64,
    logged_ms: f64,
    write_ms: f64,
    sync_ms: f64,
}

fn spread(values: &[f64]) -> String {
    let (p50, p99) = percentiles(values.to_vec());
    let worst = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    format!("p50 {p50:.2}  p99 {p99:.2}  worst {worst:.2} ms")
}

/// A long run on a fresh log: the real log's own write and fsync are timed in every measured
/// frame, the frame without the log is stepped beside it (alternating order), and the report says
/// when the slow frames came. Batches are made one second at a time, so memory stays small.
fn slow_disk_run(aircraft: usize, warmup: u32, frames: u32, label: &str) -> String {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft,
        variant: LoadVariant::Conus,
    });
    let view = centre_for(LoadVariant::Conus);
    let dir = std::env::temp_dir().join(format!("oa-log-slow-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("slow.oalog");
    let lap = std::sync::Arc::new(std::sync::Mutex::new([0.0; 2]));
    let mut bare = new_runtime(view, profile_for(true), false).unwrap();
    let mut runtime = new_runtime(view, profile_for(true), false).unwrap();
    let sink = TimedFile {
        file: std::fs::File::create(&path).unwrap(),
        lap: lap.clone(),
    };
    let mut session =
        SessionLog::durable(regional_adaptation_sha256(&runtime), sink, 1 << 24, 1 << 32).unwrap();
    let mut rows: Vec<Slow> = Vec::new();
    for second in 1..=warmup + frames {
        let batch = load.batch(second).unwrap();
        let input = LogInput::Step {
            batch: batch.clone(),
            stamp: crate::commands::read_stamp(),
        };
        let (mut bare_ms, mut logged_ms) = (0.0, 0.0);
        for pass in 0..2 {
            let before = Instant::now();
            if (pass == 0) == (second % 2 == 0) {
                regional_step(&mut bare, &batch).unwrap();
                bare_ms = before.elapsed().as_secs_f64() * 1000.0;
            } else {
                *lap.lock().unwrap() = [0.0; 2];
                session.apply_live(&mut runtime, &input);
                logged_ms = before.elapsed().as_secs_f64() * 1000.0;
            }
        }
        if second > warmup {
            let [write_ms, sync_ms] = *lap.lock().unwrap();
            rows.push(Slow {
                second,
                bare_ms,
                logged_ms,
                write_ms,
                sync_ms,
            });
        }
    }
    assert!(session.stop().is_none(), "the log stopped during the run");
    let log_bytes = std::fs::metadata(&path).unwrap().len();
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
    let column = |f: &dyn Fn(&Slow) -> f64| rows.iter().map(f).collect::<Vec<f64>>();
    let added = column(&|r| r.logged_ms - r.bare_ms);
    let bare_ms = column(&|r| r.bare_ms);
    let (added50, _) = percentiles(added.clone());
    let (bare50, _) = percentiles(bare_ms.clone());
    let over = |limit: f64| -> Vec<u32> {
        rows.iter()
            .filter(|r| r.logged_ms - r.bare_ms > limit)
            .map(|r| r.second)
            .collect()
    };
    let (over20, over100) = (over(20.0), over(100.0));
    let mut out = format!(
        "slow disk run {label}: {aircraft} aircraft, {} measured frames (seconds {}..={}), log {:.0} MB written\n  frame without the log {}\n  added {} ; added p50 is {:.1}% of the bare frame p50 ({added50:.2} of {bare50:.1} ms)\n  real log write {}\n  real log fsync {}\n",
        rows.len(),
        warmup + 1,
        warmup + frames,
        log_bytes as f64 / 1_048_576.0,
        spread(&bare_ms),
        spread(&added),
        100.0 * added50 / bare50,
        spread(&column(&|r| r.write_ms)),
        spread(&column(&|r| r.sync_ms)),
    );
    out.push_str(&format!(
        "  frames over 20 ms added: {} at seconds {:?}\n  frames over 100 ms added: {} at seconds {:?}\n  real fsync over 20 ms: {} frames, over 100 ms: {} frames\n",
        over20.len(),
        over20,
        over100.len(),
        over100,
        rows.iter().filter(|r| r.sync_ms > 20.0).count(),
        rows.iter().filter(|r| r.sync_ms > 100.0).count(),
    ));
    if let (Some(first), Some(last)) = (over20.first(), over20.last()) {
        let gaps: Vec<u32> = over20.windows(2).map(|w| w[1] - w[0]).collect();
        out.push_str(&format!(
            "  measured frames before the first over-20 ms frame: {}, after the last: {}; gaps in frames between over-20 ms frames: {:?}\n",
            first - warmup - 1,
            warmup + frames - last,
            gaps
        ));
    } else {
        out.push_str("  no frame over 20 ms added\n");
    }
    let step = bare50;
    out.push_str(&format!(
        "  a 200 ms fsync is {:.2} bare frame times ({step:.1} ms) and 0.20 of a one-second tick; the logged frame p50 is {:.1} ms of a 1000 ms tick\n",
        200.0 / step,
        percentiles(column(&|r| r.logged_ms)).0
    ));
    out
}

// REQ: OA-REG-078
#[test]
fn an_input_log_slow_disk_run_is_measured_at_a_small_size() {
    assert!(slow_disk_run(60, 2, 6, "debug").contains("slow disk run debug"));
}

// A measurement: the lane workflow with `release`, `ignored` and the filter `input_log_slow_disk`.
// REQ: OA-REG-078
#[test]
#[ignore = "a release measurement at 10,000 aircraft, minutes long, run on request"]
fn input_log_slow_disk_runs_at_ten_thousand_aircraft() {
    let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for run in ["first", "second"] {
        let _ = writeln!(std::io::stderr(), "{}", slow_disk_run(10_000, 12, 600, run));
    }
}
