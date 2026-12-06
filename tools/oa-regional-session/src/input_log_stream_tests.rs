//! The streaming reader and the bounds the writer and the reader share: a log of any length
//! replays through a buffer sized by one record, a record claiming more than the format holds is
//! refused before it is read, and a log cut at any byte is a fault at its record or a clean end.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::entry_audit::Stamp;
use crate::input::parse_event_line;
use crate::input_log::{
    InputLogWriter, LogInput, StreamReader, MAX_RECORD_BODY_BYTES, RECORD_FRAME_BYTES,
};
use crate::ReceiptBatch;
use std::cell::RefCell;
use std::io::{Read, Write};
use std::rc::Rc;

const ADAPTATION: [u8; 32] = [3; 32];
const HEADER: usize = 40;

fn small(second: i64) -> LogInput {
    LogInput::Console(format!("INPUT {second}"))
}

fn log_of(inputs: &[LogInput]) -> Vec<u8> {
    let mut writer = InputLogWriter::new(Vec::new(), ADAPTATION, 1 << 20, 1 << 32).unwrap();
    for input in inputs {
        writer.append(input).unwrap();
    }
    writer.into_inner()
}

/// The product files a live session runs in: none may use a form that stops the session when the
/// log fails. Text up to each file's test module is scanned.
fn product_sources() -> Vec<(&'static str, &'static str)> {
    vec![
        ("cli.rs", include_str!("cli.rs")),
        ("operator.rs", include_str!("operator.rs")),
        ("main.rs", include_str!("main.rs")),
        ("commands.rs", include_str!("commands.rs")),
        ("runtime.rs", include_str!("runtime.rs")),
        (
            "session.rs",
            include_str!("../../oa-regional-input/src/session.rs"),
        ),
        (
            "recordings.rs",
            include_str!("../../oa-regional-input/src/recordings.rs"),
        ),
        (
            "recordings_cli.rs",
            include_str!("../../oa-regional-input/src/recordings_cli.rs"),
        ),
        (
            "recordings_stream.rs",
            include_str!("../../oa-regional-input/src/recordings_stream.rs"),
        ),
        ("input_log_file.rs", include_str!("input_log_file.rs")),
        (
            "bin/regional-console.rs",
            include_str!("bin/regional-console.rs"),
        ),
        (
            "bin/regional-recovery-worker.rs",
            include_str!("bin/regional-recovery-worker.rs"),
        ),
        (
            "bin/regional-recording-import.rs",
            include_str!("bin/regional-recording-import.rs"),
        ),
        (
            "bin/regional-nuisance.rs",
            include_str!("bin/regional-nuisance.rs"),
        ),
        (
            "bin/regional-scale-load.rs",
            include_str!("bin/regional-scale-load.rs"),
        ),
    ]
}

// REQ: OA-REG-078
#[test]
fn no_product_path_uses_a_form_that_stops_the_session_on_a_log_failure() {
    // The forms that refuse on a log failure are `LoggedSession` and
    // `SessionLog::apply_failing_on_log_error`. The live session reaches the log only through
    // `FileLog`, which wraps `SessionLog::apply_live`; the files it runs in must not name them.
    for (name, text) in product_sources() {
        let product = text.split("#[cfg(test)]").next().unwrap();
        for form in ["LoggedSession", "apply_failing_on_log_error"] {
            assert!(!product.contains(form), "{name} uses {form}");
        }
        if name != "input_log_file.rs" {
            assert!(
                !product.contains("SessionLog"),
                "{name} reaches the log other than through FileLog"
            );
        }
    }
    // And `FileLog` itself uses the live form.
    let file = include_str!("input_log_file.rs");
    assert!(file.contains(".apply_live(runtime, input)"));
}

