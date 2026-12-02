//! Ordered, hash-chained log of every input the regional session consumes (shell). Each record
//! is appended before the input is applied ("log first, then apply"), carries its sequence
//! number and the digest of the record before it, and a session rebuilt from the log alone
//! reproduces the live session's frames. No signing here: the chain detects a flipped byte, a
//! dropped, duplicated or reordered record, and a log written for another adaptation, but not
//! truncation at a record boundary (a prefix of a log is a valid log) and not a forger who
//! recomputes the digests.
//!
//! Layout: `OAINLOG1` and the adaptation SHA-256, then records of `seq u64, kind u8,
//! len u32, body, previous digest, own digest` (little endian). A record's digest is the SHA-256
//! of its bytes up to and including `previous`; the first record's `previous` is the SHA-256 of
//! the 40 header bytes.

use crate::input_log_codec::{
    decode_batch, decode_identity, encode_batch, encode_identity, CodecError, Dec, Enc,
};
use crate::runtime::{
    regional_adaptation_sha256, regional_clear_selection, regional_console_overlay,
    regional_deselect, regional_pixels, regional_select, regional_step_optional, regional_take_arm,
    regional_take_cancel, regional_take_confirm, regional_take_expire, RegionalFrame,
    RegionalRuntime,
};
use crate::session::RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT;
use crate::ReceiptBatch;
use oa_display::interaction::FlightIdentity;
use std::io::Write;

const MAGIC: &[u8; 8] = b"OAINLOG1";
const HEADER_BYTES: usize = 40;
/// Bytes of a record around its body: sequence, kind, length, previous digest, own digest.
const RECORD_FRAME_BYTES: usize = 8 + 1 + 4 + 32 + 32;
/// Largest record body: a recorded-hour cutoff is 8,192 events of under 600 bytes each.
pub const MAX_RECORD_BODY_BYTES: usize = 8 * 1024 * 1024;
/// Console text is at most 128 bytes (runtime bound); the log refuses more.
const MAX_CONSOLE_BYTES: usize = 128;

/// One input the session consumes, in the form it is logged.
// A7.2: cold enum, size guard waived; one per record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogInput {
    /// One clock/input cutoff: surveillance, flight data, route and controller-entry events.
    Step(ReceiptBatch),
    Select {
        address: u32,
        generation: u32,
        identity: Option<FlightIdentity>,
    },
    Deselect,
    ClearSelection,
    Console(String),
    TakeArm {
        identity: FlightIdentity,
        generation: u32,
        unit: u32,
        now_micros: u64,
    },
    TakeConfirm {
        now_micros: u64,
    },
    TakeExpire {
        now_micros: u64,
    },
    TakeCancel,
}

fn encode_input(input: &LogInput) -> Result<(u8, Vec<u8>), CodecError> {
    let mut enc = Enc::new();
    let kind = match input {
        LogInput::Step(batch) => {
            encode_batch(&mut enc, batch)?;
            1
        }
        LogInput::Select {
            address,
            generation,
            identity,
        } => {
            enc.u32(*address);
            enc.u32(*generation);
            enc.bool(identity.is_some());
            if let Some(identity) = identity {
                encode_identity(&mut enc, identity);
            }
            2
        }
        LogInput::Deselect => 3,
        LogInput::ClearSelection => 4,
        LogInput::Console(text) => {
            if text.len() > MAX_CONSOLE_BYTES {
                return Err(CodecError::BadValue("console text length"));
            }
            enc.raw(text.as_bytes());
            5
        }
        LogInput::TakeArm {
            identity,
            generation,
            unit,
            now_micros,
        } => {
            encode_identity(&mut enc, identity);
            enc.u32(*generation);
            enc.u32(*unit);
            enc.u64(*now_micros);
            6
        }
        LogInput::TakeConfirm { now_micros } => {
            enc.u64(*now_micros);
            7
        }
        LogInput::TakeExpire { now_micros } => {
            enc.u64(*now_micros);
            8
        }
        LogInput::TakeCancel => 9,
    };
    Ok((kind, enc.bytes))
}

