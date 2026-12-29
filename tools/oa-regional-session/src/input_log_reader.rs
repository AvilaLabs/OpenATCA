//! The reader of an input log ([`crate::input_log`]): verifies and yields its records one at a time,
//! across every file of the log ([`crate::input_log_set`]). Shell.

use crate::input_log::{
    decode_input, header, LogInput, HEADER_BYTES, MAGIC, MAGIC_V1, MAX_RECORD_BODY_BYTES,
    RECORD_FRAME_BYTES, RECORD_HEAD_BYTES,
};
use crate::input_log_codec::Dec;
use crate::input_log_host::NODE_AFTER_START;
use crate::input_log_set::{
    goes_on_digest, LogSource, NextHeader, FILES_REFUSED, NEXT_HEADER_BYTES, NEXT_MAGIC,
    NEXT_NOT_THERE,
};

/// The exact record at which a log was refused, and why.
// A7.2: cold struct, size guard waived; one per refused log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogFault {
    /// Sequence number the reader expected at the faulty record (its position in the log).
    pub record: u64,
    pub reason: String,
}

pub(crate) fn fault(record: u64, reason: impl Into<String>) -> LogFault {
    LogFault {
        record,
        reason: reason.into(),
    }
}

/// Verifies and yields records one at a time from any byte source, and goes on to the next file of the
/// log where one ends. The buffer is allocated once,
/// for the largest record the format holds, and a record that claims more is refused before a
/// byte of its body is read, so a log of any size replays in bounded memory.
// A7.2: cold struct, size guard waived; one per replay.
pub struct StreamReader<R: LogSource> {
    source: R,
    adaptation: [u8; 32],
    buffer: Vec<u8>,
    next_sequence: u64,
    tail: [u8; 32],
    /// Bytes of the header and the whole records read so far.
    consumed: u64,
    /// A cutoff was read: the start of the log is over.
    stepped: bool,
    /// The number of the file being read.
    file: u32,
    /// The log is of a training session, as its first record says.
    training: bool,
    /// The last record said that the log goes on in the next file, and none was there for it.
    going_on: bool,
}

/// Why a log with a training record anywhere but first is refused.
pub const TRAINING_NOT_FIRST: &str =
    "a training record is not the first record of the log; the log is refused";

/// How the reason of a record starts that is whole, with its hash right and its place in the chain,
/// and that this program cannot read: a later program wrote it. It is never a torn end.
pub const RECORD_NOT_KNOWN: &str =
    "a whole record this program does not know; use the program that wrote the log, or a later one";

/// What is past the end of a file of the log.
// A7.2: cold enum, size guard waived; one per file.
enum Past {
    /// The next file, which goes on from the last whole record.
    Entered,
    /// The next file, and before it the record that names it, which this file does not hold.
    Lost(u64, LogInput),
    Nothing,
}

/// A reader over bytes already in memory.
pub type LogReader<'a> = StreamReader<&'a [u8]>;

