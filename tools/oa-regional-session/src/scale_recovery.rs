//! How long a session takes to rebuild itself from its input log (OA-REG-079). Shell (B1, B3, B7).
//!
//! The synthetic scale load runs through the real runtime with a file-backed input log, one logged
//! receipt cutoff per simulated second, with no recording and no FAA data. The log is then
//! replayed by the session's own replay (`crate::cli::replay_runtime_log`) from the file on disk,
//! in a fresh process when the caller can start one. Wall-clock time is measured and printed,
//! never hashed (RULESET B6); no limit is enforced.

use crate::cli::{replay_runtime_log, MsawSource};
use crate::entry_audit::Stamp;
use crate::input_log::LogInput;
use crate::input_log_file::{evidence_path, open_log, FileLog};
use crate::runtime::presentation_state::{presentation_state_decode, presentation_state_encode};
use crate::runtime::state::{alert_part_name, encode_alert_state, read_alert_state, ALERT_PARTS};
use crate::runtime::state_part::{flight_state_decode, flight_state_encode};
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};
use crate::scale_load::{LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for, RunConfig};
use crate::surveillance::rest_state::{rest_state_decode, rest_state_encode};
use oa_field_codec::{Dec, Enc};
use oa_track_core::{tracker_config, tracker_decode, tracker_encode, Tracker};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;

const SECOND_NS: u64 = 1_000_000_000;
/// Bytes before the first record of a log: magic, adaptation digest.
const HEADER_BYTES: usize = 40;
/// Bytes of a record's head (sequence, kind, length) and its two digests.
const RECORD_HEAD_BYTES: usize = 13;
const RECORD_DIGEST_BYTES: usize = 64;
/// The first line of what a replay child prints on success.
pub const CHILD_MARK: &str = "recovery-replay";

/// Replays the log at the path, in a process of its own or not, and returns its report and the
/// wall time in nanoseconds.
pub type Replayed = Result<(ChildReport, u64), String>;

/// The way a replay process is started.
pub trait Spawn: FnMut(&Path) -> Replayed {}
impl<F: FnMut(&Path) -> Replayed> Spawn for F {}

/// What the logged live run produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recorded {
    pub records: u64,
    pub log_bytes: u64,
    /// Nanoseconds spent applying the cutoffs and closing the log (batch generation excluded).
    pub live_ns: u64,
    pub tracker: TrackerState,
    pub presentation: PartState,
    pub flights: PartState,
    pub alerts: AlertNets,
    /// The rest of the surveillance (OA-REG-155), as `flights`.
    pub rest: PartState,
}

/// The run's alert nets, each part written as bytes, read back and written again (OA-REG-153).
/// The bytes are not put on disk and nothing resumes from them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlertNets {
    /// Bytes of each part, in the order of the parts.
    pub bytes: [u64; ALERT_PARTS],
    /// Nanoseconds to write all parts once, and to read them back and write them again.
    pub encode_ns: u64,
    pub decode_ns: u64,
    /// Every part read back wrote the same bytes.
    pub same: bool,
}

fn alert_nets(runtime: &RegionalRuntime, into: &mut RegionalRuntime) -> Result<AlertNets, String> {
    let mut nets = AlertNets {
        bytes: [0; ALERT_PARTS],
        encode_ns: 0,
        decode_ns: 0,
        same: true,
    };
    for (part, bytes) in nets.bytes.iter_mut().enumerate() {
        let before = Instant::now();
        let mut written = Enc::new();
        encode_alert_state(runtime, part, &mut written);
        nets.encode_ns = nets.encode_ns.saturating_add(elapsed_ns(before));
        let before = Instant::now();
        let mut dec = Dec::new(&written.bytes);
        read_alert_state(into, part, &mut dec)
            .and_then(|()| dec.finish())
            .map_err(|e| format!("{} state: {}", alert_part_name(part), e.text()))?;
        nets.decode_ns = nets.decode_ns.saturating_add(elapsed_ns(before));
        let mut again = Enc::new();
        encode_alert_state(into, part, &mut again);
        nets.same &= again.bytes == written.bytes;
        *bytes = u64::try_from(written.bytes.len()).unwrap_or(u64::MAX);
    }
    Ok(nets)
}

