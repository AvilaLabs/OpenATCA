//! File-backed input log for a session run (shell). The log file is appended and flushed per
//! record and fsynced per frame cutoff; beside it the run writes `<log>.evidence`, one line per
//! record, which a replay from the log alone is checked against.

use crate::input_log::{
    replay_log_with, Applied, Evidence, InputSide, LogInput, LogWriteError, SessionLog,
};
use crate::runtime::RegionalRuntime;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

/// Records and bytes one file-backed log may hold (an hour of ticks is well inside both).
const MAX_RECORDS: u64 = 1 << 24;
const MAX_BYTES: u64 = 1 << 32;
/// Largest log file a replay reads.
pub const MAX_LOG_FILE_BYTES: usize = 1 << 30;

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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogSummary {
    pub records: u64,
    pub syncs: u64,
    pub failures: u64,
    pub tail: [u8; 32],
}

/// A session's log on disk and its evidence file.
// A7.2: cold struct, size guard waived; one per run.
pub struct FileLog {
    session: SessionLog<File>,
    evidence: BufWriter<File>,
}

impl FileLog {
    /// Creates `path` and `<path>.evidence`, both new, and writes the header.
    pub fn create(path: &Path, adaptation: [u8; 32]) -> Result<Self, String> {
        let log = create_new(path)?;
        let evidence = create_new(&evidence_path(path))?;
        let session = SessionLog::durable(adaptation, log, MAX_RECORDS, MAX_BYTES)
            .map_err(|error| error.text())?;
        Ok(Self {
            session,
            evidence: BufWriter::new(evidence),
        })
    }

    pub fn side_mut(&mut self) -> &mut InputSide {
        &mut self.session.side
    }

    /// Logs, applies and records the evidence line. A log or evidence write failure is an error.
    pub fn apply(
        &mut self,
        runtime: &mut RegionalRuntime,
        input: &LogInput,
    ) -> Result<Applied, String> {
        let record = self.session.log().records();
        let applied = self
            .session
            .apply(runtime, input)
            .map_err(|error: LogWriteError| error.text())?;
        writeln!(self.evidence, "{record}\t{}", applied.evidence.line())
            .map_err(|error| format!("evidence write failed: {error}"))?;
        Ok(applied)
    }

    /// As [`FileLog::apply`]; an input the runtime refused is the live run's own error.
    pub fn apply_strict(
        &mut self,
        runtime: &mut RegionalRuntime,
        input: &LogInput,
    ) -> Result<Applied, String> {
        let applied = self.apply(runtime, input)?;
        match applied.evidence {
            Evidence::Refused(reason) => Err(reason),
            _ => Ok(applied),
        }
    }

    /// Flushes both files and fsyncs the evidence.
    pub fn finish(mut self) -> Result<LogSummary, String> {
        self.evidence
            .flush()
            .map_err(|error| format!("evidence flush failed: {error}"))?;
        self.evidence
            .get_ref()
            .sync_all()
            .map_err(|error| format!("evidence sync failed: {error}"))?;
        let log = self.session.into_log();
        Ok(LogSummary {
            records: log.records(),
            syncs: log.syncs(),
            failures: log.failures(),
            tail: log.tail(),
        })
    }
}

/// One line per record from a replay of `bytes`, in the format of the evidence file.
pub fn replay_lines(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    bytes: &[u8],
) -> Result<Vec<String>, String> {
    let evidence = replay_log_with(runtime, side, bytes)
        .map_err(|fault| format!("log refused at record {}: {}", fault.record, fault.reason))?;
    Ok(evidence
        .iter()
        .enumerate()
        .map(|(record, item)| format!("{record}\t{}", item.line()))
        .collect())
}

/// Compares a replay with a live run's evidence file. `Err` names the first differing record,
/// with the frame sequence when that record is a frame.
pub fn compare_evidence(live: &str, replayed: &[String]) -> Result<(), String> {
    let mut live_lines = live.lines();
    for (index, line) in replayed.iter().enumerate() {
        match live_lines.next() {
            Some(expected) if expected == line => {}
            Some(expected) => return Err(differs(index, expected, line)),
            None => return Err(format!("record {index}: live evidence ends before it")),
        }
    }
    match live_lines.next() {
        Some(_) => Err(format!(
            "record {}: replay ends before the live evidence",
            replayed.len()
        )),
        None => Ok(()),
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
