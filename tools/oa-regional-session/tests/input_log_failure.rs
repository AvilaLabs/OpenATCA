//! A failing input log never stops a live session: whatever the sink, the bound or the input does
//! to the log, every input is still applied and every frame published exactly as with no log,
//! save one strip line; the log is closed where it failed, so what it holds is a valid prefix
//! that replays to the same evidence.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_regional_session::cli::synthetic_model;
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::input_log::{
    apply_input, replay_log_prefix, Durable, Evidence, LogFault, LogInput, LogStop, SessionLog,
};
use oa_regional_session::runtime::{
    regional_adaptation_sha256, regional_frame_spec, regional_new, regional_pixels,
    regional_set_log_stopped, RegionalRuntime,
};
use oa_regional_session::surveillance::SurveillanceConfig;
use oa_regional_session::{parse_event_line, NormalizedEvent, ReceiptBatch};
use std::io::Write;

const SECOND: i64 = 1_000_000_000;
const HEADER: usize = 40;

fn runtime() -> RegionalRuntime {
    let model = synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let config = SurveillanceConfig {
        centre_lat_e7: 410000000,
        centre_lon_e7: -870000000,
        range_nm: 180.0,
    };
    regional_new(model, oa_sha256::sha256(&bytes), *b"ZAU1", config).unwrap()
}

fn pos(t: i64, seq: u64, address: u32, lon: i32) -> NormalizedEvent {
    parse_event_line(&format!(
        "v1\t{t}\t{t}\t{seq}\tSURVEILLANCE\t{:032X}\t{address:06X}\tZAU1\tPOS\t410000000\t{lon}\t10000\t100000\t0\t0\tCALLSIGN\tABC10{}",
        u128::from(address & 3),
        address & 3
    ))
    .expect("valid synthetic row")
}

fn step(second: i64) -> LogInput {
    let t = second * SECOND;
    let drift = i32::try_from(second).unwrap() * 12_000;
    LogInput::Step {
        batch: ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: t,
            source_clock_regressions: 0,
            events: vec![
                pos(t, 1, 0xabc101, -870_000_000 + drift),
                pos(t, 2, 0xabc102, -869_900_000 - drift),
            ],
        },
        stamp: Stamp {
            wall_ms: 1_700_000_000_000 + second * 1000,
            monotonic_ns: u64::try_from(t).unwrap(),
        },
    }
}

fn steps() -> Vec<LogInput> {
    (1..=10).map(step).collect()
}

/// A sink that takes `budget` bytes and then fails; the write that crosses the budget lands its
/// part first, so the tail is torn. Its fsync fails after `syncs` calls. It counts every write
/// attempted after its first failure.
struct Sink {
    bytes: Vec<u8>,
    budget: usize,
    syncs: usize,
    failed: bool,
    writes_after_failure: usize,
}

impl Sink {
    fn new(budget: usize, syncs: usize) -> Self {
        Self {
            bytes: Vec::new(),
            budget,
            syncs,
            failed: false,
            writes_after_failure: 0,
        }
    }