/// The run's last tracker, written as bytes, read back and written again (OA-REG-150). The bytes
/// are not put on disk and nothing resumes from them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackerState {
    pub bytes: u64,
    /// Nanoseconds to write the state once, and to read it back.
    pub encode_ns: u64,
    pub decode_ns: u64,
    /// What was read back wrote the same bytes.
    pub same: bool,
}

fn tracker_state(tracker: &Tracker) -> Result<TrackerState, String> {
    let before = Instant::now();
    let mut written = Enc::new();
    tracker_encode(tracker, &mut written);
    let encode_ns = elapsed_ns(before);
    let before = Instant::now();
    let mut dec = Dec::new(&written.bytes);
    let back = tracker_decode(tracker_config(tracker), &mut dec)
        .and_then(|back| dec.finish().map(|()| back))
        .map_err(|e| format!("tracker state: {}", e.text()))?;
    let decode_ns = elapsed_ns(before);
    let mut again = Enc::new();
    tracker_encode(&back, &mut again);
    Ok(TrackerState {
        bytes: u64::try_from(written.bytes.len()).unwrap_or(u64::MAX),
        encode_ns,
        decode_ns,
        same: again.bytes == written.bytes,
    })
}

/// The same for the presentation, which is read back into the runtime that wrote it.
fn presentation_state(runtime: &mut RegionalRuntime) -> Result<PartState, String> {
    let refused = |name: &'static str| format!("presentation state: over its bound: {name}");
    let before = Instant::now();
    let mut written = Enc::new();
    presentation_state_encode(runtime, &mut written).map_err(refused)?;
    let encode_ns = elapsed_ns(before);
    let before = Instant::now();
    let mut dec = Dec::new(&written.bytes);
    presentation_state_decode(runtime, &mut dec)
        .and_then(|()| dec.finish())
        .map_err(|e| format!("presentation state: {}", e.text()))?;
    let decode_ns = elapsed_ns(before);
    let mut again = Enc::new();
    presentation_state_encode(runtime, &mut again).map_err(refused)?;
    Ok(PartState {
        bytes: u64::try_from(written.bytes.len()).unwrap_or(u64::MAX),
        encode_ns,
        decode_ns,
        same: again.bytes == written.bytes,
    })
}

/// The run's last flight data, written as bytes, read into a new runtime and written again
/// (OA-REG-152), as [`TrackerState`] is for the tracker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartState {
    pub bytes: u64,
    pub encode_ns: u64,
    pub decode_ns: u64,
    pub same: bool,
}

fn flight_state(
    runtime: &RegionalRuntime,
    into: &mut RegionalRuntime,
) -> Result<PartState, String> {
    let refused = |name: &'static str| format!("flight state: not written yet: {name}");
    let before = Instant::now();
    let mut written = Enc::new();
    flight_state_encode(runtime, &mut written).map_err(refused)?;
    let encode_ns = elapsed_ns(before);
    let before = Instant::now();
    let mut dec = Dec::new(&written.bytes);
    flight_state_decode(into, &mut dec)
        .and_then(|()| dec.finish())
        .map_err(|e| format!("flight state: {}", e.text()))?;
    let decode_ns = elapsed_ns(before);
    let mut again = Enc::new();
    flight_state_encode(into, &mut again).map_err(refused)?;
    Ok(PartState {
        bytes: u64::try_from(written.bytes.len()).unwrap_or(u64::MAX),
        encode_ns,
        decode_ns,
        same: again.bytes == written.bytes,
    })
}

