//! The two lanes of a node (docs/NODE_NETWORK.md section 6): the live lane reads only the node's
//! own reports; the comparison lane computes state over the reconciled reports of each closed
//! window. A report that is inside a window at one node and outside at another is a fetch and
//! never an alarm; a corrupted state over the same reconciled inputs is the alarm.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use common::{inputs, lane_node, node};
use oa_node_check::{event_leaf, reconcile_ready, EventLeaf, LaneError, WindowReport};
use oa_record::{compare, Verdict};
use oa_regional_session::input_log::LogInput;

fn batch_of(input: &mut LogInput) -> &mut oa_regional_session::ReceiptBatch {
    match input {
        LogInput::Step { batch, .. } | LogInput::StepPerformance { batch, .. } => batch,
        other => panic!("not a cutoff: {other:?}"),
    }
}

/// `inputs` with the reports `moves` names taken out of one cutoff and put in a later one, as if
/// they had arrived there: (cutoff, position of the report in it, later cutoff).
fn delayed(moves: &[(usize, usize, usize)]) -> Vec<LogInput> {
    let mut out = inputs().clone();
    let mut taken = Vec::new();
    for (from, position, to) in moves {
        let event = batch_of(&mut out[*from]).events[*position];
        assert!(event.kind.route_text().is_none());
        taken.push((*from, event, *to));
    }
    for (from, event, to) in &taken {
        batch_of(&mut out[*from]).events.retain(|e| e != event);
        let at = batch_of(&mut out[*to]);
        let mut moved = *event;
        moved.receipt_ns = at.receipt_ns;
        moved.input_receipt_ns = at.receipt_ns;
        at.events.push(moved);
    }
    out
}

fn run(nodes: &mut [&mut oa_node_check::Node], streams: &[&[LogInput]]) -> Vec<WindowReport> {
    let mut reports = Vec::new();
    for index in 0..streams[0].len() {
        for (node, stream) in nodes.iter_mut().zip(streams) {
            node.consume(&stream[index]).unwrap();
        }
        reports.extend(reconcile_ready(nodes).unwrap());
    }
    reports
}

// REQ: OA-NOD-012
#[test]
fn reports_that_straddle_the_window_boundary_in_opposite_ways_make_one_checkpoint_a_fetch_and_no_alarm(
) {
    // Cutoffs 52 and 53 are inside the window of cutoffs 50 to 54. Node x gets two reports of
    // cutoff 52 twelve cutoffs late, after the window is reconciled; node y does the same with
    // two reports of cutoff 53. Each node holds in time what the other lacks.
    let on_x = delayed(&[(52, 0, 64), (52, 1, 64)]);
    let on_y = delayed(&[(53, 0, 65), (53, 1, 65)]);
    let (mut x, mut y) = (lane_node("x"), lane_node("y"));
    let reports = run(&mut [&mut x, &mut y], &[&on_x, &on_y]);
    assert!(reports.len() >= 55, "{} windows reconciled", reports.len());
    for report in &reports {
        assert!(
            report.alarms.is_empty(),
            "alarm at window {}",
            report.window
        );
        let (a, b) = (&report.checkpoints[0], &report.checkpoints[1]);
        assert_eq!(
            (a.size, a.root, a.inputs, a.state, a.window),
            (b.size, b.root, b.inputs, b.state, b.window),
            "window {}",
            report.window
        );
        assert_eq!(compare(a, b), Verdict::Agree);
    }
    // The fetches are all in the one window, two each, and counted.
    let busy: Vec<_> = reports
        .iter()
        .filter(|r| !r.fetched[0].is_empty())
        .collect();
    assert_eq!(busy.len(), 1);
    assert_eq!(busy[0].fetched[0].len(), 2);
    assert_eq!(busy[0].fetched[1].len(), 2);
    assert!(reports
        .iter()
        .filter(|r| r.fetched[0].is_empty())
        .all(|r| r.fetched[1].is_empty()));
    let (cx, cy) = (x.lane().unwrap().counters(), y.lane().unwrap().counters());
    assert_eq!((cx.fetched, cy.fetched), (2, 2));
    assert_eq!(
        (cx.late, cy.late),
        (2, 2),
        "the late copies are counted when they arrive"
    );
    // The live lanes did differ: their cutoffs held different reports. That is a difference of
    // inputs, a counted event, and it raised nothing.
    let (lx, ly) = (x.checkpoints(), y.checkpoints());
    assert!(lx
        .iter()
        .zip(&ly)
        .any(|(a, b)| compare(a, b) == Verdict::DataPath));
}

