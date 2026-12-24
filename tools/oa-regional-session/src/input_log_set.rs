//! One log in several files (OA-REG-076). Shell.
//!
//! A log goes on in a new file before the first reaches its limit. The files are `<log>`,
//! `<log>.000001`, `<log>.000002` and so on, each with its evidence beside it, and are read as one
//! log: the sequence and the chain run on from one to the next.
//!
//! The next file is made first, with its whole header and under its own name, and then the old one
//! gets the record that says the log goes on in it ([`LogInput::GoesOn`]). So a reader that meets the
//! record looks once: a file is there whose header names the record, or it could not be made and the
//! old file goes on. The header of a file after the first is `OAINLOG3`, the adaptation, the number of
//! the file, whether the session is a training session, the sequence of its first record and the digest
//! of the record before that one.

use crate::input_log::{done_evidence, framed_record, Applied, LogInput};
use crate::input_log_codec::{CodecError, Dec, Enc};
use crate::input_log_file::{evidence_path, open_one, OneFile};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// The record kind of [`LogInput::GoesOn`].
pub(crate) const KIND: u8 = 60;
/// The form of the record that says the log goes on in the next file, the one byte of its body.
const GOES_ON: u8 = 1;

/// The format name of a file after the first.
pub(crate) const NEXT_MAGIC: &[u8; 8] = b"OAINLOG3";
/// Bytes of the header of a file after the first.
pub(crate) const NEXT_HEADER_BYTES: usize = 8 + 32 + 4 + 1 + 8 + 32;

/// How the reason of a fault starts when the files of a log do not go together. It is never a torn end.
pub const FILES_REFUSED: &str = "the files of the log do not go together: ";
/// How the reason starts when a log ends in the record that it goes on and the file is not there.
pub const NEXT_NOT_THERE: &str = "truncated: the log goes on in a file that is not there";

/// The name of file `number` of the log at `log`, whose first file, number 0, is `log` itself.
pub fn numbered(log: &Path, number: u32) -> PathBuf {
    if number == 0 {
        return log.to_owned();
    }
    let mut name = log.as_os_str().to_owned();
    name.push(format!(".{number:06}"));
    PathBuf::from(name)
}

pub(crate) fn encode(enc: &mut Enc) -> u8 {
    enc.u8(GOES_ON);
    KIND
}

pub(crate) fn decode(dec: &mut Dec<'_>) -> Result<LogInput, CodecError> {
    match dec.u8()? {
        GOES_ON => Ok(LogInput::GoesOn),
        _ => Err(CodecError::BadValue("log file")),
    }
}

/// The session is not touched: the record is about the log. It names no file, as a second engine that
/// writes the same records to a log of its own may have made another number of files.
pub(crate) fn apply() -> Applied {
    done_evidence(Ok("log goes on".to_owned()))
}

/// The digest of the record at `sequence`, after one of digest `previous`, that says the log goes on.
pub(crate) fn goes_on_digest(sequence: u64, previous: &[u8; 32]) -> [u8; 32] {
    let mut body = Enc::new();
    let kind = encode(&mut body);
    framed_record(sequence, kind, &body.bytes, previous).1
}

/// What the header of a file after the first says beside the format and the adaptation.
// A7.2: cold struct, size guard waived; one per file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NextHeader {
    pub(crate) file: u32,
    pub(crate) training: bool,
    /// The sequence of the file's first record.
    pub(crate) sequence: u64,
    /// The digest of the record before it.
    pub(crate) previous: [u8; 32],
}

impl NextHeader {
    /// `None` for bytes that are not the whole header of a file after the first of a log for
    /// `adaptation`.
    pub(crate) fn parse(head: &[u8], adaptation: &[u8; 32]) -> Option<Self> {
        let mut dec = Dec::new(head.strip_prefix(NEXT_MAGIC)?.strip_prefix(adaptation)?);
        let header = Self {
            file: dec.u32().ok()?,
            training: dec.bool().ok()?,
            sequence: dec.u64().ok()?,
            previous: dec.rest(32).ok()?.try_into().ok()?,
        };
        dec.finish().ok()?;
        Some(header)
    }
}