/// The run's rest of the surveillance, written as bytes, read into a new one and written again.
fn rest_state(runtime: &RegionalRuntime, into: &mut RegionalRuntime) -> Result<PartState, String> {
    let refused = |name: &'static str| format!("rest state: not written yet: {name}");
    let before = Instant::now();
    let mut written = Enc::new();
    rest_state_encode(&runtime.surveillance, &mut written).map_err(refused)?;
    let encode_ns = elapsed_ns(before);
    let before = Instant::now();
    let mut dec = Dec::new(&written.bytes);
    rest_state_decode(&mut into.surveillance, &mut dec)
        .and_then(|()| dec.finish())
        .map_err(|e| format!("rest state: {}", e.text()))?;
    let decode_ns = elapsed_ns(before);
    let mut again = Enc::new();
    rest_state_encode(&into.surveillance, &mut again).map_err(refused)?;
    Ok(PartState {
        bytes: u64::try_from(written.bytes.len()).unwrap_or(u64::MAX),
        encode_ns,
        decode_ns,
        same: again.bytes == written.bytes,
    })
}

/// What a replay child reports about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildReport {
    /// Nanoseconds to build the runtime, then to replay the file.
    pub setup_ns: u64,
    pub replay_ns: u64,
    /// The replay's own answer: `replay matches live evidence: N records`, or its first difference.
    pub answer: String,
    pub matched: bool,
}

/// The measurement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryReport {
    pub variant: &'static str,
    pub aircraft: usize,
    pub session_seconds: u32,
    pub recorded: Recorded,
    /// Wall time of the whole replay process, start to exit, and what it says of itself.
    pub replay_wall_ns: u64,
    /// Whether the replay ran in a fresh process or in the live run's own (on a new runtime).
    pub fresh_process: bool,
    pub child: ChildReport,
    /// Wall time of the process that replays only up to the first frame, and whether it matched.
    pub first_frame_ns: Option<u64>,
    pub first_frame_note: String,
}

impl AlertNets {
    /// A line of bytes for each part, then one line of time for all.
    fn text(&self) -> String {
        let mut text = String::new();
        for (part, bytes) in self.bytes.iter().enumerate() {
            let part = alert_part_name(part);
            text.push_str(&format!("{part}_state_bytes\t{bytes}\n"));
        }
        text.push_str(&format!(
            "alert_state_ms\tencode {}\tdecode {}\n",
            millis_text(self.encode_ns),
            millis_text(self.decode_ns)
        ));
        text
    }
}

/// `ns` as milliseconds with three decimals.
pub(crate) fn millis_text(ns: u64) -> String {
    format!("{}.{:03}", ns / 1_000_000, ns % 1_000_000 / 1_000)
}

/// `ns` as seconds with three decimals.
pub fn seconds_text(ns: u64) -> String {
    format!("{}.{:03}", ns / SECOND_NS, ns % SECOND_NS / 1_000_000)
}

impl RecoveryReport {
    /// Session seconds rebuilt per wall second of the whole replay process, in thousandths; `None`
    /// when the replay took no measurable time.
    pub fn speed_milli(&self) -> Option<u128> {
        speed_milli(self.session_seconds, self.replay_wall_ns)
    }

    /// Whether the replay's evidence, frame digests included, equalled the live run's, with the
    /// record count the live run wrote, and each part of the state read back wrote the bytes it
    /// came from.
    pub fn matches(&self) -> bool {
        self.recorded.tracker.same
            && self.recorded.presentation.same
            && self.recorded.alerts.same
            && self.recorded.flights.same
            && self.recorded.rest.same
            && self.child.matched
            && self.child.answer
                == format!(
                    "replay matches live evidence: {} records",
                    self.recorded.records
                )
    }

    /// 0 when the replay equalled the live run, else 1.
    pub fn exit_code(&self) -> u8 {
        u8::from(!self.matches())
    }