fn decode_input(kind: u8, body: &[u8]) -> Result<LogInput, CodecError> {
    let mut dec = Dec::new(body);
    let input = match kind {
        1 => LogInput::Step(decode_batch(
            &mut dec,
            RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT,
        )?),
        2 => {
            let address = dec.u32()?;
            let generation = dec.u32()?;
            let identity = if dec.bool()? {
                Some(decode_identity(&mut dec)?)
            } else {
                None
            };
            LogInput::Select {
                address,
                generation,
                identity,
            }
        }
        3 => LogInput::Deselect,
        4 => LogInput::ClearSelection,
        5 => {
            if body.len() > MAX_CONSOLE_BYTES {
                return Err(CodecError::BadValue("console text length"));
            }
            let text = dec.rest(body.len())?;
            let text =
                std::str::from_utf8(text).map_err(|_| CodecError::BadValue("console text"))?;
            LogInput::Console(text.to_owned())
        }
        6 => LogInput::TakeArm {
            identity: decode_identity(&mut dec)?,
            generation: dec.u32()?,
            unit: dec.u32()?,
            now_micros: dec.u64()?,
        },
        7 => LogInput::TakeConfirm {
            now_micros: dec.u64()?,
        },
        8 => LogInput::TakeExpire {
            now_micros: dec.u64()?,
        },
        9 => LogInput::TakeCancel,
        _ => return Err(CodecError::UnknownTag("input", kind)),
    };
    dec.finish()?;
    Ok(input)
}

/// Why the log refused an append.
// A7.2: cold enum, size guard waived; one per refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogWriteError {
    /// The record or byte bound is reached; nothing was written.
    Full,
    /// The sink failed. The tail may be torn; the log is closed.
    Sink(String),
    /// The input has no log form (over a bound).
    Encode(CodecError),
    /// An earlier append failed; the log is closed so no input can be silently missing.
    Closed,
}

impl LogWriteError {
    pub fn text(&self) -> String {
        match self {
            Self::Full => "input log full".into(),
            Self::Sink(why) => format!("input log write failed: {why}"),
            Self::Encode(error) => format!("input not loggable: {}", error.text()),
            Self::Closed => "input log closed after an earlier failure".into(),
        }
    }
}

fn header(adaptation: &[u8; 32]) -> [u8; HEADER_BYTES] {
    let mut out = [0u8; HEADER_BYTES];
    out.iter_mut()
        .zip(MAGIC.iter().chain(adaptation.iter()))
        .for_each(|(slot, byte)| *slot = *byte);
    out
}

/// Bounded appender. Every failure is counted; after one the log is closed and every append is
/// refused, so the session can never apply an input the log does not hold.
// A7.2: cold struct, size guard waived; one per session.
pub struct InputLogWriter<W: Write> {
    sink: W,
    next_sequence: u64,
    tail: [u8; 32],
    bytes: u64,
    max_records: u64,
    max_bytes: u64,
    failures: u64,
    closed: bool,
}

impl<W: Write> InputLogWriter<W> {
    /// Writes the header for `adaptation` and starts the chain.
    pub fn new(
        mut sink: W,
        adaptation: [u8; 32],
        max_records: u64,
        max_bytes: u64,
    ) -> Result<Self, LogWriteError> {
        let head = header(&adaptation);
        sink.write_all(&head)
            .map_err(|error| LogWriteError::Sink(error.to_string()))?;
        Ok(Self {
            sink,
            next_sequence: 0,
            tail: oa_sha256::sha256(&head),
            bytes: HEADER_BYTES as u64,
            max_records,
            max_bytes,
            failures: 0,
            closed: false,
        })
    }

    /// Appends one record and returns its sequence number.
    pub fn append(&mut self, input: &LogInput) -> Result<u64, LogWriteError> {
        let result = self.try_append(input);
        if result.is_err() {
            self.failures = self.failures.saturating_add(1);
        }
        result
    }

    fn try_append(&mut self, input: &LogInput) -> Result<u64, LogWriteError> {
        if self.closed {
            return Err(LogWriteError::Closed);
        }
        let (kind, body) = encode_input(input).map_err(LogWriteError::Encode)?;
        if body.len() > MAX_RECORD_BODY_BYTES {
            return Err(LogWriteError::Encode(CodecError::BadValue("record body")));
        }
        let size = (RECORD_FRAME_BYTES + body.len()) as u64;
        if self.next_sequence >= self.max_records
            || self.bytes.saturating_add(size) > self.max_bytes
        {
            self.closed = true;
            return Err(LogWriteError::Full);
        }
        let mut record = Vec::with_capacity(RECORD_FRAME_BYTES + body.len());
        record.extend_from_slice(&self.next_sequence.to_le_bytes());
        record.push(kind);
        record.extend_from_slice(&(body.len() as u32).to_le_bytes());
        record.extend_from_slice(&body);
        record.extend_from_slice(&self.tail);
        let digest = oa_sha256::sha256(&record);
        record.extend_from_slice(&digest);
        if let Err(error) = self.sink.write_all(&record) {
            self.closed = true;
            return Err(LogWriteError::Sink(error.to_string()));
        }
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.bytes += size;
        self.tail = digest;
        Ok(sequence)
    }

