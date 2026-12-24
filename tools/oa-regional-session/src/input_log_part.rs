//! What the log's writer and its session tell of the file being written, one of the several a log may be
//! in ([`crate::input_log_set`], OA-REG-076).

use super::{InputLogWriter, LogInput, SessionLog, HEADER_BYTES};
use crate::durable_sync::SyncWriter;
use std::io::Write;

impl<W: Write> InputLogWriter<W> {
    /// The records from here on are taken for those of a new file; returns the records and bytes of
    /// the old one.
    pub(crate) fn begin_file(&mut self) -> (u64, u64) {
        let old = (self.file_records, self.bytes);
        (self.file_records, self.bytes) = (0, HEADER_BYTES as u64);
        old
    }

    /// The new file was not made: the records since [`Self::begin_file`] are in the old one.
    pub(crate) fn stay_in_file(&mut self, (records, bytes): (u64, u64)) {
        self.file_records = self.file_records.saturating_add(records);
        self.bytes = self.bytes.saturating_add(bytes);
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