// REQ: OA-NOD-012
#[test]
fn without_a_straddle_the_lanes_fetch_nothing_and_a_report_is_taken_only_by_hash() {
    let (mut a, mut b) = (lane_node("a"), lane_node("b"));
    let reports = run(&mut [&mut a, &mut b], &[inputs(), inputs()]);
    assert!(reports
        .iter()
        .all(|r| r.alarms.is_empty() && r.fetched.iter().all(Vec::is_empty)));
    assert_eq!(a.lane().unwrap().counters().fetched, 0);
    // A report offered with a leaf it does not hash to is refused whole, and nothing changes.
    let LogInput::Step { batch, .. } = &inputs()[60] else {
        panic!()
    };
    let event = batch.events[0];
    let window = oa_record::window_number(event.source_ns).unwrap();
    let mut forged = event;
    forged.source_ns += 1;
    let bad = EventLeaf {
        leaf: event_leaf(&event).unwrap(),
        event: forged,
    };
    let mut fresh = lane_node("c");
    let lane = fresh.lane_mut().unwrap();
    assert_eq!(
        lane.adopt(window, &[bad]).err(),
        Some(LaneError::HashMismatch)
    );
    assert!(lane.checkpoints().is_empty());
    // A report whose time is outside the window is refused too.
    let good = EventLeaf {
        leaf: event_leaf(&event).unwrap(),
        event,
    };
    assert_eq!(
        lane.adopt(window + 1, &[good]).err(),
        Some(LaneError::WrongWindow)
    );
}

// REQ: OA-NOD-013
#[test]
fn a_corrupted_comparison_state_over_the_same_reconciled_inputs_is_the_alarm() {
    let (mut a, mut c, mut b) = (lane_node("a"), lane_node("c"), lane_node("b"));
    let mut reports = Vec::new();
    for (index, input) in inputs().iter().enumerate() {
        if index == 52 {
            // The comparison engine's memory changes; its record does not show it.
            b.lane_mut()
                .unwrap()
                .inject_unrecorded(&inputs()[index + 1]);
        }
        for node in [&mut a, &mut c, &mut b] {
            node.consume(input).unwrap();
        }
        reports.extend(reconcile_ready(&mut [&mut a, &mut c, &mut b]).unwrap());
    }
    let first = reports
        .iter()
        .position(|r| !r.alarms.is_empty())
        .expect("the fault is found");
    assert!(reports[..first].iter().all(|r| r.alarms.is_empty()));
    for report in &reports[first..] {
        // Node 2 is b: named alone, over identical reconciled inputs, with nothing fetched.
        assert_eq!(report.alarms, vec![2], "window {}", report.window);
        let inputs: Vec<_> = report.checkpoints.iter().map(|c| c.inputs).collect();
        assert!(inputs.iter().all(|i| *i == inputs[0]));
        assert!(report.fetched.iter().all(Vec::is_empty));
    }
    assert_eq!(a.lane().unwrap().counters().fetched, 0);
}

// REQ: OA-NOD-014
#[test]
fn the_second_lane_costs_time_and_memory_that_are_measured_not_bounded() {
    fn hwm_kb() -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("VmHWM")).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    }
    let all = inputs();
    let base = hwm_kb();
    let started = std::time::Instant::now();
    let mut live = node("live-only", false);
    for input in all {
        live.consume(input).unwrap();
    }
    let live_time = started.elapsed();
    let live_hwm = hwm_kb();
    drop(live);
    let started = std::time::Instant::now();
    let mut both = lane_node("both");
    for input in all {
        both.consume(input).unwrap();
        reconcile_ready(&mut [&mut both]).unwrap();
    }
    let both_time = started.elapsed();
    let both_hwm = hwm_kb();
    eprintln!(
        "lane cost on the 300 s excerpt: live lane alone {live_time:?}, peak RSS {live_hwm} kB \
         (before it {base} kB); live and comparison lane {both_time:?}, peak RSS {both_hwm} kB; \
         comparison windows {}, reports fetched {}",
        both.lane().unwrap().counters().windows,
        both.lane().unwrap().counters().fetched
    );
    assert!(both.lane().unwrap().counters().windows >= 55);
}