/// Fills `buf` from `source`; the count is below `buf.len()` only at the end of the source.
pub(crate) fn fill<R: std::io::Read>(source: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut have = 0usize;
    while let Some(rest) = buf.get_mut(have..).filter(|rest| !rest.is_empty()) {
        match source.read(rest) {
            Ok(0) => break,
            Ok(n) => have += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(have)
}

impl<R: LogSource> StreamReader<R> {
    /// Checks the header against `adaptation`: a log written for another adaptation is refused.
    pub fn new(source: R, adaptation: &[u8; 32]) -> Result<Self, LogFault> {
        let reader = Self::for_any(source)?;
        if reader.adaptation != *adaptation {
            return Err(fault(0, "log was written for a different adaptation"));
        }
        Ok(reader)
    }

    /// A reader for whatever adaptation the header names.
    pub(crate) fn for_any(mut source: R) -> Result<Self, LogFault> {
        let mut head = [0u8; HEADER_BYTES];
        let have = fill(&mut source, &mut head)
            .map_err(|error| fault(0, format!("log read failed: {error}")))?;
        let found = head.get(..have).unwrap_or(&[]);
        let adaptation = match found.strip_prefix(MAGIC).map(<[u8; 32]>::try_from) {
            Some(Ok(adaptation)) => adaptation,
            _ if found.starts_with(MAGIC_V1) => return Err(fault(
                0,
                "log format OAINLOG1 is refused: it holds no clock stamp for entry audit records",
            )),
            _ if found.starts_with(NEXT_MAGIC) => {
                return Err(fault(
                    0,
                    "this file goes on from another; give the first file of the log",
                ))
            }
            _ => return Err(fault(0, "missing or wrong log header")),
        };
        Ok(Self {
            source,
            adaptation,
            buffer: vec![0u8; RECORD_FRAME_BYTES + MAX_RECORD_BODY_BYTES],
            next_sequence: 0,
            tail: oa_sha256::sha256(&header(&adaptation)),
            consumed: HEADER_BYTES as u64,
            stepped: false,
            file: 0,
            training: false,
            going_on: false,
        })
    }

    /// A reader that begins with a later file of a log for `adaptation`: `source` is at the start of
    /// the file `header` is of, and its records go on from the place that header names (OA-REG-156).
    pub(crate) fn from_file(
        mut source: R,
        adaptation: &[u8; 32],
        header: &NextHeader,
    ) -> Result<Self, LogFault> {
        let at = header.sequence;
        let mut head = [0u8; NEXT_HEADER_BYTES];
        let have = fill(&mut source, &mut head)
            .map_err(|error| fault(at, format!("log read failed: {error}")))?;
        let found = head
            .get(..have)
            .and_then(|head| NextHeader::parse(head, adaptation));
        if found != Some(*header) {
            let why = format!("{FILES_REFUSED}the header of file {} changed", header.file);
            return Err(fault(at, why));
        }
        Ok(Self {
            source,
            adaptation: *adaptation,
            buffer: vec![0u8; RECORD_FRAME_BYTES + MAX_RECORD_BODY_BYTES],
            next_sequence: at,
            tail: header.previous,
            consumed: NEXT_HEADER_BYTES as u64,
            stepped: true,
            file: header.file,
            training: header.training,
            going_on: false,
        })
    }

    /// Bytes of the headers and the whole, verified records read so far.
    pub fn consumed_bytes(&self) -> u64 {
        self.consumed
    }

    /// The most bytes the reader holds for a record, however large the log.
    pub fn buffer_bytes(&self) -> usize {
        self.buffer.len()
    }

    /// The next verified record, or `None` at a clean end (a record boundary of the last file).
    pub fn next_record(&mut self) -> Result<Option<(u64, LogInput)>, LogFault> {
        loop {
            let read = self.read_record();
            match &read {
                Ok(Some((_, LogInput::GoesOn))) => self.go_on()?,
                Ok(Some(_)) => self.going_on = false,
                Err(fault) if !fault.reason.starts_with("truncated") => {}
                _ => match self.past_the_end()? {
                    Past::Entered => continue,
                    Past::Lost(at, input) => return Ok(Some((at, input))),
                    Past::Nothing if self.going_on && read.is_ok() => {
                        return Err(fault(
                            self.next_sequence,
                            format!("{NEXT_NOT_THERE} (file {})", self.file.saturating_add(1)),
                        ))
                    }
                    Past::Nothing => {}
                },
            }
            return read;
        }
    }

    /// After the record that the log goes on: to the next file if its header names the record. If it
    /// does not, or there is none, the file could not be made and this one goes on. The record is whole
    /// and is given; what is wrong with a next file is met again, and refused, where this one ends.
    fn go_on(&mut self) -> Result<(), LogFault> {
        let here = (self.next_sequence, self.tail);
        self.going_on = match self.next_header() {
            Ok(Some(header)) if (header.sequence, header.previous) == here => {
                self.enter()?;
                false
            }
            _ => true,
        };
        Ok(())
    }

    /// Where a file ends with no record that the log goes on, whole or in a torn record: the session
    /// may have been taken up in the next file after a crash, or have made that file and lost the
    /// record. Any other next file is refused.
    fn past_the_end(&mut self) -> Result<Past, LogFault> {
        let (at, next) = (self.next_sequence, self.file.saturating_add(1));
        let Some(header) = self.next_header()? else {
            return Ok(Past::Nothing);
        };
        let place = (header.sequence, header.previous);
        if place == (at, self.tail) {
            self.enter()?;
            return Ok(Past::Entered);
        }
        let lost = goes_on_digest(at, &self.tail);
        if place == (at.saturating_add(1), lost) {
            self.enter()?;
            (self.next_sequence, self.tail) = place;
            return Ok(Past::Lost(at, LogInput::GoesOn));
        }
        let why = format!(
            "{FILES_REFUSED}file {next} goes on at record {}, and file {} ends before record {at}{}",
            header.sequence,
            self.file,
            self.source.elsewhere()
        );
        Err(fault(at, why))
    }

    /// The header of the next file, checked against this log; `None` when there is no such file.
    fn next_header(&mut self) -> Result<Option<NextHeader>, LogFault> {
        let (at, next) = (self.next_sequence, self.file.saturating_add(1));
        let head = match self.source.next_head() {
            Ok(None) => return Ok(None),
            Ok(Some(head)) => head,
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                let elsewhere = self.source.elsewhere();
                return Err(fault(at, format!("{FILES_REFUSED}{error}{elsewhere}")));
            }
            Err(error) => return Err(fault(at, format!("log read failed: {error}"))),
        };
        match NextHeader::parse(&head, &self.adaptation) {
            Some(header) if (header.file, header.training) == (next, self.training) => {
                Ok(Some(header))
            }
            _ => {
                let elsewhere = self.source.elsewhere();
                let why = format!(
                    "{FILES_REFUSED}the header of file {next} is not of this log{elsewhere}"
                );
                Err(fault(at, why))
            }
        }
    }

    /// Goes to the next file, whose header has been checked.
    fn enter(&mut self) -> Result<(), LogFault> {
        let at = self.next_sequence;
        let mut head = [0u8; NEXT_HEADER_BYTES];
        let entered = self.source.enter_next();
        let read = entered.and_then(|()| fill(&mut self.source, &mut head));
        read.map_err(|error| fault(at, format!("log read failed: {error}")))?;
        self.file = self.file.saturating_add(1);
        self.consumed = self.consumed.saturating_add(NEXT_HEADER_BYTES as u64);
        Ok(())
    }

    /// The next verified record of the file being read, or `None` at its clean end.
    fn read_record(&mut self) -> Result<Option<(u64, LogInput)>, LogFault> {
        let at = self.next_sequence;
        let Some((kind, body_end, digest)) = self.read_frame()? else {
            return Ok(None);
        };
        let body = self.buffer.get(RECORD_HEAD_BYTES..body_end).unwrap_or(&[]);
        let input = decode_input(kind, body).map_err(|error| {
            let why = error.text();
            fault(at, format!("{RECORD_NOT_KNOWN} (kind {kind}: {why})"))
        })?;
        // The mode of a training session is the first record of its log or it is nowhere
        // (OA-TRN-001): every reader of a log comes through here, so none takes one later.
        if at != 0 && matches!(input, LogInput::Training) {
            return Err(fault(at, TRAINING_NOT_FIRST));
        }
        // What is shed first is fixed before the first frame (OA-REG-131).
        if self.stepped && matches!(input, LogInput::Node) {
            return Err(fault(at, NODE_AFTER_START));
        }
        self.stepped |= matches!(input, LogInput::Step { .. });
        self.training |= matches!(input, LogInput::Training);
        self.passed(body_end, digest);
        Ok(Some((at, input)))
    }

    /// Passes the records before `sequence`, all of them in the file being read, without reading
    /// what they hold: the frame, digest and place of each are checked (OA-REG-156).
    pub(crate) fn skip_to(&mut self, sequence: u64) -> Result<(), LogFault> {
        while self.next_sequence < sequence {
            let Some((_, body_end, digest)) = self.read_frame()? else {
                let why = "truncated: the log ends before the state's place";
                return Err(fault(self.next_sequence, why));
            };
            self.stepped = true;
            self.passed(body_end, digest);
        }
        Ok(())
    }

    /// The record just read is behind the reader.
    fn passed(&mut self, body_end: usize, digest: [u8; 32]) {
        self.next_sequence += 1;
        self.tail = digest;
        let used = body_end - RECORD_HEAD_BYTES + RECORD_FRAME_BYTES;
        self.consumed = self.consumed.saturating_add(used as u64);
    }

    /// Reads the next record of the file into the buffer and checks it: its kind, where its body
    /// ends and its digest; `None` at the file's clean end.
    fn read_frame(&mut self) -> Result<Option<(u8, usize, [u8; 32])>, LogFault> {
        let at = self.next_sequence;
        let read_fault = |error: std::io::Error| fault(at, format!("log read failed: {error}"));
        let Some(head) = self.buffer.get_mut(..RECORD_HEAD_BYTES) else {
            return Err(fault(at, "record buffer"));
        };
        match fill(&mut self.source, head).map_err(read_fault)? {
            0 => return Ok(None),
            RECORD_HEAD_BYTES => {}
            _ => return Err(fault(at, "truncated record header")),
        }
        let mut dec = Dec::new(&self.buffer);
        let sequence = dec
            .u64()
            .map_err(|_| fault(at, "truncated record header"))?;
        let kind = dec.u8().map_err(|_| fault(at, "truncated record header"))?;
        let len = dec
            .u32()
            .map_err(|_| fault(at, "truncated record header"))? as usize;
        if len > MAX_RECORD_BODY_BYTES {
            return Err(fault(at, "record length over bound"));
        }
        let body_end = RECORD_HEAD_BYTES + len;
        let used = RECORD_FRAME_BYTES + len;
        let body = self
            .buffer
            .get_mut(RECORD_HEAD_BYTES..body_end)
            .ok_or_else(|| fault(at, "record buffer"))?;
        if fill(&mut self.source, body).map_err(read_fault)? != len {
            return Err(fault(at, "truncated record body"));
        }
        let digests = self
            .buffer
            .get_mut(body_end..used)
            .ok_or_else(|| fault(at, "record buffer"))?;
        if fill(&mut self.source, digests).map_err(read_fault)? != 64 {
            return Err(fault(at, "truncated record"));
        }
        let record = self.buffer.get(..used).unwrap_or(&[]);
        let signed = record.get(..used - 32).unwrap_or(&[]);
        let previous: [u8; 32] = record
            .get(body_end..body_end + 32)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| fault(at, "truncated record"))?;
        let digest: [u8; 32] = record
            .get(body_end + 32..used)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| fault(at, "truncated record"))?;
        if oa_sha256::sha256(signed) != digest {
            return Err(fault(at, "record digest mismatch (record altered)"));
        }
        if sequence != at {
            return Err(fault(
                at,
                format!("sequence {sequence} where {at} was expected (record dropped, duplicated or reordered)"),
            ));
        }
        if previous != self.tail {
            return Err(fault(at, "previous-record digest does not match the chain"));
        }
        Ok(Some((kind, body_end, digest)))
    }

    pub fn tail(&self) -> [u8; 32] {
        self.tail
    }
}
