//! What is left of an input log after a crash (row w2-66, group commit; shell).
//!
//! With the group commit a frame can be shown before its record is durable, so a crash can leave
//! the log with records the disk never took and a torn last record. Recovery reads the log
//! without applying anything, keeps every record up to the last one whole and hash-linked to its
//! predecessor, and says where it stopped: the records, the bytes, and how many bytes after them
//! were cut. The original file is never changed; the whole-record prefix is written beside it.

use crate::input_log::{LogFault, StreamReader};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// What a log holds up to its last whole record.
// A7.2: cold struct, size guard waived; one per recovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogRecovery {
    /// Whole, verified records.
    pub records: u64,
    /// Bytes of the header and those records.
    pub whole_bytes: u64,
    /// Bytes that follow them: a torn record, or a record that does not verify.
    pub cut_bytes: u64,
    /// The chain digest after the last whole record.
    pub tail: [u8; 32],
    /// Why the bytes after the last whole record are cut, if any are.
    pub fault: Option<String>,
}

impl LogRecovery {
    /// The line that states where the log was recovered to: its durable watermark.
    pub fn line(&self) -> String {
        format!(
            "recovered\t{}\t{}\t{}\t{}",
            self.records,
            self.whole_bytes,
            self.cut_bytes,
            oa_sha256::to_hex(&self.tail)
        )
    }
}

/// Reads `source` (a whole log, `total` bytes long) and returns the prefix that verifies. `Err`
/// when the header is not a log's (nothing to recover) or the source cannot be read.
pub fn recover_prefix<R: Read>(mut source: R, total: u64) -> Result<LogRecovery, LogFault> {
    let mut head = [0u8; HEADER];
    let mut have = 0usize;
    while let Some(rest) = head.get_mut(have..).filter(|rest| !rest.is_empty()) {
        match source.read(rest) {
            Ok(0) => break,
            Ok(n) => have += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => {
                return Err(LogFault {
                    record: 0,
                    reason: format!("log read failed: {error}"),
                })
            }
        }
    }
    let mut adaptation = [0u8; 32];
    if let (Some(from), true) = (head.get(8..), have == HEADER) {
        adaptation.copy_from_slice(from);
    }
    let mut reader = StreamReader::new(std::io::Cursor::new(head).chain(source), &adaptation)?;
    let mut records = 0u64;
    let fault = loop {
        match reader.next_record() {
            Ok(Some(_)) => records += 1,
            Ok(None) => break None,
            Err(fault) => break Some(format!("record {}: {}", fault.record, fault.reason)),
        }
    };
    let whole_bytes = reader.consumed_bytes();
    Ok(LogRecovery {
        records,
        whole_bytes,
        cut_bytes: total.saturating_sub(whole_bytes),
        tail: reader.tail(),
        fault,
    })
}

const HEADER: usize = 40;

/// Recovers the log file at `path`: the whole-record prefix is written to `<path>.recovered` and
/// the line that states the watermark to `<path>.recovery`, both new files. The log itself is
/// left as the crash left it.
pub fn recover_log_file(path: &Path) -> Result<LogRecovery, String> {
    let recovery = {
        let (file, len) =
            oa_sealed::open_regular(path).map_err(|error| format!("guarded input: {error}"))?;
        recover_prefix(std::io::BufReader::with_capacity(1 << 16, file), len)
            .map_err(|fault| crate::input_log_file::fault_text(&fault))?
    };
    let (file, _) =
        oa_sealed::open_regular(path).map_err(|error| format!("guarded input: {error}"))?;
    let mut out = crate::input_log_file::create_new(&beside(path, "recovered"))?;
    let mut source = std::io::BufReader::with_capacity(1 << 16, file).take(recovery.whole_bytes);
    std::io::copy(&mut source, &mut out)
        .and_then(|_| out.sync_all())
        .map_err(|error| format!("write the recovered log: {error}"))?;
    let mut line = crate::input_log_file::create_new(&beside(path, "recovery"))?;
    writeln!(line, "{}", recovery.line())
        .and_then(|()| line.sync_all())
        .map_err(|error| format!("write the recovery line: {error}"))?;
    Ok(recovery)
}

fn beside(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(extension);
    PathBuf::from(name)
}