    pub fn text(&self) -> String {
        let speed = self.speed_milli().map_or_else(
            || "unknown (the replay took 0 ns)".to_owned(),
            |m| format!("{}.{:03}", m / 1000, m % 1000),
        );
        let first = self.first_frame_ns.map_or_else(
            || format!("unknown ({})", self.first_frame_note),
            |ns| format!("{} s ({})", seconds_text(ns), self.first_frame_note),
        );
        let process = if self.fresh_process {
            "fresh process, start to exit"
        } else {
            "same process, new runtime, file read from disk"
        };
        let verdict = if self.matches() {
            "match: every evidence line, frame digests included, equals the live run"
        } else {
            "MISMATCH"
        };
        format!(
            "recovery\tvariant {}\taircraft {}\tsession_seconds {}\n\
             records\t{}\nlog_bytes\t{}\nlive_wall_s\t{}\n\
             replay_wall_s\t{}\t({})\n\
             replay_setup_s\t{}\nreplay_run_s\t{}\n\
             replay_speed_session_s_per_wall_s\t{}\n\
             first_frame_s\t{}\n\
             tracker_state_bytes\t{}\ntracker_encode_ms\t{}\ntracker_decode_ms\t{}\n\
             presentation_state_bytes\t{}\npresentation_encode_ms\t{}\n\
             presentation_decode_ms\t{}\n\
             flight_state_bytes\t{}\nflight_state_ms\tencode {}\tdecode {}\n\
             rest_state_bytes\t{}\nrest_state_ms\tencode {}\tdecode {}\n\
             {}\
             result\t{}\t{}",
            self.variant,
            self.aircraft,
            self.session_seconds,
            self.recorded.records,
            self.recorded.log_bytes,
            seconds_text(self.recorded.live_ns),
            seconds_text(self.replay_wall_ns),
            process,
            seconds_text(self.child.setup_ns),
            seconds_text(self.child.replay_ns),
            speed,
            first,
            self.recorded.tracker.bytes,
            millis_text(self.recorded.tracker.encode_ns),
            millis_text(self.recorded.tracker.decode_ns),
            self.recorded.presentation.bytes,
            millis_text(self.recorded.presentation.encode_ns),
            millis_text(self.recorded.presentation.decode_ns),
            self.recorded.flights.bytes,
            millis_text(self.recorded.flights.encode_ns),
            millis_text(self.recorded.flights.decode_ns),
            self.recorded.rest.bytes,
            millis_text(self.recorded.rest.encode_ns),
            millis_text(self.recorded.rest.decode_ns),
            self.recorded.alerts.text(),
            verdict,
            self.child.answer,
        )
    }
}

/// `session_seconds` over `wall_ns`, in thousandths.
pub fn speed_milli(session_seconds: u32, wall_ns: u64) -> Option<u128> {
    (u128::from(wall_ns) != 0)
        .then(|| u128::from(session_seconds) * u128::from(SECOND_NS) * 1000 / u128::from(wall_ns))
}

/// The clocks the log gives cutoff `second`: whole seconds, so `second` s in both.
pub(crate) fn second_stamp(second: u32) -> Stamp {
    Stamp {
        wall_ms: i64::from(second) * 1000,
        monotonic_ns: u64::from(second) * SECOND_NS,
    }
}

