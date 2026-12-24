//! The live session's log: where the overlap of a step and its log write is allowed, what stops a
//! log and what a stopped log does, that the durable path calls the sink's own sync, and the
//! bounds of a record. The overlap is safe only because the record is written first and the
//! effect comes after, so a step that writes outside the session is never overlapped.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::{
    encode_input, overlap_is_safe, pixel_digest, rows_are_packed, Durable, InputLogWriter,
    InputSide, LogInput, LogWriteError, LoggedSession, SessionLog, StreamReader,
    MAX_RECORD_BODY_BYTES,
};
use crate::runtime::{regional_adaptation_sha256, regional_step, RegionalRuntime};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use oa_display::raster::FrameSpec;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ADAPTATION: [u8; 32] = [5; 32];

fn runtime() -> RegionalRuntime {
    new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap()
}

fn load() -> ScaleLoad {
    ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 200,
        variant: LoadVariant::Conus,
    })
}

fn step(second: u32) -> LogInput {
    LogInput::Step {
        batch: load().batch(second).unwrap(),
        stamp: crate::commands::read_stamp(),
    }
}

fn step_performance(second: u32) -> LogInput {
    let LogInput::Step { batch, stamp } = step(second) else {
        unreachable!("step builds a step")
    };
    LogInput::StepPerformance {
        batch,
        envelopes: Vec::new(),
        stamp,
    }
}

/// A sink that counts the calls of its own sync, and can wait (up to a bound) for a file to
/// appear while it syncs, to see whether the step beside it wrote that file.
struct Counting {
    syncs: Arc<AtomicUsize>,
    watch: Option<std::path::PathBuf>,
    seen: Arc<AtomicBool>,
}

impl Counting {
    fn new() -> (Self, Arc<AtomicUsize>) {
        let syncs = Arc::new(AtomicUsize::new(0));
        let sink = Self {
            syncs: Arc::clone(&syncs),
            watch: None,
            seen: Arc::new(AtomicBool::new(false)),
        };
        (sink, syncs)
    }
}