    /// Flushes the sink; a failure is counted and closes the log.
    pub fn flush(&mut self) -> Result<(), LogWriteError> {
        self.sink.flush().map_err(|error| {
            self.closed = true;
            self.failures = self.failures.saturating_add(1);
            LogWriteError::Sink(error.to_string())
        })
    }

    pub fn records(&self) -> u64 {
        self.next_sequence
    }

    pub fn failures(&self) -> u64 {
        self.failures
    }

    /// Digest of the last record (the chain tail), for a checkpoint or a second node to compare.
    pub fn tail(&self) -> [u8; 32] {
        self.tail
    }

    pub fn into_inner(self) -> W {
        self.sink
    }
}

/// The exact record at which a log was refused, and why.
// A7.2: cold struct, size guard waived; one per refused log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogFault {
    /// Sequence number the reader expected at the faulty record (its position in the log).
    pub record: u64,
    pub reason: String,
}

fn fault(record: u64, reason: impl Into<String>) -> LogFault {
    LogFault {
        record,
        reason: reason.into(),
    }
}

/// Verifies and yields records one at a time.
pub struct LogReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    next_sequence: u64,
    tail: [u8; 32],
}

impl<'a> LogReader<'a> {
    /// Checks the header against `adaptation`: a log written for another adaptation is refused.
    pub fn new(bytes: &'a [u8], adaptation: &[u8; 32]) -> Result<Self, LogFault> {
        let head = header(adaptation);
        match bytes.get(..HEADER_BYTES) {
            Some(found) if found.starts_with(MAGIC) => {
                if found != head.as_slice() {
                    return Err(fault(0, "log was written for a different adaptation"));
                }
            }
            _ => return Err(fault(0, "missing or wrong log header")),
        }
        Ok(Self {
            bytes,
            pos: HEADER_BYTES,
            next_sequence: 0,
            tail: oa_sha256::sha256(&head),
        })
    }

    /// The next verified record, or `None` at a clean end.
    pub fn next_record(&mut self) -> Result<Option<(u64, LogInput)>, LogFault> {
        if self.pos == self.bytes.len() {
            return Ok(None);
        }
        let at = self.next_sequence;
        let rest = self.bytes.get(self.pos..).unwrap_or(&[]);
        let mut dec = Dec::new(rest);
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
        let body = dec
            .rest(len)
            .map_err(|_| fault(at, "truncated record body"))?;
        let previous: [u8; 32] = dec.arr().map_err(|_| fault(at, "truncated record"))?;
        let digest: [u8; 32] = dec.arr().map_err(|_| fault(at, "truncated record"))?;
        let used = RECORD_FRAME_BYTES + len;
        let signed = rest.get(..used - 32).unwrap_or(&[]);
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
        let input = decode_input(kind, body)
            .map_err(|error| fault(at, format!("record body: {}", error.text())))?;
        self.pos += used;
        self.next_sequence += 1;
        self.tail = digest;
        Ok(Some((at, input)))
    }

    pub fn tail(&self) -> [u8; 32] {
        self.tail
    }
}

/// What one input produced, reduced to digests so two sessions compare without holding frames.
// A7.2: cold enum, size guard waived; one per input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    Frame {
        sequence: u64,
        frame: [u8; 32],
        pixels: [u8; 32],
        state: [u8; 32],
        alerts: [u8; 32],
    },
    /// The cutoff published no frame (source-only phase candidates).
    NoFrame,
    /// Digest of the redrawn control layer.
    Control([u8; 32]),
    /// The input was refused; the text is the refusal reason.
    Refused(String),
    /// Result of a take-state command, as text.
    Take(String),
}

/// One applied input: its evidence, and the frame when it published one.
// A7.2: cold struct, size guard waived; one per input.
pub struct Applied {
    pub evidence: Evidence,
    pub frame: Option<Box<RegionalFrame>>,
}