/// Runs the load for `config.warmup_s + config.seconds` cutoffs through a runtime with a new
/// input log at `log` (and its evidence file beside it). A log that stops is an error.
pub fn record(config: &RunConfig, log: &Path) -> Result<Recorded, String> {
    let load = ScaleLoad::new(config.load);
    let mut runtime = new_runtime(
        centre_for(config.load.variant),
        profile_for(config.render),
        false,
    )?;
    let mut file = FileLog::create(log, regional_adaptation_sha256(&runtime))?;
    // The run's records are counted and replayed against its evidence, so they must not depend on
    // the disk's speed: the sync stays beside the step, where no "log behind" record is written.
    file.sync_beside_step();
    file.go_on_in_new_files();
    let mut live_ns = 0u64;
    for second in 1..=config.warmup_s + config.seconds {
        let batch = load.batch(second)?;
        let stamp = second_stamp(second);
        let before = Instant::now();
        file.apply_strict(&mut runtime, &LogInput::Step { batch, stamp })?;
        live_ns = live_ns.saturating_add(elapsed_ns(before));
    }
    let before = Instant::now();
    let summary = file.finish();
    live_ns = live_ns.saturating_add(elapsed_ns(before));
    if let Some(stop) = &summary.stop {
        return Err(format!(
            "the log stopped after {} records: {}",
            stop.records, stop.reason
        ));
    }
    let log_bytes = open_log(log)?
        .total_bytes()
        .map_err(|e| format!("log: {e}"))?;
    Ok(Recorded {
        records: summary.records,
        log_bytes,
        live_ns,
        tracker: tracker_state(runtime.surveillance.trk())?,
        presentation: presentation_state(&mut runtime)?,
        flights: flight_state(
            &runtime,
            &mut new_runtime(
                centre_for(config.load.variant),
                profile_for(config.render),
                false,
            )?,
        )?,
        alerts: alert_nets(
            &runtime,
            &mut new_runtime(
                centre_for(config.load.variant),
                profile_for(config.render),
                false,
            )?,
        )?,
        rest: rest_state(
            &runtime,
            &mut new_runtime(
                centre_for(config.load.variant),
                profile_for(config.render),
                false,
            )?,
        )?,
    })
}