    fn healthy() -> Self {
        Self::new(usize::MAX, usize::MAX)
    }
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.failed {
            self.writes_after_failure += 1;
        }
        if self.budget == 0 {
            self.failed = true;
            return Err(std::io::Error::other("no space left on device"));
        }
        let taken = buf.len().min(self.budget);
        self.budget -= taken;
        self.bytes.extend_from_slice(&buf[..taken]);
        Ok(taken)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Durable for Sink {
    fn make_durable(&mut self) -> std::io::Result<()> {
        if self.failed {
            self.writes_after_failure += 1;
        }
        if self.syncs == 0 {
            self.failed = true;
            return Err(std::io::Error::other("fsync failed"));
        }
        self.syncs -= 1;
        Ok(())
    }
}

/// The frame's whole state as text, less the digest of its pixels (which the strip line changes
/// and nothing else does): equal texts mean equal state.
fn state_text(frame: Option<&oa_regional_session::runtime::RegionalFrame>) -> String {
    frame.map_or_else(String::new, |frame| {
        let digest = format!("{:?}", frame.surveillance.frame_sha256);
        format!("{frame:?}").replace(&digest, "<pixel digest>")
    })
}

/// What the no-log run of `inputs` produced: evidence, pixels and state per input.
fn baseline(inputs: &[LogInput]) -> Vec<(Evidence, Vec<u8>, String)> {
    let mut runtime = runtime();
    inputs
        .iter()
        .map(|input| {
            let applied = apply_input(&mut runtime, input);
            let state = state_text(applied.frame.as_deref());
            (
                applied.evidence,
                regional_pixels(&runtime).unwrap_or(&[]).to_vec(),
                state,
            )
        })
        .collect()
}

/// The same inputs with the strip told the log stopped, from the input after `failed`, with the
/// count of inputs applied without a record: the frame a controller must see.
fn reference(inputs: &[LogInput], first_unlogged: usize, failed: usize) -> Vec<Vec<u8>> {
    let mut runtime = runtime();
    inputs
        .iter()
        .enumerate()
        .map(|(index, input)| {
            if index > failed {
                regional_set_log_stopped(&mut runtime, Some((index - first_unlogged + 1) as u64));
            }
            apply_input(&mut runtime, input);
            regional_pixels(&runtime).unwrap_or(&[]).to_vec()
        })
        .collect()
}

struct Run {
    evidence: Vec<Evidence>,
    pixels: Vec<Vec<u8>>,
    states: Vec<String>,
    sink: Sink,
    stop: Option<LogStop>,
    unlogged: u64,
}

fn run(inputs: &[LogInput], sink: Sink, max_records: u64, max_bytes: u64) -> Run {
    let mut runtime = runtime();
    let adaptation = regional_adaptation_sha256(&runtime);
    let mut session = SessionLog::durable(adaptation, sink, max_records, max_bytes).unwrap();
    let mut evidence = Vec::new();
    let mut pixels = Vec::new();
    let mut states = Vec::new();
    for input in inputs {
        let applied = session.apply_live(&mut runtime, input);
        states.push(state_text(applied.frame.as_deref()));
        evidence.push(applied.evidence);
        pixels.push(regional_pixels(&runtime).unwrap_or(&[]).to_vec());
    }
    let (stop, unlogged) = (session.stop().cloned(), session.unlogged());
    Run {
        evidence,
        pixels,
        states,
        sink: session.into_log().into_inner(),
        stop,
        unlogged,
    }
}

/// The rows of the pixel buffer in which `a` and `b` differ.
fn differing_rows(a: &[u8], b: &[u8], stride: usize) -> Vec<usize> {
    assert_eq!(a.len(), b.len());
    (0..a.len() / stride)
        .filter(|row| a[row * stride..(row + 1) * stride] != b[row * stride..(row + 1) * stride])
        .collect()
}

/// Everything a failed log owes the session: the same frames as no log (the strip line aside), the
/// strip line with its count from the next input on, a closed log that is a valid prefix, and a
/// replay of that prefix to the evidence the live run had for those records.
fn check(
    inputs: &[LogInput],
    live: &Run,
    first_unlogged: usize,
    last_good_input: usize,
    fault: Option<&str>,
) {
    let free = baseline(inputs);
    let shown = reference(inputs, first_unlogged, last_good_input);
    let mut runtime = runtime();
    let spec = {
        apply_input(&mut runtime, &inputs[0]);
        regional_frame_spec(&runtime).unwrap()
    };
    let stride = usize::try_from(spec.stride).unwrap();
    let plan = oa_display::status_strip::regional_status_plan().unwrap();
    let row = plan
        .row(oa_display::status_strip::StatusStripRow::TrackLoss)
        .unwrap()
        .reserved_bounds();
    let (top, bottom) = (
        usize::try_from(row.y0).unwrap(),
        usize::try_from(row.y1).unwrap(),
    );
    for (index, (expected, pixels, state_of_free)) in free.iter().enumerate() {
        assert_eq!(&live.states[index], state_of_free, "input {index}: state");
        match (&live.evidence[index], expected) {
            (
                Evidence::Frame {
                    sequence: a_seq,
                    alerts: a_alerts,
                    entry: a_entry,
                    frame: a_frame,
                    pixels: a_pixels,
                    ..
                },
                Evidence::Frame {
                    sequence,
                    alerts,
                    entry,
                    frame,
                    pixels: digest,
                    ..
                },
            ) => {
                assert_eq!(
                    (a_seq, a_alerts, a_entry),
                    (sequence, alerts, entry),
                    "input {index}: sequence, alerts and entry chain are those of no log"
                );
                if index > last_good_input {
                    assert_ne!((a_frame, a_pixels), (frame, digest), "input {index}");
                } else {
                    assert_eq!((a_frame, a_pixels), (frame, digest), "input {index}");
                }
            }
            (live_evidence, expected) => {
                assert_eq!(live_evidence, expected, "input {index}");
            }
        }
        if index > last_good_input {
            // The strip line: what a reference run told the same count draws, and nothing else
            // differs from the run with no log but the track-loss row.
            assert_eq!(
                live.pixels[index], shown[index],
                "input {index}: strip line"
            );
            for changed in differing_rows(&live.pixels[index], pixels, stride) {
                assert!(
                    (top..bottom).contains(&changed),
                    "input {index}: row {changed} changed outside the track-loss row"
                );
            }
            assert_ne!(
                live.pixels[index], *pixels,
                "input {index}: the line is drawn"
            );
        } else {
            assert_eq!(live.pixels[index], *pixels, "input {index}: healthy frame");
        }
    }
    // The count and where it stopped.
    let stop = live.stop.as_ref().expect("the log stopped");
    assert_eq!(stop.records, first_unlogged as u64, "{stop:?}");
    assert_eq!(live.unlogged, (inputs.len() - first_unlogged) as u64);
    // Closed: nothing was written, or even tried, after the first failure.
    assert_eq!(live.sink.writes_after_failure, 0);
    // The prefix replays to the live evidence of the records it holds.
    let (replayed, replay_fault) = replay_log_prefix(&mut self::runtime(), &live.sink.bytes);
    assert_eq!(replayed, live.evidence[..first_unlogged].to_vec());
    match (replay_fault, fault) {
        (None, None) => {}
        (Some(LogFault { record, reason }), Some(word)) => {
            assert_eq!(record, first_unlogged as u64);
            assert!(reason.contains(word), "{reason}");
        }
        (found, wanted) => panic!("fault {found:?}, wanted {wanted:?}"),
    }
}

/// Byte offsets of the end of each record of a healthy log.
fn ends(bytes: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = HEADER;
    while at < bytes.len() {
        let len = u32::from_le_bytes(bytes[at + 9..at + 13].try_into().unwrap()) as usize;
        at += 13 + len + 64;
        out.push(at);
    }
    out
}

fn healthy_ends() -> Vec<usize> {
    let healthy = run(&steps(), Sink::healthy(), 1000, 1 << 30);
    assert!(healthy.stop.is_none() && healthy.unlogged == 0);
    ends(&healthy.sink.bytes)
}

// REQ: OA-REG-078
#[test]
fn a_log_that_works_changes_nothing_a_session_publishes() {
    let inputs = steps();
    let live = run(&inputs, Sink::healthy(), 1000, 1 << 30);
    let free = baseline(&inputs);
    for (index, (evidence, pixels, _)) in free.iter().enumerate() {
        assert_eq!(&live.evidence[index], evidence);
        assert_eq!(&live.pixels[index], pixels);
    }
}

// REQ: OA-REG-078
#[test]
fn a_sink_that_fails_at_the_first_record_stops_nothing() {
    let inputs = steps();
    let live = run(&inputs, Sink::new(HEADER, usize::MAX), 1000, 1 << 30);
    assert!(live.stop.as_ref().unwrap().reason.contains("no space"));
    check(&inputs, &live, 0, 0, None);
    // The header alone is a log of no records.
    assert_eq!(live.sink.bytes.len(), HEADER);
}

// REQ: OA-REG-078
#[test]
fn a_sink_that_fails_mid_session_leaves_a_torn_record_the_reader_names() {
    let inputs = steps();
    let ends = healthy_ends();
    // Four whole records, then 30 bytes of the fifth: a torn half-record.
    let live = run(&inputs, Sink::new(ends[3] + 30, usize::MAX), 1000, 1 << 30);
    assert_eq!(live.sink.bytes.len(), ends[3] + 30);
    check(&inputs, &live, 4, 4, Some("truncated"));
}

// REQ: OA-REG-078
#[test]
fn a_failing_fsync_at_a_cutoff_stops_the_log_but_not_the_session() {
    let inputs = steps();
    // The third cutoff's record is in the log; its fsync fails.
    let live = run(&inputs, Sink::new(usize::MAX, 2), 1000, 1 << 30);
    assert!(live.stop.as_ref().unwrap().reason.contains("fsync"));
    check(&inputs, &live, 3, 2, None);
    assert_eq!(live.sink.bytes.len(), healthy_ends()[2]);
}

// REQ: OA-REG-078
#[test]
fn a_log_at_its_record_bound_stops_with_a_valid_prefix() {
    let inputs = steps();
    let live = run(&inputs, Sink::healthy(), 5, 1 << 30);
    assert!(live.stop.as_ref().unwrap().reason.contains("full"));
    check(&inputs, &live, 5, 5, None);
}

// REQ: OA-REG-078
#[test]
fn a_log_at_its_byte_bound_stops_with_a_valid_prefix() {
    let inputs = steps();
    let ends = healthy_ends();
    // Room for three records and part of the fourth: the fourth is refused whole.
    let live = run(&inputs, Sink::healthy(), 1000, (ends[2] + 10) as u64);
    assert!(live.stop.as_ref().unwrap().reason.contains("full"));
    check(&inputs, &live, 3, 3, None);
    assert_eq!(live.sink.bytes.len(), ends[2]);
}

// REQ: OA-REG-078
#[test]
fn an_input_with_no_log_form_closes_the_log_and_the_session_goes_on() {
    let mut inputs = steps();
    // A console line over the log's bound has no record form; the steps after it would.
    inputs.insert(4, LogInput::Console("X".repeat(200)));
    let live = run(&inputs, Sink::healthy(), 1000, 1 << 30);
    let stop = live.stop.as_ref().unwrap();
    assert!(stop.reason.contains("not loggable"), "{stop:?}");
    check(&inputs, &live, 4, 4, None);
    // No record follows the gap.
    assert_eq!(ends(&live.sink.bytes).len(), 4);
}