// REQ: OA-NOD-012
#[test]
fn no_report_of_the_recording_is_later_than_the_late_allowance() {
    // The committed excerpt, read through the session's own reader: receipt time minus
    // measurement time for every report. The same measurement over a full hour is oa-lateness.
    // The reports of each window are counted too: the 60 windows hold 27,255 reports, the
    // largest 497, which is 1/66 of the 32,768 a window may hold (`MAX_EVENTS_PER_WINDOW`) and is
    // the number the byte budget for summaries is judged against (OA-NOD-028).
    let dir = common::scratch().join("lateness");
    std::fs::create_dir_all(&dir).unwrap();
    let status = dir.join("status.oaf");
    let mut frame = vec![0; oa_feed::HEADER_LEN + oa_feed::TRAILER_LEN + 16];
    let from = common::FROM_NS;
    let len = oa_feed::encode_frame(
        &mut frame,
        oa_feed::Kind::Status as u8,
        0,
        0,
        from,
        from / 1_000_000,
        b"synthetic status",
    )
    .unwrap();
    frame.truncate(len);
    std::fs::write(&status, frame).unwrap();
    let excerpt = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/adsblol/zau-2026.11.14-2100-2105Z.oaf");
    let inputs = [
        oa_regional_session::recordings_stream::StreamInput {
            source: oa_regional_session::recordings_reader::RecordingSource::Adsb,
            path: excerpt,
        },
        oa_regional_session::recordings_stream::StreamInput {
            source: oa_regional_session::recordings_reader::RecordingSource::Sfdps,
            path: status,
        },
    ];
    let (mut seen, mut late, mut max) = (0u64, 0u64, 0i64);
    let mut per_window: std::collections::BTreeMap<i64, u64> = Default::default();
    oa_regional_session::recordings_stream::stream_normalized_events(
        &inputs,
        Some((from, from + common::SECONDS * 1_000_000_000)),
        *b"ZAU1",
        |event, _, _| {
            let delay = event.receipt_ns - event.source_ns;
            seen += 1;
            late += u64::from(delay > oa_node_check::LATE_NS);
            max = max.max(delay);
            *per_window
                .entry(event.source_ns.div_euclid(oa_record::WINDOW_NS))
                .or_default() += 1;
            Ok(())
        },
    )
    .unwrap();
    let largest = per_window.values().copied().max().unwrap_or(0);
    eprintln!(
        "reports {seen}, later than LATE_NS {late}, largest delay {max} ns, {} windows, largest window {largest} reports",
        per_window.len()
    );
    assert!(seen > 20_000);
    assert_eq!((per_window.len(), largest), (60, 497));
    assert!(largest * 64 < oa_node_check::MAX_EVENTS_PER_WINDOW as u64);
    assert_eq!(late, 0);
}

// Derivation: the rule of the entry records says how a log is read. The node runs under today's, so
// it is not among the inputs the node records, and the checkpoints of a recording do not move with
// it. A log written before the rule (one main wrote, among the session's fixtures) ran under
// another, which the node does not have, so it is refused by name.
// REQ: OA-REG-077, OA-NOD-015
#[test]
fn a_node_takes_no_rule_as_an_input_and_refuses_a_log_that_names_none() {
    assert!(!inputs().iter().any(|i| matches!(i, LogInput::Audit(_))));
    let old = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../oa-regional-session/tests/fixtures/main-entry-rule/run.oalog");
    let refused = oa_node_check::read_inputs(&old, &common::runtime()).unwrap_err();
    assert!(refused.contains("names no rule"), "{refused}");
}
