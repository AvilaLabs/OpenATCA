//! What the log's writer and its session tell of the file being written, one of the several a log may be
//! in ([`crate::input_log_set`], OA-REG-076).

use super::{Durable, InputLogWriter, InputSide, LogInput, LogWriteError, SessionLog};
use crate::durable_sync::SyncWriter;
use crate::input_log_set::NextHeader;
use std::io::Write;
use std::sync::Arc;

impl<W: Write> SessionLog<W> {
    /// The session's log over `log`, which has its header.
    pub(super) fn over(log: InputLogWriter<W>) -> Self {
        Self {
            log,
            side: InputSide::none(),
            durable: None,
            prepare: None,
            take_write: None,
            set_queued: None,
            writer: None,
            drained: None,
            behind_shown: None,
            audit_ticket: None,
            notice_applied: Vec::new(),
            pump: None,
            wake: Arc::new(crate::loop_wake::LoopWake::new()),
            last_cutoff: None,
            rebuilding: None,
            stop: None,
            unlogged: 0,
            other: None,
        }
    }
}

impl<W: Durable> SessionLog<W> {
    /// Tests: the seconds of the session the writer has not yet on disk.
    #[cfg(test)]
    pub(crate) fn behind_s(&self) -> u64 {
        self.writer.as_ref().map_or(0, |writer| writer.lag())
    }

    /// Tests: what the writer is doing now, for a failure that has to say it.
    #[cfg(test)]
    pub(crate) fn writer_now(&self) -> String {
        self.writer.as_ref().map_or_else(
            || "no writer".to_owned(),
            |writer| {
                format!(
                    "call running {:?}, {} bytes queued, {} seconds not on disk, {:?}",
                    writer.call_running_for(),
                    writer.queued_bytes(),
                    writer.lag(),
                    writer.pacing()
                )
            },
        )
    }

    /// As [`SessionLog::durable`], for a log whose first file here is a later one of its set
    /// (OA-REG-156): it begins with `head`, the header of that file, and its records go on from
    /// `(sequence, tail)`, those of the files before it.
    pub(crate) fn later(
        mut sink: W,
        head: &[u8],
        (sequence, tail): (u64, [u8; 32]),
        (max_records, max_bytes): (u64, u64),
    ) -> Result<Self, LogWriteError> {
        sink.write_all(head)
            .map_err(|error| LogWriteError::Sink(error.to_string()))?;
        let mut session = Self::over(InputLogWriter {
            sink,
            next_sequence: sequence,
            tail,
            file_records: 0,
            bytes: head.len() as u64,
            earlier: 0,
            max_records,
            max_bytes,
            failures: 0,
            syncs: 0,
            sync_fallbacks: 0,
            closed: false,
        });
        session.durable = Some(W::make_durable);
        Ok(session)
    }
}

impl<W: Write> InputLogWriter<W> {
    /// The records from here on are taken for those of a new file; returns the records and bytes of
    /// the old one.
    pub(crate) fn begin_file(&mut self) -> (u64, u64) {
        let old = (self.file_records, self.bytes);
        self.earlier = self.earlier.saturating_add(self.bytes);
        (self.file_records, self.bytes) = (0, NextHeader::LENGTH);
        old
    }

    /// The new file was not made: the records since [`Self::begin_file`] are in the old one.
    pub(crate) fn stay_in_file(&mut self, (records, bytes): (u64, u64)) {
        self.file_records = self.file_records.saturating_add(records);
        // The header of the file that was not made is in no file.
        let after = self.bytes.saturating_sub(NextHeader::LENGTH);
        self.bytes = bytes.saturating_add(after);
        self.earlier = self.earlier.saturating_sub(bytes);
    }

    /// The bytes of the log over all its files, up to the end of the last record.
    pub fn position(&self) -> u64 {
        self.earlier.saturating_add(self.bytes)
    }

    /// `(records, record limit, bytes, byte limit)` of the file being written, for the fill monitor.
    pub fn fill(&self) -> (u64, u64, u64, u64) {
        (
            self.file_records,
            self.max_records,
            self.bytes,
            self.max_bytes,
        )
    }
}

impl<W: Write> SessionLog<W> {
    /// Whether the session is being rebuilt from an old log, or follows a live one.
    pub(crate) fn is_rebuilding(&self) -> bool {
        self.rebuilding.is_some()
    }

    /// Logs a record of the log's own at its close, which no session is there to apply. Whether it is in
    /// the log; a failure stops the log.
    pub(crate) fn log_at_close(&mut self, input: &LogInput) -> bool {
        let Err((error, logged)) = self.log_input(input) else {
            return true;
        };
        self.stop_logging(error.text());
        logged
    }

    /// The writer's clock, for a job that makes several calls on the disk.
    pub(crate) fn call_clock(&self) -> Option<crate::durable_sync::CallClock> {
        self.writer.as_ref().map(SyncWriter::call_clock)
    }
}
