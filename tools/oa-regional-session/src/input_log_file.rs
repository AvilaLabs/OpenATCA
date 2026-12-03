//! File-backed input log for a session run (shell). The log file is appended and flushed per
//! record and fsynced per frame cutoff; beside it the run writes `<log>.evidence`, one line per
//! record, which a replay from the log alone is checked against.

use crate::input_log::{
    replay_stream, Applied, Evidence, InputSide, LogFault, LogInput, LogStop, SessionLog,
};
use crate::runtime::RegionalRuntime;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

/// Records and bytes one file-backed log may hold (an hour of ticks is well inside both).
const MAX_RECORDS: u64 = 1 << 24;
const MAX_BYTES: u64 = 1 << 32;

std::thread_local! {
    static THREAD_LIMITS: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

/// Lowers the record and byte bounds of the logs this thread creates, so a test can reach them
/// without writing gigabytes. Nothing in the product calls it; `None` restores the bounds.
#[doc(hidden)]
pub fn set_thread_limits(limits: Option<(u64, u64)>) {
    THREAD_LIMITS.with(|cell| cell.set(limits));
}

fn limits() -> (u64, u64) {
    THREAD_LIMITS
        .with(|cell| cell.get())
        .unwrap_or((MAX_RECORDS, MAX_BYTES))
}
/// Largest log file a replay reads: what the writer may write, one bound for both sides.
pub const MAX_LOG_FILE_BYTES: u64 = MAX_BYTES;

/// The evidence file that goes with a log file.
pub fn evidence_path(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".evidence");
    PathBuf::from(name)
}

fn create_new(path: &Path) -> Result<File, String> {
    oa_sealed::refuse(path)?;
    // seal-allow: create-new input log output after path refusal; write only, never reads an input
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|error| format!("create {}: {error}", path.display()))?;
    oa_sealed::Sealed::production()
        .verify_open(path, &file)
        .map_err(|error| error.to_string())?;
    Ok(file)
}

/// What a finished run wrote.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogSummary {
    pub records: u64,
    pub syncs: u64,
    pub failures: u64,
    pub tail: [u8; 32],
    /// Where and why logging stopped, when it did.
    pub stop: Option<LogStop>,
    /// Inputs the session applied without a record in the log.
    pub unlogged: u64,
}

impl LogSummary {
    /// The line a finished run prints about its log.
    pub fn line(&self) -> String {
        let base = format!(
            "input log: {} records, {} fsyncs, {} failures",
            self.records, self.syncs, self.failures
        );
        match &self.stop {
            None => base,
            Some(stop) => format!(
                "{base}; INPUT LOG STOPPED after {} records ({}), {} inputs not logged",
                stop.records, stop.reason, self.unlogged
            ),
        }
    }
}

/// A session's log on disk and its evidence file.
// A7.2: cold struct, size guard waived; one per run.
pub struct FileLog {
    session: SessionLog<File>,
    evidence: BufWriter<File>,
    /// The evidence line for a stop is written once, when the stop is first seen.
    stop_written: bool,
}

impl FileLog {
    /// Creates `path` and `<path>.evidence`, both new, and writes the header. A log that cannot
    /// be created refuses the run before it starts; once it runs, nothing the log does stops it.
    pub fn create(path: &Path, adaptation: [u8; 32]) -> Result<Self, String> {
        let log = create_new(path)?;
        let evidence = create_new(&evidence_path(path))?;
        let (max_records, max_bytes) = limits();
        let session = SessionLog::durable(adaptation, log, max_records, max_bytes)
            .map_err(|error| error.text())?;
        Ok(Self {
            session,
            evidence: BufWriter::new(evidence),
            stop_written: false,
        })
    }

    pub fn side_mut(&mut self) -> &mut InputSide {
        &mut self.session.side
    }