// REQ: OA-REG-076
#[test]
fn a_log_cut_at_any_byte_of_a_record_is_a_fault_at_that_record_or_a_clean_end() {
    let inputs: Vec<LogInput> = (1..=4).map(small).collect();
    let bytes = log_of(&inputs);
    let mut starts = vec![HEADER];
    let mut at = HEADER;
    while at < bytes.len() {
        let len = u32::from_le_bytes(bytes[at + 9..at + 13].try_into().unwrap()) as usize;
        at += RECORD_FRAME_BYTES + len;
        starts.push(at);
    }
    assert_eq!(*starts.last().unwrap(), bytes.len());
    for cut in HEADER..=bytes.len() {
        let mut reader = StreamReader::new(&bytes[..cut], &ADAPTATION).unwrap();
        let mut seen = 0u64;
        let outcome = loop {
            match reader.next_record() {
                Ok(Some(_)) => seen += 1,
                Ok(None) => break Ok(()),
                Err(fault) => break Err(fault),
            }
        };
        let whole = starts.iter().rposition(|start| *start <= cut).unwrap() as u64;
        if starts.contains(&cut) {
            assert!(outcome.is_ok(), "cut {cut} is a record boundary");
            assert_eq!(seen, whole, "cut {cut}");
        } else {
            let fault = outcome.expect_err("a cut inside a record is a fault");
            assert_eq!(fault.record, whole, "cut {cut}: {fault:?}");
            assert!(fault.reason.contains("truncated"), "cut {cut}: {fault:?}");
            assert_eq!(seen, whole);
        }
    }
    // A cut inside the header is refused as a log header.
    for cut in 0..HEADER {
        assert!(StreamReader::new(&bytes[..cut], &ADAPTATION).is_err());
    }
}

/// A source that gives `bytes`, then fails the test if it is read further.
struct ThenPanics {
    bytes: Vec<u8>,
    pos: usize,
}