/// Where a reader gets the bytes of a log.
pub trait LogSource: Read {
    /// The files of the log; `None` for one that is not in files, or whose reader takes only one.
    fn files(&mut self) -> Option<&mut LogFiles> {
        None
    }
}

impl LogSource for &[u8] {}

/// The files of the log at one path, read from the first on. A file ends the read; the reader of the
/// log checks the next one against where it is and goes to it with [`Self::enter`].
// A7.2: cold struct, size guard waived; one per reader of a log.
pub struct LogFiles {
    log: PathBuf,
    current: OneFile,
}

impl LogFiles {
    pub(crate) fn open(log: &Path) -> io::Result<Self> {
        Ok(Self {
            log: log.to_owned(),
            current: open_one(log)?,
        })
    }

    /// The first bytes of file `number`, at most a header's; `None` when there is no such file.
    pub(crate) fn head_of(&self, number: u32) -> io::Result<Option<Vec<u8>>> {
        let Some(file) = there(open_one(&numbered(&self.log, number)))? else {
            return Ok(None);
        };
        let mut head = Vec::with_capacity(NEXT_HEADER_BYTES);
        file.take(NEXT_HEADER_BYTES as u64).read_to_end(&mut head)?;
        Ok(Some(head))
    }

    /// Goes on reading at the first record of file `number`.
    pub(crate) fn enter(&mut self, number: u32) -> io::Result<()> {
        self.current = open_one(&numbered(&self.log, number))?;
        self.current.read_exact(&mut [0u8; NEXT_HEADER_BYTES])
    }

    /// Whether the folder has a file of the log with a number above `number`.
    pub(crate) fn has_after(&self, number: u32) -> io::Result<bool> {
        let folder = self.log.parent().filter(|p| !p.as_os_str().is_empty());
        let folder = folder.unwrap_or_else(|| Path::new("."));
        let first = self.log.file_name().unwrap_or_default().to_string_lossy();
        // seal-allow: names beside a log the guard opened; opens nothing
        for entry in std::fs::read_dir(folder)? {
            let name = entry?.file_name();
            let digits = name.to_str().and_then(|name| {
                let digits = name.strip_prefix(&*first)?.strip_prefix('.')?;
                (digits.len() >= 6).then_some(digits)
            });
            if digits
                .and_then(|d| d.parse().ok())
                .is_some_and(|n: u32| n > number)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The bytes of every file of the log, in turn, until a number is not there.
    pub(crate) fn total_bytes(&self) -> io::Result<u64> {
        let mut total = 0u64;
        for number in 0.. {
            let path = numbered(&self.log, number);
            let Some((_, bytes)) = there(oa_sealed::open_regular(&path))? else {
                break;
            };
            total = total.saturating_add(bytes);
        }
        Ok(total)
    }
}

impl Read for LogFiles {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.current.read(buf)
    }
}

impl LogSource for LogFiles {
    fn files(&mut self) -> Option<&mut LogFiles> {
        Some(self)
    }
}

/// `None` for a file that is not there.
fn there<T>(opened: io::Result<T>) -> io::Result<Option<T>> {
    match opened {
        Ok(opened) => Ok(Some(opened)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The evidence files of a log, one after the other.
// A7.2: cold struct, size guard waived; one per comparison.
pub(crate) struct EvidenceFiles {
    /// The log the first is beside; `None` for a file that is not named as evidence is.
    log: Option<PathBuf>,
    number: u32,
    current: OneFile,
}

impl EvidenceFiles {
    pub(crate) fn open(first: &Path) -> io::Result<Self> {
        let log = first.with_extension("");
        Ok(Self {
            current: open_one(first)?,
            log: (evidence_path(&log) == first).then_some(log),
            number: 0,
        })
    }
}

impl Read for EvidenceFiles {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let read = self.current.read(buf)?;
            let Some(log) = self.log.as_ref().filter(|_| read == 0 && !buf.is_empty()) else {
                return Ok(read);
            };
            let next = self.number.saturating_add(1);
            let Some(file) = there(open_one(&evidence_path(&numbered(log, next))))? else {
                return Ok(0);
            };
            (self.current, self.number) = (file, next);
        }
    }
}

#[cfg(test)]
#[path = "input_log_set_tests.rs"]
mod tests;