    /// Logs, applies and records the evidence line. A log or evidence failure stops the logging,
    /// states where in the evidence file, and never the session: the input is applied either way.
    pub fn apply(&mut self, runtime: &mut RegionalRuntime, input: &LogInput) -> Applied {
        let record = self.session.log().records();
        let applied = self.session.apply_live(runtime, input);
        // The record is in the log (its evidence belongs beside it) unless the append failed.
        if self.session.log().records() > record {
            let written = writeln!(self.evidence, "{record}\t{}", applied.evidence.line());
            if let Err(error) = written {
                self.session
                    .stop_logging(format!("evidence write failed: {error}"));
            }
        }
        self.note_stop();
        applied
    }

    /// Writes the stop line into the evidence file the first time the log is seen stopped.
    fn note_stop(&mut self) {
        if self.stop_written {
            return;
        }
        if let Some(stop) = self.session.stop() {
            self.stop_written = true;
            // Best effort: when the evidence file is what failed, this fails too.
            let _ = writeln!(
                self.evidence,
                "{STOP_MARK}\t{}\t{}",
                stop.records,
                stop.reason.replace(['\t', '\n'], " ")
            );
        }
    }

    /// As [`FileLog::apply`]; `Err` is an input the runtime refused (the live run's own error),
    /// never a log failure.
    pub fn apply_strict(
        &mut self,
        runtime: &mut RegionalRuntime,
        input: &LogInput,
    ) -> Result<Applied, String> {
        let applied = self.apply(runtime, input);
        match applied.evidence {
            Evidence::Refused(reason) => Err(reason),
            _ => Ok(applied),
        }
    }

    /// Flushes both files and fsyncs the evidence. A failure here is a stop like any other: it is
    /// in the summary, and the run it ends is already complete.
    pub fn finish(mut self) -> LogSummary {
        let mut flushed = self
            .evidence
            .flush()
            .map_err(|error| format!("evidence flush failed: {error}"));
        if flushed.is_ok() {
            flushed = self
                .evidence
                .get_ref()
                .sync_all()
                .map_err(|error| format!("evidence sync failed: {error}"));
        }
        if let Err(reason) = flushed {
            self.session.stop_logging(reason);
        }
        self.note_stop();
        if self.session.stop().is_some() {
            let _ = writeln!(
                self.evidence,
                "{UNLOGGED_MARK}\t{}",
                self.session.unlogged()
            );
            let _ = self.evidence.flush();
        }
        let stop = self.session.stop().cloned();
        let unlogged = self.session.unlogged();
        let log = self.session.into_log();
        LogSummary {
            records: log.records(),
            syncs: log.syncs(),
            failures: log.failures(),
            tail: log.tail(),
            stop,
            unlogged,
        }
    }
}

/// The evidence file's line where logging stopped: records held, then the first failure's reason.
pub const STOP_MARK: &str = "stopped";
/// The evidence file's last line after a stop: how many inputs were applied without a record.
pub const UNLOGGED_MARK: &str = "unlogged";

/// Opens the log at `path` for replay: the sealed-data guard on the open, a regular file, and no
/// larger than the writer may write. The file is read through a buffer, never whole.
pub fn open_log(path: &Path) -> Result<impl Read, String> {
    let (file, len) = oa_sealed::open_regular(path).map_err(|e| format!("guarded input: {e}"))?;
    if len > MAX_LOG_FILE_BYTES {
        return Err("input exceeds byte limit".into());
    }
    Ok(BufReader::with_capacity(1 << 16, file).take(MAX_LOG_FILE_BYTES))
}

/// One line per record from a replay of `source`, in the format of the evidence file, and the
/// fault that ended the log, if any. Lines are in the order of the records; a fault leaves the
/// lines of the records before it.
pub fn replay_lines_from<R: Read>(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    source: R,
) -> (Vec<String>, Option<LogFault>) {
    let mut lines = Vec::new();
    let fault = replay_stream(runtime, side, source, |record, item| {
        lines.push(format!("{record}\t{}", item.line()));
    });
    (lines, fault)
}

/// One line per record from a replay of `bytes`; a faulty record is an error.
pub fn replay_lines(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    bytes: &[u8],
) -> Result<Vec<String>, String> {
    match replay_lines_from(runtime, side, bytes) {
        (_, Some(fault)) => Err(fault_text(&fault)),
        (lines, None) => Ok(lines),
    }
}