impl Read for ThenPanics {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        assert!(self.pos < self.bytes.len(), "read past what the test gave");
        let n = buf.len().min(self.bytes.len() - self.pos);
        buf[..n].copy_from_slice(&self.bytes[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

// REQ: OA-REG-076
#[test]
fn a_record_over_the_bound_is_refused_before_its_body_is_read() {
    let mut bytes = log_of(&[small(1)])[..HEADER].to_vec();
    // The head of record 0 claiming one byte over the bound; nothing follows it.
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.push(5);
    bytes.extend_from_slice(
        &u32::try_from(MAX_RECORD_BODY_BYTES + 1)
            .unwrap()
            .to_le_bytes(),
    );
    let mut reader =
        StreamReader::new(ThenPanics { bytes, pos: 0 }, &ADAPTATION).expect("header is fine");
    let fault = reader.next_record().unwrap_err();
    assert_eq!(fault.record, 0);
    assert!(fault.reason.contains("over bound"), "{fault:?}");
    // The buffer is the one allocation, sized by the largest record, whatever the log holds.
    assert_eq!(
        reader.buffer_bytes(),
        RECORD_FRAME_BYTES + MAX_RECORD_BODY_BYTES
    );
}

/// A log of `records` identical large cutoffs, generated as it is read: the chain is real (each
/// record is written by the writer), nothing is held but the record in hand.
struct Generated {
    writer: InputLogWriter<Shared>,
    sink: Rc<RefCell<Vec<u8>>>,
    input: LogInput,
    pending: Vec<u8>,
    pos: usize,
    records_left: u64,
    produced: u64,
}

struct Shared(Rc<RefCell<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Generated {
    fn new(input: LogInput, records: u64) -> Self {
        let sink = Rc::new(RefCell::new(Vec::new()));
        let writer =
            InputLogWriter::new(Shared(Rc::clone(&sink)), ADAPTATION, records + 1, 1 << 40)
                .unwrap();
        let pending = std::mem::take(&mut *sink.borrow_mut());
        Self {
            writer,
            sink,
            input,
            pending,
            pos: 0,
            records_left: records,
            produced: 0,
        }
    }
}

impl Read for Generated {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos == self.pending.len() {
            if self.records_left == 0 {
                return Ok(0);
            }
            self.records_left -= 1;
            self.writer.append(&self.input).unwrap();
            self.pending = std::mem::take(&mut *self.sink.borrow_mut());
            self.pos = 0;
        }
        let n = buf.len().min(self.pending.len() - self.pos);
        buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        self.produced += n as u64;
        Ok(n)
    }
}

fn big_cutoff() -> LogInput {
    let events = (0..8000)
        .map(|n| {
            parse_event_line(&format!(
                "v1\t1000000000\t1000000000\t{}\tSURVEILLANCE\t{:032X}\t{:06X}\tZAU1\tPOS\t410000000\t-870000000\t10000\t100000\t0\t0\tCALLSIGN\tABC10{}",
                n + 1,
                n % 7,
                0xabc101 + n,
                n % 7,
            ))
            .unwrap()
        })
        .collect();
    LogInput::Step {
        batch: ReceiptBatch {
            receipt_ns: 1_000_000_000,
            source_clock_regressions: 0,
            events,
        },
        stamp: Stamp::default(),
    }
}

// Which source: a generated `Read` (not a file, not sparse). The writer produces each record of
// the chain as the reader asks for it, so the stream is a real, verifiable log of more than the
// old 1 GiB file bound that is never held or written anywhere.
// REQ: OA-REG-076
#[test]
fn a_log_larger_than_the_old_file_bound_replays_through_one_records_buffer() {
    let input = big_cutoff();
    let mut one = InputLogWriter::new(Vec::new(), ADAPTATION, 4, 1 << 30).unwrap();
    one.append(&input).unwrap();
    let record_bytes = (one.into_inner().len() - HEADER) as u64;
    assert!(record_bytes > 1 << 19, "{record_bytes}");
    let records = (1u64 << 30) / record_bytes + 2;
    let mut reader = StreamReader::new(Generated::new(input, records), &ADAPTATION).unwrap();
    let mut seen = 0u64;
    while let Some((sequence, _)) = reader.next_record().unwrap() {
        assert_eq!(sequence, seen);
        seen += 1;
    }
    assert_eq!(seen, records);
    // More than the old 1 GiB bound went through; the reader held one record's buffer.
    assert!(HEADER as u64 + seen * record_bytes > 1 << 30);
    assert_eq!(
        reader.buffer_bytes(),
        RECORD_FRAME_BYTES + MAX_RECORD_BODY_BYTES
    );
}

// Sparse files: the bound on the open, with no data written.
// REQ: OA-REG-076
#[test]
fn the_file_bound_is_the_one_the_writer_works_to() {
    let dir = std::env::temp_dir().join(format!("oa-log-bound-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sparse = |name: &str, len: u64| {
        let path = dir.join(name);
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(len).unwrap();
        path
    };
    // Over the old 1 GiB bound, within what the writer may write: opened (and then refused as
    // a log, since it is zeros, not for its size).
    let big = sparse("big", (1 << 30) + 4096);
    let source = crate::input_log_file::open_log(&big).expect("within the writer's bound");
    let fault = StreamReader::new(source, &ADAPTATION).err().unwrap();
    assert!(fault.reason.contains("header"), "{fault:?}");
    // At the writer's bound: opened; one byte over: refused by size, before a byte is read.
    let at = sparse("at", crate::input_log_file::MAX_LOG_FILE_BYTES);
    assert!(crate::input_log_file::open_log(&at).is_ok());
    let over = sparse("over", crate::input_log_file::MAX_LOG_FILE_BYTES + 1);
    assert!(crate::input_log_file::open_log(&over)
        .err()
        .unwrap()
        .contains("exceeds byte limit"));
    // A directory or a missing path is refused by the guard.
    assert!(crate::input_log_file::open_log(&dir).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