impl Write for Counting {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Durable for Counting {
    fn make_durable(&mut self) -> std::io::Result<()> {
        self.syncs.fetch_add(1, Ordering::SeqCst);
        if let Some(path) = &self.watch {
            let until = Instant::now() + Duration::from_millis(400);
            while Instant::now() < until && !path.exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.seen.store(path.exists(), Ordering::SeqCst);
        }
        Ok(())
    }
}

/// A runtime with the entry audit on in `dir`, and a step whose batch holds an operator request.
fn audited(dir: &std::path::Path) -> (RegionalRuntime, LogInput, std::path::PathBuf) {
    let mut runtime = runtime();
    let path = dir.join("entry-audit.log");
    crate::runtime::regional_set_entry_audit(
        &mut runtime,
        crate::alert_control::AlertControlAudit {
            audit_log: path.clone(),
            checkpoint: oa_audit_core::genesis(),
            registry: oa_audit_core::parse_principal_registry(
                b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n51\toperate\n",
            )
            .unwrap(),
        },
    );
    (runtime, operator_step(), path)
}

fn operator_step() -> LogInput {
    let LogInput::Step { mut batch, stamp } = step(1) else {
        unreachable!("step builds a step")
    };
    let mut event = batch.events[0];
    event.kind = crate::input::EventKind::Operator(crate::input::OperatorCommand {
        plan_id: *b"PLAN00000001",
        target_generation: 0,
        view_sequence: 0,
        actor_unit: 51,
        intent: oa_display::interaction::Intent::ClearInterimAltitude,
    });
    event.source = crate::input::SourceKind::Flight;
    batch.events.push(event);
    LogInput::Step { batch, stamp }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-session-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// Derivation: an overlap is safe when the step cannot write the entry audit file: either no audit
// is configured, or the batch holds no operator entry. Of the four combinations only both
// together (audit on, operator entry present) is unsafe; a step with performance envelopes
// follows the same rule; an input that is not a step is never overlapped.
// REQ: OA-REG-078
#[test]
fn an_overlap_is_unsafe_only_for_an_operator_entry_with_the_audit_on() {
    let dir = scratch("safe");
    let (audit_runtime, operator, _) = audited(&dir);
    let plain_runtime = runtime();
    let plain = step(1);
    assert!(
        overlap_is_safe(&plain_runtime, &plain),
        "no audit, no entry"
    );
    assert!(
        overlap_is_safe(&plain_runtime, &operator),
        "no audit, an entry"
    );
    assert!(overlap_is_safe(&audit_runtime, &plain), "audit, no entry");
    assert!(!overlap_is_safe(&audit_runtime, &operator), "audit, entry");
    let LogInput::Step { batch, stamp } = operator else {
        unreachable!("operator_step builds a step")
    };
    let performance = LogInput::StepPerformance {
        batch,
        envelopes: Vec::new(),
        stamp,
    };
    assert!(overlap_is_safe(&plain_runtime, &performance));
    assert!(!overlap_is_safe(&audit_runtime, &performance));
    assert!(overlap_is_safe(&audit_runtime, &step_performance(1)));
    for other in [LogInput::Deselect, LogInput::ClearSelection] {
        assert!(!overlap_is_safe(&plain_runtime, &other));
        assert!(!overlap_is_safe(&audit_runtime, &other));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// The log is made durable at a cutoff and at nothing else, in every form of the live call. The
// sink counts the calls of its own sync, so this is the sink's sync the durable path calls.
// REQ: OA-REG-078
#[test]
fn the_sink_is_synced_at_each_cutoff_and_at_no_other_input() {
    for overlapped in [false, true] {
        let mut runtime = runtime();
        let (sink, syncs) = Counting::new();
        let mut session =
            SessionLog::durable(regional_adaptation_sha256(&runtime), sink, 100, 1 << 26).unwrap();
        let mut apply = |session: &mut SessionLog<Counting>, input: &LogInput| {
            if overlapped {
                session.apply_live(&mut runtime, input)
            } else {
                session.apply_live_sequential(&mut runtime, input)
            }
        };
        apply(&mut session, &LogInput::Deselect);
        apply(&mut session, &LogInput::ClearSelection);
        apply(&mut session, &LogInput::Console("ABC".into()));
        assert_eq!(syncs.load(Ordering::SeqCst), 0, "overlapped {overlapped}");
        assert_eq!(session.log().syncs(), 0);
        apply(&mut session, &step(1));
        assert_eq!(syncs.load(Ordering::SeqCst), 1);
        apply(&mut session, &step_performance(2));
        assert_eq!(syncs.load(Ordering::SeqCst), 2);
        apply(&mut session, &LogInput::Deselect);
        assert_eq!(syncs.load(Ordering::SeqCst), 2);
        assert_eq!(session.log().syncs(), 2);
        assert_eq!(session.log().records(), 6);
        assert!(session.stop().is_none());
        assert_eq!(session.unlogged(), 0);
    }
}

// Once the log is stopped, a step is applied without a record and without a sync, in every form;
// the stop (its records and its first reason) stays as it was, and each such input is counted.
// REQ: OA-REG-078
#[test]
fn a_stopped_log_takes_no_record_and_no_sync_and_keeps_its_first_reason() {
    for overlapped in [false, true] {
        let mut runtime = runtime();
        let (sink, syncs) = Counting::new();
        let mut session =
            SessionLog::durable(regional_adaptation_sha256(&runtime), sink, 100, 1 << 26).unwrap();
        assert_eq!(session.unlogged(), 0);
        assert!(session.stop().is_none());
        session.apply_live(&mut runtime, &LogInput::Deselect);
        session.stop_logging("evidence file failed".into());
        let stop = session.stop().expect("stopped").clone();
        assert_eq!(stop.records, 1);
        assert_eq!(stop.reason, "evidence file failed");
        // A second reason does not replace the first.
        session.stop_logging("another".into());
        assert_eq!(session.stop(), Some(&stop));
        for count in 1..=2u64 {
            let input = step(u32::try_from(count).unwrap());
            if overlapped {
                session.apply_live(&mut runtime, &input);
            } else {
                session.apply_live_sequential(&mut runtime, &input);
            }
            assert_eq!(session.unlogged(), count, "overlapped {overlapped}");
            assert_eq!(session.stop(), Some(&stop));
            assert_eq!(session.log().records(), 1);
            assert_eq!(syncs.load(Ordering::SeqCst), 0);
            assert_eq!(session.log().syncs(), 0);
        }
    }
}

// A log stopped from outside is closed where it stands: nothing more is appended to it.
// REQ: OA-REG-078
#[test]
fn stopping_the_log_closes_it() {
    let (sink, _) = Counting::new();
    let mut session = SessionLog::durable(ADAPTATION, sink, 100, 1 << 26).unwrap();
    session.stop_logging("why".into());
    assert!(session.stop().is_some());
    let mut other = SessionLog::new(ADAPTATION, Vec::new(), 100, 1 << 26).unwrap();
    other.stop_logging("why".into());
    let error = other.log.append(&LogInput::Deselect).unwrap_err();
    assert!(matches!(error, LogWriteError::Closed), "{error:?}");
}

// The wrapper reports the log's stop and its count of inputs applied without a record.
// REQ: OA-REG-078
#[test]
fn the_logged_session_reports_its_stop_and_its_unlogged_inputs() {
    let runtime = runtime();
    let mut session = LoggedSession::new(runtime, Vec::new(), 1, 1 << 26).unwrap();
    assert!(session.stop().is_none());
    assert_eq!(session.unlogged(), 0);
    session.apply_live(&LogInput::Deselect);
    assert!(session.stop().is_none());
    assert_eq!(session.unlogged(), 0);
    // The log holds one record; the next input is the first that does not fit.
    session.apply_live(&LogInput::Deselect);
    let stop = session.stop().expect("stopped when full");
    assert_eq!(stop.records, 1);
    assert_eq!(stop.reason, LogWriteError::Full.text());
    assert_eq!(session.unlogged(), 1);
    session.apply_live(&LogInput::Deselect);
    assert_eq!(session.unlogged(), 2);
}

// A step that can write the entry audit file syncs first, on the caller's thread, before any of
// its effect. The sink waits a bounded time for the audit file while it syncs: a step overlapped
// with the sync would write it there; a sync that comes first sees none. Nothing here can hang.
// REQ: OA-REG-078
#[test]
fn an_audited_step_is_synced_before_it_writes_the_audit_file() {
    let dir = scratch("audited");
    let (mut runtime, input, path) = audited(&dir);
    let (mut sink, syncs) = Counting::new();
    sink.watch = Some(path.clone());
    let seen = Arc::clone(&sink.seen);
    let mut session =
        SessionLog::durable(regional_adaptation_sha256(&runtime), sink, 100, 1 << 26).unwrap();
    session.apply_live(&mut runtime, &input);
    assert_eq!(syncs.load(Ordering::SeqCst), 1);
    assert_eq!(session.log().sync_fallbacks(), 0);
    assert!(
        !seen.load(Ordering::SeqCst),
        "the audit file existed while the log was being synced"
    );
    assert!(path.exists(), "the step still wrote its audit record");
    let _ = std::fs::remove_dir_all(&dir);
}

// The watch of the test above does see a write made beside the sync: a step overlapped on purpose
// (through the overlap itself) writes the audit file while the sync waits.
// REQ: OA-REG-078
#[test]
fn the_watch_sees_a_step_that_runs_beside_the_sync() {
    let dir = scratch("watch");
    let (mut runtime, input, path) = audited(&dir);
    let (mut sink, _) = Counting::new();
    sink.watch = Some(path);
    let seen = Arc::clone(&sink.seen);
    let mut session =
        SessionLog::durable(regional_adaptation_sha256(&runtime), sink, 100, 1 << 26).unwrap();
    session.log.append(&input).unwrap();
    let make_durable = <Counting as Durable>::make_durable;
    let input_ref = &input;
    let runtime_ref = &mut runtime;
    session.overlapped(make_durable, false, |side| {
        let _ = super::apply_with(runtime_ref, side, input_ref);
    });
    assert!(seen.load(Ordering::SeqCst));
    let _ = std::fs::remove_dir_all(&dir);
}

// The real file's sync is the one the durable path calls. fsync cannot be seen to reach a disk
// from here, but it can be told from doing nothing: the kernel refuses it on a device that cannot
// be synced (/dev/null), so a sync that does nothing would not report that refusal. On a file it
// succeeds; and a session over the refusing file stops with the sync's own error.
// REQ: OA-REG-078
#[cfg(target_os = "linux")]
#[test]
fn the_file_sink_calls_the_real_sync() {
    let dir = scratch("file");
    let mut file = std::fs::File::create(dir.join("log")).unwrap();
    file.write_all(b"x").unwrap();
    <std::fs::File as Durable>::make_durable(&mut file).unwrap();
    let null = || std::fs::File::create("/dev/null").unwrap();
    let mut null_file = null();
    assert!(<std::fs::File as Durable>::make_durable(&mut null_file).is_err());
    for overlapped in [false, true] {
        let mut runtime = runtime();
        let mut session =
            SessionLog::durable(regional_adaptation_sha256(&runtime), null(), 100, 1 << 26)
                .unwrap();
        let input = step(1);
        if overlapped {
            session.apply_live(&mut runtime, &input);
        } else {
            session.apply_live_sequential(&mut runtime, &input);
        }
        let stop = session.stop().expect("the sync was refused");
        assert!(
            stop.reason.starts_with("input log write failed:"),
            "{stop:?}"
        );
        assert_eq!(session.log().syncs(), 0);
        assert_eq!(session.log().failures(), 1);
        assert_eq!(stop.records, 1);
    }
    // On a real file the same session syncs and the log reads back.
    let path = dir.join("session.log");
    let mut runtime = runtime();
    let file = std::fs::File::create(&path).unwrap();
    let mut session =
        SessionLog::durable(regional_adaptation_sha256(&runtime), file, 100, 1 << 26).unwrap();
    session.apply_live(&mut runtime, &step(1));
    assert!(session.stop().is_none());
    assert_eq!(session.log().syncs(), 1);
    let bytes = oa_sealed::read(&path).unwrap();
    let mut reader =
        StreamReader::new(bytes.as_slice(), &regional_adaptation_sha256(&runtime)).unwrap();
    assert!(reader.next_record().unwrap().is_some());
    assert!(reader.next_record().unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a console text of 128 bytes is the longest the log holds; 129 is refused. The body
// of a record is at most 8 * 1024 * 1024 = 8,388,608 bytes.
// REQ: OA-REG-078
#[test]
fn the_console_text_bound_and_the_body_bound_are_exact() {
    assert_eq!(MAX_RECORD_BODY_BYTES, 8_388_608);
    assert!(encode_input(&LogInput::Console("a".repeat(128))).is_ok());
    assert!(encode_input(&LogInput::Console("a".repeat(129))).is_err());
    assert!(encode_input(&LogInput::Console("a".repeat(127))).is_ok());
}

// Derivation: a SetAudit body is a 4-byte count and the registry bytes, so a registry of
// 8,388,608 - 4 = 8,388,604 bytes makes a body of exactly the bound: accepted. One byte more is
// over: refused as the record body, and the log is closed after it.
// REQ: OA-REG-078
#[test]
fn a_body_of_exactly_the_bound_is_written_and_one_byte_more_closes_the_log() {
    let at_bound = LogInput::SetAudit {
        registry: vec![b'a'; MAX_RECORD_BODY_BYTES - 4],
    };
    let over = LogInput::SetAudit {
        registry: vec![b'a'; MAX_RECORD_BODY_BYTES - 3],
    };
    let mut writer = InputLogWriter::new(Vec::new(), ADAPTATION, 10, 1 << 32).unwrap();
    assert_eq!(writer.append(&at_bound).unwrap(), 0);
    assert_eq!(writer.records(), 1);
    let error = writer.append(&over).unwrap_err();
    assert_eq!(error.text(), "input not loggable: invalid record body");
    assert_eq!(writer.records(), 1);
    assert!(matches!(
        writer.append(&LogInput::Deselect),
        Err(LogWriteError::Closed)
    ));
    // The over-bound record is refused on a log that had room and was fresh, too.
    let mut fresh = InputLogWriter::new(Vec::new(), ADAPTATION, 10, 1 << 32).unwrap();
    assert!(fresh.append(&over).is_err());
    assert_eq!(fresh.records(), 0);
    assert_eq!(fresh.failures(), 1);
}

// A relative audit path (the measure tools give one when their output directory is relative) is made
// absolute when the input arrives, not refused.
// REQ: OA-AUDIT-006
#[test]
fn a_relative_audit_path_is_made_absolute_when_the_audit_input_arrives() {
    let mut runtime = runtime();
    let mut side = InputSide::none();
    side.entry_audit_path = Some(std::path::PathBuf::from("relative-dir/entry.audit"));
    let applied = super::apply_for_test_set_audit(
        &mut runtime,
        &mut side,
        crate::entry_audit::local_unit_registry_text(),
    );
    assert!(
        matches!(applied.evidence, super::Evidence::Done(_)),
        "{:?}",
        applied.evidence
    );
    let path = crate::runtime::regional_entry_audit_path(&runtime).unwrap();
    assert!(path.is_absolute(), "{path:?}");
    assert!(path.ends_with("relative-dir/entry.audit"));
}

// The console refuses to start on a chain file in the old (V1) format, with the message that says
// to start a new file, and leaves the file as it was.
// REQ: OA-AUDIT-006
#[test]
fn a_v1_chain_file_is_refused_when_the_audit_input_arrives() {
    let dir = scratch("legacy-chain");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("entry.audit");
    let mut old = b"OA-AUDIT-CHAIN-V1\0".to_vec();
    old.extend_from_slice(&[7u8; 64]);
    std::fs::write(&path, &old).unwrap();
    let mut runtime = runtime();
    let mut side = InputSide::none();
    side.entry_audit_path = Some(path.clone());
    let applied = super::apply_for_test_set_audit(
        &mut runtime,
        &mut side,
        crate::entry_audit::local_unit_registry_text(),
    );
    assert!(
        matches!(&applied.evidence, super::Evidence::Refused(text) if text.contains("old format")),
        "{:?}",
        applied.evidence
    );
    assert!(crate::runtime::regional_entry_checkpoint(&runtime).is_none());
    assert!(oa_audit_log::shell::is_legacy_chain(&path).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

// A V2 chain left at the path by an earlier run is not a new chain: the start is refused with the
// its own message, and the file is left alone.
// REQ: OA-AUDIT-006
#[test]
fn a_chain_left_by_an_earlier_run_refuses_the_start() {
    let dir = scratch("leftover-chain");
    let path = dir.join("entry.audit");
    let mut event_text = None;
    {
        let (target, target_len) = oa_audit_core::target(b"ENTRY old").unwrap();
        let (details, details_len) = oa_audit_core::details(b"old run").unwrap();
        event_text.replace(oa_audit_core::Event {
            principal: 1,
            role: oa_audit_core::Role::Operate,
            action: oa_audit_core::Action::ControllerEntry,
            target,
            target_len,
            time_ns: 5,
            details,
            details_len,
        });
    }
    oa_audit_log::shell::append(&path, oa_audit_core::genesis(), event_text.unwrap()).unwrap();
    let mut runtime = runtime();
    let mut side = InputSide::none();
    side.entry_audit_path = Some(path.clone());
    let applied = super::apply_for_test_set_audit(
        &mut runtime,
        &mut side,
        crate::entry_audit::local_unit_registry_text(),
    );
    assert!(
        matches!(&applied.evidence, super::Evidence::Refused(text) if text.contains("already holds records")),
        "{:?}",
        applied.evidence
    );
    assert!(crate::runtime::regional_entry_checkpoint(&runtime).is_none());
    assert!(!oa_audit_log::shell::is_empty_chain(&path).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

// A file that is there but cannot be read as a chain refuses the start with its own message; a
// missing file is the usual start.
// REQ: OA-AUDIT-006
#[test]
fn an_audit_file_that_cannot_be_read_as_a_chain_refuses_the_start() {
    let dir = scratch("unreadable-chain");
    let path = dir.join("entry.audit");
    std::fs::write(&path, b"this is not a chain, not even the start of one").unwrap();
    let mut runtime = runtime();
    let mut side = InputSide::none();
    side.entry_audit_path = Some(path.clone());
    let applied = super::apply_for_test_set_audit(
        &mut runtime,
        &mut side,
        crate::entry_audit::local_unit_registry_text(),
    );
    assert!(
        matches!(&applied.evidence, super::Evidence::Refused(text) if text.contains("cannot be read as a chain")),
        "{:?}",
        applied.evidence
    );
    assert!(crate::runtime::regional_entry_checkpoint(&runtime).is_none());
    // The file is not there at all: the start goes on.
    std::fs::remove_file(&path).unwrap();
    let mut runtime = self::runtime();
    let applied = super::apply_for_test_set_audit(
        &mut runtime,
        &mut side,
        crate::entry_audit::local_unit_registry_text(),
    );
    assert!(
        matches!(applied.evidence, super::Evidence::Done(_)),
        "{:?}",
        applied.evidence
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn registry_log(len: usize) -> Vec<u8> {
    let mut writer = InputLogWriter::new(Vec::new(), ADAPTATION, 10, 1 << 32).unwrap();
    writer
        .append(&LogInput::SetAudit {
            registry: vec![b'r'; len],
        })
        .unwrap();
    writer.into_inner()
}

// Derivation: the registry the audit takes is at most 64 * 1024 = 65,536 bytes: that many reads
// back; one more is refused at its record, as the registry length (not as a cut record, for the
// bytes are all there).
// REQ: OA-REG-078
#[test]
fn a_registry_of_exactly_the_bound_reads_back_and_one_more_is_refused() {
    let bound = oa_audit_core::MAX_PRINCIPAL_REGISTRY_BYTES;
    assert_eq!(bound, 65_536);
    for (len, ok) in [
        (bound - 1, true),
        (bound, true),
        (bound + 1, false),
        (bound + 2, false),
    ] {
        let bytes = registry_log(len);
        let mut reader = StreamReader::new(bytes.as_slice(), &ADAPTATION).unwrap();
        let read = reader.next_record();
        if ok {
            let (_, LogInput::SetAudit { registry }) = read.unwrap().unwrap() else {
                panic!("a SetAudit record")
            };
            assert_eq!(registry.len(), len);
        } else {
            let fault = read.unwrap_err();
            assert_eq!(fault.record, 0);
            assert!(fault.reason.contains("registry length"), "{fault:?}");
        }
    }
}

// Derivation: a record claiming exactly the bound is not "over bound": it is read, and here
// nothing follows its head, so it is a cut body. One more byte is over the bound.
// REQ: OA-REG-076
#[test]
fn a_record_length_of_exactly_the_bound_is_read_not_refused() {
    let head = |len: usize| {
        let mut bytes = registry_log(0)[..40].to_vec();
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.push(5);
        bytes.extend_from_slice(&u32::try_from(len).unwrap().to_le_bytes());
        bytes
    };
    let at_bound = head(MAX_RECORD_BODY_BYTES);
    let mut at = StreamReader::new(at_bound.as_slice(), &ADAPTATION).unwrap();
    let fault = at.next_record().unwrap_err();
    assert_eq!(fault.reason, "truncated record body");
    let over_bound = head(MAX_RECORD_BODY_BYTES + 1);
    let mut over = StreamReader::new(over_bound.as_slice(), &ADAPTATION).unwrap();
    let fault = over.next_record().unwrap_err();
    assert_eq!(fault.reason, "record length over bound");
}

// Derivation: rows are packed when the stride is the row's own width (width * 4) and the buffer
// is exactly stride * height bytes. A 4 x 3 frame: row 16 bytes, buffer 48. Each condition fails
// alone.
// REQ: OA-REG-077
#[test]
fn rows_are_packed_only_when_stride_and_length_both_fit() {
    let spec = |stride| FrameSpec {
        width: 4,
        height: 3,
        stride,
    };
    assert!(rows_are_packed(&spec(16), 48));
    assert!(!rows_are_packed(&spec(20), 48), "padded rows");
    assert!(!rows_are_packed(&spec(12), 48), "short stride");
    assert!(!rows_are_packed(&spec(16), 47));
    assert!(!rows_are_packed(&spec(16), 49));
    assert!(
        !rows_are_packed(&spec(20), 60),
        "padded, buffer fits stride"
    );
    assert!(
        !rows_are_packed(&spec(12), 36),
        "short stride, buffer fits it"
    );
}

// The scope's own frame digest is reused only when the rows are packed and the raster was drawn;
// a frame that was not rendered is hashed from its pixels. The frame's digest is set to a value
// the pixels do not hash to, so the two are told apart.
// REQ: OA-REG-077
#[test]
fn the_frame_digest_is_reused_only_for_a_rendered_packed_frame() {
    let mut runtime = runtime();
    let mut frame = regional_step(&mut runtime, &load().batch(1).unwrap()).unwrap();
    let hashed = oa_sha256::sha256(crate::runtime::regional_pixels(&runtime).unwrap());
    assert!(frame.surveillance.raster_rendered);
    frame.surveillance.frame_sha256 = [9; 32];
    assert_eq!(pixel_digest(&runtime, &frame), [9; 32]);
    frame.surveillance.raster_rendered = false;
    assert_eq!(pixel_digest(&runtime, &frame), hashed);
    assert_ne!(hashed, [9; 32]);
}

// No audit paths and no manifest unless asked for; the directory form sets the two chains.
// REQ: OA-REG-078
#[test]
fn an_input_side_starts_empty_and_the_directory_form_names_the_two_chains() {
    let none = InputSide::none();
    assert!(none.entry_audit_path.is_none());
    assert!(none.msaw_manifest.is_none());
    assert!(none.msaw_loaded.is_none());
    assert!(none.quarantine_audit_path.is_none());
    assert!(none.quarantine_chain.is_none());
    assert!(none.nam_ingress.is_none());
    let dir = std::path::Path::new("/some/dir");
    let side = InputSide::in_dir(dir);
    assert_eq!(side.entry_audit_path, Some(dir.join("entry.audit")));
    assert_eq!(
        side.quarantine_audit_path,
        Some(dir.join("quarantine.audit"))
    );
    assert!(side.msaw_manifest.is_none());
}

/// A reader that gives its steps in order: an error kind, or bytes. Past its steps it fails the
/// test, so a read that is retried when it must not be cannot loop.
struct Steps {
    steps: std::collections::VecDeque<Result<Vec<u8>, std::io::ErrorKind>>,
    calls: usize,
}

impl std::io::Read for Steps {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.calls += 1;
        match self
            .steps
            .pop_front()
            .expect("read past the steps of the test")
        {
            Ok(bytes) => {
                let n = bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                Ok(n)
            }
            Err(kind) => Err(std::io::Error::from(kind)),
        }
    }
}

// An interrupted read is tried again and the bytes after it are read; any other error is
// reported at once, and not read again.
// REQ: OA-REG-076
#[test]
fn an_interrupted_read_is_retried_and_any_other_error_is_reported() {
    use std::io::ErrorKind;
    let mut interrupted = Steps {
        steps: [
            Err(ErrorKind::Interrupted),
            Ok(vec![1, 2]),
            Err(ErrorKind::Interrupted),
            Err(ErrorKind::Interrupted),
            Ok(vec![3, 4]),
        ]
        .into(),
        calls: 0,
    };
    let mut buf = [0u8; 4];
    assert_eq!(
        crate::input_log_reader::fill(&mut interrupted, &mut buf).unwrap(),
        4
    );
    assert_eq!(buf, [1, 2, 3, 4]);
    assert_eq!(interrupted.calls, 5);
    for kind in [
        ErrorKind::Other,
        ErrorKind::UnexpectedEof,
        ErrorKind::TimedOut,
    ] {
        let mut failing = Steps {
            steps: [Ok(vec![9]), Err(kind)].into(),
            calls: 0,
        };
        let mut buf = [0u8; 4];
        let error = crate::input_log_reader::fill(&mut failing, &mut buf).unwrap_err();
        assert_eq!(error.kind(), kind);
        assert_eq!(failing.calls, 2);
    }
}

/// A sink that counts its flushes and can refuse one; what it holds is only what a flush moved.
struct Flushing {
    pending: Vec<u8>,
    flushed: Vec<u8>,
    flushes: usize,
    fail: bool,
}

impl Write for Flushing {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.pending.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.flushes += 1;
        if self.fail {
            return Err(std::io::Error::other("flush refused"));
        }
        self.flushed.append(&mut self.pending);
        Ok(())
    }
}

// The log's flush is the sink's flush: it is called, and its refusal is counted, reported and
// closes the log. Closing refuses every later record and writes nothing.
// REQ: OA-REG-078
#[test]
fn flush_reaches_the_sink_and_close_refuses_later_records() {
    let sink = Flushing {
        pending: Vec::new(),
        flushed: Vec::new(),
        flushes: 0,
        fail: false,
    };
    let mut writer = InputLogWriter::new(sink, ADAPTATION, 10, 1 << 20).unwrap();
    writer.append(&LogInput::Deselect).unwrap();
    writer.flush().unwrap();
    let mut sink = writer.into_inner();
    assert_eq!(
        sink.flushes, 2,
        "one flush for the append and one asked for"
    );
    assert!(sink.pending.is_empty());
    assert_eq!(sink.flushed.len(), 117);
    sink.fail = true;
    let mut writer = InputLogWriter::new(sink, ADAPTATION, 10, 1 << 20).unwrap();
    let error = writer.flush().unwrap_err();
    assert_eq!(error.text(), "input log write failed: flush refused");
    assert_eq!(writer.failures(), 1);
    assert!(matches!(
        writer.append(&LogInput::Deselect),
        Err(LogWriteError::Closed)
    ));
    // close alone: the next record is refused and nothing is written for it.
    let mut open = InputLogWriter::new(Vec::new(), ADAPTATION, 10, 1 << 20).unwrap();
    open.close();
    assert!(matches!(
        open.append(&LogInput::Deselect),
        Err(LogWriteError::Closed)
    ));
    assert_eq!(open.records(), 0);
    assert_eq!(open.into_inner().len(), 40);
}

// Derivation: a log's byte bound counts the 40-byte header and each record's 8 + 1 + 4 + 32 + 32
// = 77 bytes of frame around its body (a Deselect body is empty), 117 in all; the bound is read off
// a first log: a bound of exactly the bytes held takes the record, one under refuses it.
// REQ: OA-REG-078
#[test]
fn a_byte_bound_of_exactly_the_log_takes_the_record_and_one_under_refuses_it() {
    let mut probe = InputLogWriter::new(Vec::new(), ADAPTATION, 10, 1 << 20).unwrap();
    probe.append(&LogInput::Deselect).unwrap();
    let exact = u64::try_from(probe.into_inner().len()).unwrap();
    assert_eq!(exact, 117);
    let mut at = InputLogWriter::new(Vec::new(), ADAPTATION, 10, exact).unwrap();
    assert_eq!(at.append(&LogInput::Deselect).unwrap(), 0);
    let mut under = InputLogWriter::new(Vec::new(), ADAPTATION, 10, exact - 1).unwrap();
    let error = under.append(&LogInput::Deselect).unwrap_err();
    assert!(matches!(error, LogWriteError::Full), "{error:?}");
    assert_eq!(under.records(), 0);
}