fn frame_evidence(runtime: &RegionalRuntime, frame: &RegionalFrame) -> Evidence {
    let pixels = regional_pixels(runtime)
        .map(oa_sha256::sha256)
        .unwrap_or([0; 32]);
    Evidence::Frame {
        sequence: frame.sequence,
        frame: frame.surveillance.frame_sha256,
        pixels,
        state: oa_sha256::sha256(format!("{frame:?}").as_bytes()),
        alerts: oa_sha256::sha256(format!("{:?}", frame.surveillance.ca_open).as_bytes()),
    }
}

fn control_evidence(result: Result<[u8; 32], String>) -> Applied {
    let evidence = match result {
        Ok(digest) => Evidence::Control(digest),
        Err(reason) => Evidence::Refused(reason),
    };
    Applied {
        evidence,
        frame: None,
    }
}

/// Applies one input. The live session and the replay both call this, so they cannot differ in
/// how an input is applied.
pub fn apply_input(runtime: &mut RegionalRuntime, input: &LogInput) -> Applied {
    match input {
        LogInput::Step(batch) => match regional_step_optional(runtime, batch) {
            Ok(Some(frame)) => Applied {
                evidence: frame_evidence(runtime, &frame),
                frame: Some(Box::new(frame)),
            },
            Ok(None) => Applied {
                evidence: Evidence::NoFrame,
                frame: None,
            },
            Err(reason) => Applied {
                evidence: Evidence::Refused(reason),
                frame: None,
            },
        },
        LogInput::Select {
            address,
            generation,
            identity,
        } => control_evidence(regional_select(runtime, *address, *generation, *identity)),
        LogInput::Deselect => control_evidence(regional_deselect(runtime)),
        LogInput::ClearSelection => control_evidence(regional_clear_selection(runtime)),
        LogInput::Console(text) => control_evidence(regional_console_overlay(runtime, text)),
        LogInput::TakeArm {
            identity,
            generation,
            unit,
            now_micros,
        } => {
            regional_take_arm(runtime, *identity, *generation, *unit, *now_micros);
            take_evidence("armed".into())
        }
        LogInput::TakeConfirm { now_micros } => {
            take_evidence(format!("{:?}", regional_take_confirm(runtime, *now_micros)))
        }
        LogInput::TakeExpire { now_micros } => {
            take_evidence(format!("{:?}", regional_take_expire(runtime, *now_micros)))
        }
        LogInput::TakeCancel => take_evidence(format!("{}", regional_take_cancel(runtime))),
    }
}

fn take_evidence(text: String) -> Applied {
    Applied {
        evidence: Evidence::Take(text),
        frame: None,
    }
}

/// A runtime whose every input is logged before it is applied.
// A7.2: cold struct, size guard waived; one per session.
pub struct LoggedSession<W: Write> {
    pub runtime: RegionalRuntime,
    log: InputLogWriter<W>,
}

impl<W: Write> LoggedSession<W> {
    pub fn new(
        runtime: RegionalRuntime,
        sink: W,
        max_records: u64,
        max_bytes: u64,
    ) -> Result<Self, LogWriteError> {
        let log = InputLogWriter::new(
            sink,
            regional_adaptation_sha256(&runtime),
            max_records,
            max_bytes,
        )?;
        Ok(Self { runtime, log })
    }

    /// Logs `input`, then applies it. A log failure leaves the runtime untouched and is returned;
    /// the log stays closed, so the session takes no further input (rebuild from the log).
    pub fn apply(&mut self, input: &LogInput) -> Result<Applied, LogWriteError> {
        self.log.append(input)?;
        Ok(apply_input(&mut self.runtime, input))
    }

    pub fn log(&self) -> &InputLogWriter<W> {
        &self.log
    }

    pub fn log_mut(&mut self) -> &mut InputLogWriter<W> {
        &mut self.log
    }

    pub fn into_log(self) -> InputLogWriter<W> {
        self.log
    }
}

/// Builds the evidence of a fresh runtime from the log alone. Stops at the first faulty record
/// with its position and reason; evidence of the records before it is not returned.
pub fn replay_log(runtime: &mut RegionalRuntime, bytes: &[u8]) -> Result<Vec<Evidence>, LogFault> {
    let adaptation = regional_adaptation_sha256(runtime);
    let mut reader = LogReader::new(bytes, &adaptation)?;
    let mut out = Vec::new();
    while let Some((_, input)) = reader.next_record()? {
        out.push(apply_input(runtime, &input).evidence);
    }
    Ok(out)
}