fn elapsed_ns(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// The replay child: builds the runtime the live run used, then replays `log` against its
/// evidence file with the session's own replay.
pub fn replay_child(variant: LoadVariant, log: &Path) -> ChildReport {
    replay_child_with(variant, false, log)
}

/// As [`replay_child`], for a log written with the scope drawn (`render`) or not.
pub fn replay_child_with(variant: LoadVariant, render: bool, log: &Path) -> ChildReport {
    let before = Instant::now();
    let runtime = new_runtime(centre_for(variant), profile_for(render), false);
    let setup_ns = elapsed_ns(before);
    let before = Instant::now();
    let answer = runtime.and_then(|runtime| {
        replay_runtime_log(
            runtime,
            log,
            &MsawSource::Disabled,
            Some(&evidence_path(log)),
        )
    });
    let replay_ns = elapsed_ns(before);
    let matched = answer.is_ok();
    ChildReport {
        setup_ns,
        replay_ns,
        answer: answer.unwrap_or_else(|reason| reason),
        matched,
    }
}

/// What a child prints, one line.
pub fn child_line(report: &ChildReport) -> String {
    format!(
        "{CHILD_MARK}\t{}\t{}\t{}\t{}",
        report.setup_ns,
        report.replay_ns,
        u8::from(report.matched),
        report.answer.replace(['\t', '\n'], " ")
    )
}

/// Reads what [`child_line`] printed.
pub fn parse_child_line(text: &str) -> Result<ChildReport, String> {
    let line = text.lines().find(|l| l.starts_with(CHILD_MARK));
    let line = line.ok_or("the replay process printed no result")?;
    let parts: Vec<&str> = line.splitn(5, '\t').collect();
    let number = |at: usize, what: &str| -> Result<u64, String> {
        parts
            .get(at)
            .and_then(|p| p.parse().ok())
            .ok_or_else(|| format!("replay result has no {what}"))
    };
    Ok(ChildReport {
        setup_ns: number(1, "setup time")?,
        replay_ns: number(2, "replay time")?,
        matched: number(3, "match flag")? == 1,
        answer: parts.get(4).copied().unwrap_or("").to_owned(),
    })
}

/// Copies the log header and the records up to and including record `last` from `log` to `out`,
/// and returns the bytes copied. A log that ends first is an error.
pub fn copy_prefix(log: &mut impl Read, out: &mut impl Write, last: u64) -> Result<u64, String> {
    let mut copied = 0u64;
    let mut take =
        |log: &mut dyn Read, out: &mut dyn Write, len: usize| -> Result<Vec<u8>, String> {
            let mut bytes = vec![0u8; len];
            log.read_exact(&mut bytes)
                .map_err(|e| format!("log ends inside a record: {e}"))?;
            out.write_all(&bytes).map_err(|e| e.to_string())?;
            copied += len as u64;
            Ok(bytes)
        };
    take(log, out, HEADER_BYTES)?;
    for _ in 0..=last {
        let head = take(log, out, RECORD_HEAD_BYTES)?;
        let len = head
            .get(9..13)
            .and_then(|b| <[u8; 4]>::try_from(b).ok())
            .map(u32::from_le_bytes)
            .ok_or("record head")?;
        take(log, out, len as usize + RECORD_DIGEST_BYTES)?;
    }
    Ok(copied)
}

/// Index of the first evidence line that is a published frame.
pub fn first_frame_index(evidence: &str) -> Option<u64> {
    evidence
        .lines()
        .position(|line| line.split('\t').nth(1) == Some("frame"))
        .map(|i| i as u64)
}

/// Measures a recovery: the logged live run in `dir` (a new directory the caller names), then
/// `spawn` replays the log, and again the prefix that ends at the first frame. `spawn(log)` returns
/// the replay's report and its wall time; `fresh_process` says whether it ran in a process of its own.
pub fn measure(
    config: &RunConfig,
    dir: &Path,
    fresh_process: bool,
    spawn: &mut dyn Spawn,
) -> Result<RecoveryReport, String> {
    let log = dir.join("session.oalog");
    let recorded = record(config, &log)?;
    let (child, replay_wall_ns) = spawn(&log)?;
    let (first_frame_ns, first_frame_note) = match first_frame(&log, dir, spawn) {
        Ok((ns, note)) => (Some(ns), note),
        Err(reason) => (None, reason),
    };
    Ok(RecoveryReport {
        variant: config.load.variant.name(),
        aircraft: config.load.aircraft,
        session_seconds: config.warmup_s + config.seconds,
        recorded,
        replay_wall_ns,
        fresh_process,
        child,
        first_frame_ns,
        first_frame_note,
    })
}

/// The first frame of a session is in the first file of its log, which is all this reads.
fn first_frame(log: &Path, dir: &Path, spawn: &mut dyn Spawn) -> Result<(u64, String), String> {
    let mut live = String::new();
    let (mut file, _) =
        oa_sealed::open_regular(&evidence_path(log)).map_err(|e| format!("evidence: {e}"))?;
    file.read_to_string(&mut live)
        .map_err(|e| format!("evidence: {e}"))?;
    let index = first_frame_index(&live).ok_or("the log holds no published frame")?;
    let prefix = dir.join("first-frame.oalog");
    let (mut source, _) = oa_sealed::open_regular(log).map_err(|e| format!("log: {e}"))?;
    let mut out = std::fs::File::create(&prefix).map_err(|e| e.to_string())?;
    copy_prefix(&mut source, &mut out, index)?;
    let mut lines = std::fs::File::create(evidence_path(&prefix)).map_err(|e| e.to_string())?;
    for line in live.lines().take(index as usize + 1) {
        writeln!(lines, "{line}").map_err(|e| e.to_string())?;
    }
    drop((out, lines));
    let (child, wall) = spawn(&prefix)?;
    if !child.matched {
        return Err(format!("the first-frame replay differs: {}", child.answer));
    }
    let _ = std::fs::remove_file(&prefix);
    let _ = std::fs::remove_file(evidence_path(&prefix));
    Ok((wall, format!("record {index}, runtime setup included")))
}

#[cfg(test)]
#[path = "scale_recovery_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "scale_recovery_seventh_tests.rs"]
mod seventh_tests;
