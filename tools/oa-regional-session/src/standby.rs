//! The standby: a separate process steps the session of a live engine from the input log that engine
//! is writing, as it is written, and writes the same records to a log of its own (OA-REG-137). Shell
//! (B1, B3, B7).
//!
//! It applies every whole record as soon as the file holds it, whether or not the disk does: what a
//! process wrote stays with the system when the process dies. A record not yet whole is waited for,
//! never judged. It ends when the live log does: closed, stopped, or left by an engine that is gone,
//! which the lock beside the log tells (`log_lock`). It does not yet take over.

use crate::input_log::{InputSide, StreamReader};
use crate::input_log_file::{durable_path, fault_text, FileLog, LogSummary};
use crate::input_log_recover::{apply_records, Carried};
use crate::input_log_set::LogSource;
use crate::log_lock::{succeed, successor_path, Watch};
use crate::log_stop::{known, stop_path, StopNote};
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};
use crate::spare_rebuild::{named, refuse_training, Mode};
use std::cell::Cell;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long the standby sleeps at the end of the live log before it looks for more. A cutoff comes
/// each second, so this adds little to how far the standby is behind and costs little when idle.
const TAIL_POLL: Duration = Duration::from_millis(2);

/// The standby's own log, in its directory.
pub const LOG_FILE: &str = "session.oalog";

/// How the live log ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// Its session closed it.
    Finished,
    /// The log stopped, and its session may have gone on without it.
    Stopped,
    /// Its engine is gone and closed nothing.
    EngineGone,
    /// Its engine is gone, and another standby went on from it.
    Succeeded,
}

/// A log as it grows. It ends once what is beside it says that nothing more comes and every byte
/// written before that has been read.
struct Tail<'a, R> {
    log: R,
    finished: PathBuf,
    stopped: PathBuf,
    successor: PathBuf,
    live: &'a mut Watch,
    end: &'a Cell<Option<End>>,
}

/// The follower reads the first file of a live log and no other.
impl<R: Read> LogSource for BufReader<Tail<'_, R>> {}

impl<R: Read> Read for Tail<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let ended = self.end.get().is_some();
            let n = self.log.read(buf)?;
            if n > 0 || ended {
                return Ok(n);
            }
            // The lock before the files: an engine that ends as it should closes its log before it
            // lets go, so a free lock and no file is an engine that died.
            let gone = self.live.engine_gone()?;
            // The stop first: a log that stopped is closed as well when its session ends.
            if self.stopped.exists() {
                self.end.set(Some(End::Stopped));
            } else if self.finished.exists() {
                self.end.set(Some(End::Finished));
            } else if self.successor.exists() {
                self.end.set(Some(End::Succeeded));
            } else if gone {
                self.end.set(Some(End::EngineGone));
            } else {
                std::thread::sleep(TAIL_POLL);
            }
        }
    }
}

/// What a standby reached at the end of the live log.
// A7.2: cold struct, size guard waived; one per standby.
#[derive(Clone, Debug)]
pub struct Followed {
    pub records: u64,
    pub cutoffs: u64,
    /// The state digest at the last cutoff.
    pub last_state: Option<[u8; 32]>,
    /// Where the live log stopped, if it did: the standby is out of step from there.
    pub stopped: Option<StopNote>,
    /// The live engine died and closed nothing. A standby in step is then marked as the one that goes
    /// on from its log.
    pub engine_gone: bool,
    /// The close of the standby's own log.
    pub own: LogSummary,
    /// One line for each weather file the live log names that could not be had.
    pub weather_missing: Vec<String>,
}

impl Followed {
    /// Whether the standby holds the live session to its end, in its own log as well.
    pub fn in_step(&self) -> bool {
        self.stopped.is_none() && self.own.stop.is_none() && self.weather_missing.is_empty()
    }

    /// The report, one `name<TAB>value` line each.
    pub fn text(&self) -> String {
        let state = self
            .last_state
            .map_or_else(|| "none".to_owned(), |d| oa_sha256::to_hex(&d));
        let mut out = format!(
            "standby\trecords {}\tcutoffs {}\nstate_sha256\t{state}\nstandby {}",
            self.records,
            self.cutoffs,
            self.own.line()
        );
        if let Some(note) = &self.stopped {
            out.push_str(&format!(
                "\nOUT OF STEP: the live log stopped\n{}",
                note.line()
            ));
        }
        if self.engine_gone {
            out.push_str("\nthe live engine is gone; this standby is ");
            out.push_str(if self.in_step() {
                "its successor"
            } else {
                "not in step and does not go on"
            });
        }
        for line in &self.weather_missing {
            out.push_str(&format!("\nweather_missing\t{line}"));
        }
        out
    }
}

/// Follows the live log at `log` until it ends, on `runtime`, built as the live session's was, and
/// writes what it applies to a log ([`LOG_FILE`]) and audit chains of its own in the new directory
/// `own`. An error is a fault of the live log, a session the standby cannot be in step with, or an
/// engine that is gone and that another standby went on from.
pub fn follow(mut runtime: RegionalRuntime, log: &Path, own: &Path) -> Result<Followed, String> {
    let (file, _) = oa_sealed::open_regular(log).map_err(|e| format!("guarded input: {e}"))?;
    refuse_training(&file, log, Mode::Live)?;
    let mut live = Watch::new(log)?;
    let end = Cell::new(None);
    let tail = Tail {
        log: file,
        finished: durable_path(log),
        stopped: stop_path(log),
        successor: successor_path(log),
        live: &mut live,
        end: &end,
    };
    let adaptation = regional_adaptation_sha256(&runtime);
    let mut reader = StreamReader::new(BufReader::with_capacity(1 << 16, tail), &adaptation)
        .map_err(|fault| named(&fault, log, &runtime))?;
    std::fs::create_dir(own).map_err(|e| format!("the standby's directory: {e}"))?;
    let mut copy = FileLog::create(&own.join(LOG_FILE), adaptation)?;
    *copy.side_mut() = InputSide::in_dir(own);
    // Its sync is beside its step: a writer behind the step says in the log when it falls behind,
    // and this log holds the live one's records and no other.
    copy.sync_beside_step();
    copy.begin_rebuild();
    let weather = crate::weather::WeatherReplay::new(crate::weather::store_of(log));
    crate::runtime::regional_replay_weather(&mut runtime, weather.clone());
    let mut carried = Carried::default();
    let fault = apply_records(&mut reader, &mut copy, &mut runtime, &mut carried)?;
    copy.end_rebuild();
    let end = end.get();
    // A log its engine did not close may end inside a record.
    let torn = end != Some(End::Finished);
    if let Some(fault) = fault.filter(|fault| !(torn && fault.reason.starts_with("truncated"))) {
        return Err(fault_text(&fault));
    }
    if end == Some(End::Succeeded) {
        return Err(format!("another standby went on from {}", log.display()));
    }
    let followed = Followed {
        records: carried.records,
        cutoffs: carried.cutoffs,
        last_state: carried.last_state,
        stopped: (end == Some(End::Stopped)).then(|| known(log).unwrap_or_default()),
        engine_gone: end == Some(End::EngineGone),
        own: copy.finish(),
        weather_missing: weather.missing_lines(),
    };
    // One that is not in step leaves the name to a standby that is.
    if followed.engine_gone && followed.in_step() {
        succeed(log, &own.join(LOG_FILE))?;
    }
    Ok(followed)
}

#[cfg(test)]
#[path = "standby_tests.rs"]
mod tests;