/// The text a refused log is reported with.
pub fn fault_text(fault: &LogFault) -> String {
    format!("log refused at record {}: {}", fault.record, fault.reason)
}

/// Compares a replay with a live run's evidence, one line at a time. The live file may end with
/// the lines a stopped log writes (where it stopped, how many inputs went unlogged); nothing else
/// may follow the last record.
// A7.2: cold struct, size guard waived; one per comparison.
pub struct EvidenceCompare<E: BufRead> {
    live: std::io::Lines<E>,
    index: usize,
    first_difference: Option<String>,
}

impl<E: BufRead> EvidenceCompare<E> {
    pub fn new(live: E) -> Self {
        Self {
            live: live.lines(),
            index: 0,
            first_difference: None,
        }
    }

    /// The next replayed line, against the next live one.
    pub fn push(&mut self, replayed: &str) {
        let index = self.index;
        self.index += 1;
        if self.first_difference.is_some() {
            return;
        }
        self.first_difference = match self.live.next() {
            Some(Ok(expected)) if expected == replayed => None,
            Some(Ok(expected)) => Some(differs(index, &expected, replayed)),
            Some(Err(error)) => Some(format!("evidence read failed: {error}")),
            None => Some(format!("record {index}: live evidence ends before it")),
        };
    }

    /// Records compared; the first difference, or a live line left after the last record, is the
    /// error.
    pub fn finish(mut self) -> Result<usize, String> {
        if let Some(difference) = self.first_difference.take() {
            return Err(difference);
        }
        for line in self.live {
            let line = line.map_err(|error| format!("evidence read failed: {error}"))?;
            let mark = line.split('\t').next().unwrap_or("");
            if mark != STOP_MARK && mark != UNLOGGED_MARK {
                return Err(format!(
                    "record {}: replay ends before the live evidence",
                    self.index
                ));
            }
        }
        Ok(self.index)
    }
}

/// Compares a replay with a live run's evidence file. `Err` names the first differing record,
/// with the frame sequence when that record is a frame.
pub fn compare_evidence(live: &str, replayed: &[String]) -> Result<(), String> {
    let mut compare = EvidenceCompare::new(live.as_bytes());
    for line in replayed {
        compare.push(line);
    }
    compare.finish().map(|_| ())
}

/// Opens a live evidence file under the same guard and bound as the log it goes with.
pub fn open_evidence(path: &Path) -> Result<impl BufRead, String> {
    open_log(path).map(|source| BufReader::with_capacity(1 << 16, source))
}

/// Replays `source` into `runtime` and compares every record's line with `live` as it goes, in
/// memory bounded by the largest record. Returns the records compared. A log that ends in a
/// fault is an error that names the fault and how many records before it matched.
pub fn replay_check<R: Read, E: BufRead>(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    source: R,
    live: E,
) -> Result<usize, String> {
    let mut compare = EvidenceCompare::new(live);
    let fault = replay_stream(runtime, side, source, |record, item| {
        compare.push(&format!("{record}\t{}", item.line()));
    });
    let compared = compare.index;
    let matched = compare.finish();
    match (fault, matched) {
        (_, Err(difference)) => Err(difference),
        (Some(fault), Ok(_)) => Err(format!(
            "{}; the {compared} records before it match the live evidence",
            fault_text(&fault)
        )),
        (None, Ok(records)) => Ok(records),
    }
}

fn differs(record: usize, live: &str, replayed: &str) -> String {
    let frame = live
        .split('\t')
        .nth(1)
        .filter(|_| live.split('\t').nth(1) == Some("frame"))
        .and_then(|_| live.split('\t').nth(2))
        .map(|sequence| format!(" (frame {sequence})"))
        .unwrap_or_default();
    format!("record {record}{frame} differs\n  live:   {live}\n  replay: {replayed}")
}

#[cfg(test)]
#[path = "input_log_file_summary_tests.rs"]
mod summary_tests;
