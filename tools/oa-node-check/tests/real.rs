//! The regional engine as the simulator's engine (docs/NODE_NETWORK.md sections 6b, 6c and 11):
//! what `RealEngine` does with the inputs, the reports, the snapshots and the faults of the
//! simulator, on the committed excerpt, before any network is put around it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use oa_node_check::checkpoint_file::render;
use oa_node_check::excerpt::{self, Checkpoints};
use oa_node_check::machine::Engine;
use oa_node_check::sim::real::{RealEngine, RealScenario, MAX_ITEM_BYTES};
use oa_node_check::sim::world::Scenario;
use oa_node_check::EventLeaf;
use oa_record::{compare, CheckpointBody, Verdict};
use oa_regional_session::input_log::LogInput;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The excerpt's inputs with what they say of the machine that wrote them set aside, as the
/// simulator's scenario takes them.
fn scenario() -> &'static RealScenario {
    static SCENARIO: OnceLock<RealScenario> = OnceLock::new();
    SCENARIO.get_or_init(|| {
        let mut inputs = common::inputs().clone();
        excerpt::without_the_machine(&mut inputs);
        RealScenario::new(inputs).unwrap()
    })
}

fn golden() -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/excerpt.checkpoints"),
    )
    .unwrap()
}

/// One engine and the window it adopts next.
struct Run {
    engine: RealEngine,
    next: u64,
    scenario: &'static RealScenario,
}

impl Run {
    fn new() -> Self {
        Self::of(scenario())
    }

    fn of(scenario: &'static RealScenario) -> Self {
        Self {
            engine: scenario.engine(0).unwrap(),
            next: scenario.first_window(),
            scenario,
        }
    }

    /// The cutoff as it was recorded.
    fn cutoff(&self, cutoff: u64) -> LogInput {
        let receipt = self.scenario.recorded(cutoff).unwrap().receipt_ns;
        let keep = vec![true; self.scenario.reports(cutoff)];
        self.scenario.input(cutoff, receipt, &keep)
    }

    /// Gives the engine the cutoff and adopts, in order, every window that is ready: the
    /// checkpoints of the windows adopted.
    fn feed(&mut self, cutoff: u64) -> Vec<CheckpointBody> {
        let input = self.cutoff(cutoff);
        self.engine.consume(&input).unwrap();
        let mut adopted = Vec::new();
        while self.engine.is_ready(self.next) {
            let set = self.engine.local(self.next);
            adopted.push(self.engine.adopt(self.next, &set).unwrap());
            self.next += 1;
        }
        adopted
    }

    fn feed_to(&mut self, cutoffs: u64) -> Vec<CheckpointBody> {
        (0..cutoffs).flat_map(|c| self.feed(c)).collect()
    }
}

// REQ: OA-NOD-033
#[test]
fn the_real_engine_alone_on_the_excerpt_makes_the_committed_checkpoints() {
    // Derivation: the engine behind the simulator is the node and the comparison lane that
    // `oa-node-checkpoints` runs, given the same inputs (the setup the session logged, then each
    // cutoff as recorded, with its receipt time and without the clock readings) and having each
    // window adopted when it is ready with the reports it holds (a node alone has no peer to
    // fetch from). So the text of its checkpoints is the committed file, byte for byte, and a
    // difference in what the engine takes in, in what it reports a window to hold or in how it
    // adopts it, is a difference of that text.
    let mut run = Run::new();
    run.feed_to(scenario().cutoffs() as u64);
    let node = run.engine.node();
    let text = render(&Checkpoints {
        live: node.checkpoints(),
        lane: node.lane().unwrap().checkpoints(),
    });
    assert_eq!(text, golden());
}

/// The largest report the codec can make: a route of the most fixes, with the longest names.
fn largest_report() -> EventLeaf {
    use oa_regional_session::{EventKind, RouteFixInput};
    let mut event = scenario().fabricated(358_938_000, 1, false).unwrap().event;
    let fix = RouteFixInput {
        name: [b'Z'; 8],
        region: [b'K'; 4],
        latitude_e7: i32::MIN,
        longitude_e7: i32::MAX,
    };
    event.kind = EventKind::Route {
        plan_id: [0xff; 12],
        meter_fix: [b'M'; 8],
        fix_count: 16,
        fixes: [fix; 16],
    };
    event.source_ns = i64::MAX / 2;
    EventLeaf {
        leaf: oa_node_check::event_leaf(&event).unwrap(),
        event,
    }
}

// REQ: OA-NOD-033
#[test]
fn reports_and_cutoffs_are_encoded_and_decoded_with_the_input_log_s_codec_and_the_bound_holds() {
    // Derivation: a report is sent as its leaf and the record of the report alone (the kind
    // byte and the body the input log writes, with the node's own receipt times left out, as the
    // leaf is made of); a cutoff is sent as the record the log holds. So every report the
    // excerpt feeds comes back as the same leaf, the same report with the receipt times zero, and
    // intact; every cutoff comes back equal; a truncated or extended encoding is refused, and the
    // largest report the codec makes (sixteen fixes) is under the bound the machine's buckets are
    // sized with.
    let mut largest = 0;
    for cutoff in 0..scenario().cutoffs() as u64 {
        let input = Run::new().cutoff(cutoff);
        let bytes = RealEngine::encode_input(&input);
        assert_eq!(RealEngine::decode_input(&bytes), Some(input));
        assert_eq!(RealEngine::decode_input(&bytes[..bytes.len() - 1]), None);
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(RealEngine::decode_input(&longer), None);
    }
    let mut seen = 0;
    for cutoff in 0..scenario().cutoffs() as u64 {
        for event in &scenario().recorded(cutoff).unwrap().events {
            let leaf = oa_node_check::event_leaf(event).unwrap();
            let item = EventLeaf {
                leaf,
                event: *event,
            };
            let bytes = RealEngine::encode_item(&item);
            largest = largest.max(bytes.len());
            let back = RealEngine::decode_item(&bytes).unwrap();
            assert_eq!(back.leaf, leaf);
            assert!(RealEngine::intact(&back));
            assert_eq!((back.event.receipt_ns, back.event.input_receipt_ns), (0, 0));
            assert_eq!(oa_node_check::event_leaf(&back.event).unwrap(), leaf);
            assert_eq!(RealEngine::decode_item(&bytes[..bytes.len() - 1]), None);
            assert_eq!(RealEngine::decode_item(&bytes[..31]), None);
            seen += 1;
        }
    }
    assert!(seen > 20_000, "{seen} reports");
    assert!(largest < 200, "the largest of the excerpt is {largest}");
    let worst = largest_report();
    let bytes = RealEngine::encode_item(&worst);
    assert!(bytes.len() <= MAX_ITEM_BYTES, "{} bytes", bytes.len());
    assert_eq!(RealEngine::decode_item(&bytes).unwrap().leaf, worst.leaf);
}

/// The checkpoints of the comparison lane of two runs, window by window.
fn verdicts(a: &[CheckpointBody], b: &[CheckpointBody]) -> Vec<Verdict> {
    a.iter().zip(b).map(|(x, y)| compare(x, y)).collect()
}

// REQ: OA-NOD-033
#[test]
fn an_engine_given_a_changed_report_after_the_input_hash_is_made_computes_wrong_the_same_way_everywhere(
) {
    // Derivation: `corrupt_compute` changes the first report with a position of each window
    // after the record, the leaves and the input hash are made, so a corrupted lane checkpoints
    // the same record, size and inputs as a healthy one and another state, from the first window
    // it adopts with a position on (a compute fault, which is what `compare` says for the same
    // inputs and another state), and two corrupted lanes make the same state as each other.
    let (mut healthy, mut a, mut b) = (Run::new(), Run::new(), Run::new());
    let first = scenario().first_window();
    let (mut h, mut wa, mut wb) = (Vec::new(), Vec::new(), Vec::new());
    for cutoff in 0..80 {
        if cutoff == 30 {
            a.engine.corrupt_compute();
            b.engine.corrupt_compute();
        }
        h.extend(healthy.feed(cutoff));
        wa.extend(a.feed(cutoff));
        wb.extend(b.feed(cutoff));
    }
    assert!(h.len() >= 12, "{} windows", h.len());
    let kinds = verdicts(&h, &wa);
    let at = (a.next - first) as usize;
    assert_eq!(wa.len(), at);
    // Windows adopted before the fault was on are the same; every one after it is a compute
    // fault, and what is the same in them is the record.
    let before = kinds.iter().take_while(|v| **v == Verdict::Agree).count();
    assert!(before >= 5, "{before} windows before the fault");
    assert!(
        kinds.len() - before >= 5,
        "{} windows with the fault",
        kinds.len() - before
    );
    assert!(kinds[before..].iter().all(|v| *v == Verdict::Compute));
    for (x, y) in h.iter().zip(&wa) {
        assert_eq!(
            (x.size, x.root, x.inputs, x.window),
            (y.size, y.root, y.inputs, y.window)
        );
    }
    assert_eq!(wa, wb, "two lanes with the fault make the same wrong state");
}

// REQ: OA-NOD-033
#[test]
fn a_bit_flip_in_the_engine_s_memory_changes_the_state_of_both_lanes_and_not_their_record() {
    // Derivation: `flip_state` applies a measurement no source made (the first position of the
    // last cutoff, half a second later, with one bit of its latitude changed) to the live lane
    // and the comparison lane without telling the record. The lanes' next checkpoints have the record, the size and the inputs of a lane
    // that was not flipped and another state: a compute fault, not a difference of inputs.
    let (mut healthy, mut flipped) = (Run::new(), Run::new());
    let (mut hl, mut fl) = (Vec::new(), Vec::new());
    let (mut h, mut f) = (Vec::new(), Vec::new());
    for cutoff in 0..60 {
        if cutoff == 20 {
            flipped.engine.flip_state(5);
        }
        h.extend(healthy.feed(cutoff));
        f.extend(flipped.feed(cutoff));
    }
    hl.extend(healthy.engine.node().checkpoints());
    fl.extend(flipped.engine.node().checkpoints());
    let lane: Vec<Verdict> = verdicts(&h, &f);
    assert!(lane.iter().take(3).all(|v| *v == Verdict::Agree));
    assert!(
        lane.iter().skip(5).all(|v| *v == Verdict::Compute),
        "{lane:?}"
    );
    let live = verdicts(&hl, &fl);
    assert!(live.contains(&Verdict::Compute), "{live:?}");
    for (x, y) in h.iter().zip(&f) {
        assert_eq!((x.size, x.root, x.inputs), (y.size, y.root, y.inputs));
    }
    for (x, y) in hl.iter().zip(&fl) {
        assert_eq!((x.size, x.root, x.inputs), (y.size, y.root, y.inputs));
    }
}

// REQ: OA-NOD-033
#[test]
fn a_bit_flip_in_a_report_makes_it_fail_its_leaf_and_leaves_it_in_its_window() {
    // Derivation: a flipped bit of the sequence number or of the latitude is a report that no
    // longer hashes to the leaf it was given and still has the measurement time of its window,
    // so `verify` refuses it for the first reason and not the second, for every report of a
    // window of the excerpt and every pick of the flip, and a flipped report is never the same
    // report as the one it was.
    let mut run = Run::new();
    run.feed_to(8);
    let window = scenario().first_window();
    let items = run.engine.local(window);
    assert!(items.len() > 100);
    for item in &items {
        assert!(RealEngine::verify(item, window));
        for pick in 0..64u64 {
            let mut spoiled = *item;
            RealEngine::flip_item(&mut spoiled, pick);
            assert_ne!(spoiled.event, item.event, "pick {pick}");
            assert!(!RealEngine::intact(&spoiled), "pick {pick}");
            assert!(RealEngine::in_window(&spoiled, window), "pick {pick}");
            assert!(!RealEngine::verify(&spoiled, window));
        }
    }
}

// REQ: OA-NOD-033
#[test]
fn the_comparison_lane_goes_back_to_a_snapshot_and_adopts_again_as_a_lane_that_never_went_forward()
{
    // Derivation: a snapshot is a copy of the comparison lane's engine, record, picture and
    // checkpoints. A lane that adopted ten windows and went back to the snapshot of the sixth
    // (twice, to show that the snapshot is left as it was), and adopted the sixth to the tenth
    // again with one report more in the seventh, has the checkpoints of a lane that adopted the
    // first ten windows once with that report in the seventh; and the live lane did not move.
    let mut run = Run::new();
    let mut snaps = Vec::new();
    let mut bodies = Vec::new();
    let mut sets: Vec<Vec<EventLeaf>> = Vec::new();
    for cutoff in 0..70 {
        let input = run.cutoff(cutoff);
        run.engine.consume(&input).unwrap();
        while run.engine.is_ready(run.next) && sets.len() < 10 {
            let set = run.engine.local(run.next);
            snaps.push(run.engine.snapshot().unwrap());
            bodies.push(run.engine.adopt(run.next, &set).unwrap());
            sets.push(set);
            run.next += 1;
        }
    }
    assert_eq!(sets.len(), 10);
    let first = scenario().first_window();
    let live_before = run.engine.node().checkpoints();
    let extra = scenario().fabricated(first + 6, 3, false).unwrap();
    let mut redone = Vec::new();
    for round in 0..2 {
        run.engine.restore(&snaps[6]).unwrap();
        redone.clear();
        for (i, set) in sets.iter().enumerate().skip(6) {
            let mut set = set.clone();
            if i == 6 {
                set.push(extra);
            }
            redone.push(run.engine.adopt(first + i as u64, &set).unwrap());
        }
        assert_eq!(redone.len(), 4, "round {round}");
    }
    assert_eq!(run.engine.node().checkpoints(), live_before);
    let mut fresh = scenario().engine(1).unwrap();
    // The reference lane takes the same sets from the start (its origin is its own, so the
    // bodies are compared without it).
    for (i, set) in sets.iter().enumerate() {
        let mut set = set.clone();
        if i == 6 {
            set.push(extra);
        }
        let want = fresh.adopt(first + i as u64, &set).unwrap();
        if i >= 6 {
            let got = &redone[i - 6];
            assert_eq!(
                (want.size, want.root, want.inputs, want.state, want.window),
                (got.size, got.root, got.inputs, got.state, got.window),
                "window {i}"
            );
        } else {
            assert_eq!(want.state, bodies[i].state);
        }
    }
    assert_ne!(redone[0].state, bodies[6].state);
}

// REQ: OA-NOD-033
#[test]
fn a_cutoff_is_stamped_with_the_whole_second_of_the_node_s_clock_and_the_engine_s_refusals_are_counted(
) {
    // Derivation: the engine takes a cutoff only at a whole second of receipt time, later than
    // the last; a node's clock reads a few tens of milliseconds past it. The scenario stamps the
    // cutoff with the second the clock is in, so a feed whose clock is 37 ms late is the feed as
    // it was recorded and the engine refuses nothing of it; a cutoff given at a time that is not
    // a whole second (given to the engine directly) is refused and counted, and the record
    // holds it all the same. A cutoff at a second the node has had is not given to the engine:
    // its reports wait for the next (the second one given then waits with the first).
    // A scenario of its own: the counts are those of the engines it made, and the other tests
    // of this file run beside this one.
    let mut inputs = common::inputs().clone();
    excerpt::without_the_machine(&mut inputs);
    let own: &'static RealScenario = Box::leak(Box::new(RealScenario::new(inputs).unwrap()));
    let late = own.input(7, own.recorded(7).unwrap().receipt_ns + 37_000_000, &[]);
    let on_time = own.input(7, own.recorded(7).unwrap().receipt_ns, &[]);
    assert_eq!(late, on_time);
    let before = own.refusals().counts();
    let mut run = Run::of(own);
    run.feed_to(30);
    let counts = own.refusals().counts();
    assert_eq!(counts.cutoffs - before.cutoffs, 30);
    assert_eq!(
        counts.cutoffs_refused, before.cutoffs_refused,
        "an unfaulted feed is not refused"
    );
    assert_eq!((counts.held, counts.too_far_ahead), (0, 0));
    let mut off = run.cutoff(30);
    let LogInput::Step { batch, .. } = &mut off else {
        panic!("a cutoff")
    };
    batch.receipt_ns += 37_000_000;
    let size = run.engine.node().size();
    run.engine.consume(&off).unwrap();
    run.engine.consume(&run.cutoff(30)).unwrap();
    run.engine.consume(&run.cutoff(30)).unwrap();
    let again = own.refusals().counts();
    assert_eq!(again.cutoffs - counts.cutoffs, 1);
    assert_eq!(again.cutoffs_refused - counts.cutoffs_refused, 1);
    assert_eq!(run.engine.node().size(), size + 1);
    let reports = u64::try_from(own.reports(30)).unwrap();
    assert!(reports > 0);
    assert_eq!(
        again.held - counts.held,
        reports + 2 * reports,
        "the first's wait at the first and the second, the second's at the second"
    );
}

/// The sets of the first `count` windows, as a node alone holds them.
fn first_sets(count: usize) -> Vec<Vec<EventLeaf>> {
    let mut run = Run::new();
    let mut sets = Vec::new();
    for cutoff in 0..120 {
        let input = run.cutoff(cutoff);
        run.engine.consume(&input).unwrap();
        while run.engine.is_ready(run.next) && sets.len() < count {
            sets.push(run.engine.local(run.next));
            run.next += 1;
        }
    }
    assert_eq!(sets.len(), count);
    sets
}

// REQ: OA-NOD-033
#[test]
fn going_back_to_a_snapshot_of_the_real_engine_gives_the_states_of_a_lane_that_never_went_forward()
{
    // Derivation: a snapshot is a copy of the comparison lane as it was, so a lane
    // that went back to the snapshot of any of eight windows, after adopting reports it later
    // took out, and adopted the rest again, has at each window the state of a lane that took
    // the same sets once.
    let first = scenario().first_window();
    let sets = first_sets(8);
    // The reports a node held for the windows from the second on, that it takes out again.
    let with_extra = |i: usize| {
        let mut set = sets[i].clone();
        if i >= 1 {
            set.push(scenario().fabricated(first + i as u64, 4, false).unwrap());
        }
        set
    };
    for back in 0..8 {
        let mut engine = scenario().engine(2).unwrap();
        let mut snaps = Vec::new();
        for i in 0..8 {
            snaps.push(engine.snapshot().unwrap());
            engine.adopt(first + i as u64, &with_extra(i)).unwrap();
        }
        engine.restore(&snaps[back]).unwrap();
        let mut once = scenario().engine(1).unwrap();
        for i in 0..back {
            once.adopt(first + i as u64, &with_extra(i)).unwrap();
        }
        for (i, set) in sets.iter().enumerate().skip(back) {
            let want = once.adopt(first + i as u64, set).unwrap();
            let got = engine.adopt(first + i as u64, set).unwrap();
            assert_eq!(got.state, want.state, "back to {back}, window {i}");
            assert_eq!(
                (got.size, got.root, got.inputs),
                (want.size, want.root, want.inputs)
            );
        }
    }
}

// REQ: OA-NOD-033
#[test]
fn a_second_lane_of_the_real_engine_from_any_snapshot_gives_the_states_of_a_lane_that_replayed_from_the_start(
) {
    // Derivation: a second lane is made from a snapshot of the comparison lane, adopts the
    // windows from it (the first lane meanwhile adopts others, which it does not see), and
    // takes the place of the first in one step. For each of eight windows the second lane starts
    // from the snapshot before it, with a report more in each window from the second on than
    // the first lane had; after the exchange the lane gives, for a ninth window, the checkpoint
    // of a lane that took the same sets once from the first window, and so does a snapshot of
    // the second lane taken before the exchange.
    let first = scenario().first_window();
    let sets = first_sets(9);
    let extra = |i: usize| {
        let mut set = sets[i].clone();
        if i >= 1 {
            set.push(scenario().fabricated(first + i as u64, 4, false).unwrap());
        }
        set
    };
    for back in 0..8 {
        let mut engine = scenario().engine(2).unwrap();
        let mut snaps = Vec::new();
        for (i, set) in sets.iter().enumerate().take(8) {
            snaps.push(engine.snapshot().unwrap());
            engine.adopt(first + i as u64, set).unwrap();
        }
        let mut lane = engine.replay_begin(&snaps[back]).unwrap();
        for i in back..8 {
            engine
                .replay_adopt(&mut lane, first + i as u64, &extra(i))
                .unwrap();
        }
        let snap_of_second = engine.replay_snapshot(&lane).unwrap();
        engine.replay_exchange(&mut lane).unwrap();
        let mut once = scenario().engine(1).unwrap();
        for (i, set) in sets.iter().enumerate().take(8) {
            let set = if i < back { set.clone() } else { extra(i) };
            once.adopt(first + i as u64, &set).unwrap();
        }
        let want = once.adopt(first + 8, &sets[8]).unwrap();
        let got = engine.adopt(first + 8, &sets[8]).unwrap();
        let same = |a: &oa_record::CheckpointBody, b: &oa_record::CheckpointBody| {
            (a.size, a.root, a.inputs, a.state) == (b.size, b.root, b.inputs, b.state)
        };
        assert!(same(&got, &want), "back to {back}");
        // A snapshot of the second lane is a copy of the state it had at its end.
        engine.restore(&snap_of_second).unwrap();
        assert!(
            same(&engine.adopt(first + 8, &sets[8]).unwrap(), &want),
            "back to {back}"
        );
    }
}

// REQ: OA-NOD-033
#[test]
fn a_comparison_lane_replaced_by_its_copy_before_every_window_has_the_states_of_one_never_copied() {
    // Derivation: a copy of the lane holds everything the next window is computed from, so a lane
    // put back to a copy of itself before each of twenty windows (a copy of a copy of a copy)
    // has the checkpoints of a lane that was never copied, the drawn picture included. The
    // excerpt is dense enough for data blocks to be moved out of each other's way from the third
    // window on, and a block keeps the place it had in the last frame while that is clear, so
    // the places are part of what the copy must hold.
    let first = scenario().first_window();
    let sets = first_sets(20);
    let mut once = scenario().engine(1).unwrap();
    let mut copied = scenario().engine(1).unwrap();
    for (i, set) in sets.iter().enumerate() {
        let snap = copied.snapshot().unwrap();
        copied.restore(&snap).unwrap();
        let window = first + i as u64;
        let want = once.adopt(window, set).unwrap();
        assert_eq!(copied.adopt(window, set).unwrap(), want, "window {i}");
    }
}

// REQ: OA-NOD-033
#[test]
fn a_report_measured_after_the_node_s_clock_waits_for_the_cutoff_it_comes_before() {
    // Derivation: the engine refuses a whole cutoff that holds one report measured after it. The
    // excerpt's cutoffs hold reports measured up to 990 ms before them, so a clock any time behind
    // has some in each cutoff. They wait: with the clock 100 ms or 1.4 s behind the engine refuses
    // no cutoff, no report is left out, and the windows that closed hold the same reports as
    // at a node whose clock is right (40 cutoffs are 8 windows of 5 s; those waiting at the end
    // are of the last). A clock 37 ms ahead stamps the same second and nothing waits. A clock 7.4 s
    // behind is more than a window off: its reports are left out and counted, and still no cutoff
    // is refused for them.
    let mut inputs = common::inputs().clone();
    excerpt::without_the_machine(&mut inputs);
    let own: &'static RealScenario = Box::leak(Box::new(RealScenario::new(inputs).unwrap()));
    let first = own.first_window();
    let leaves = |engine: &RealEngine| -> Vec<Vec<oa_record::Hash>> {
        (0..6)
            .map(|i| {
                let mut of: Vec<oa_record::Hash> =
                    engine.local(first + i).iter().map(|e| e.leaf).collect();
                of.sort_unstable();
                of
            })
            .collect()
    };
    let run = |behind_ms: i64| {
        let mut engine = own.engine(0).unwrap();
        let before = own.refusals().counts();
        for cutoff in 0..40 {
            let batch = own.recorded(cutoff).unwrap();
            assert!(!batch.events.is_empty());
            let keep = vec![true; own.reports(cutoff)];
            let input = own.input(cutoff, batch.receipt_ns - behind_ms * 1_000_000, &keep);
            engine.consume(&input).unwrap();
        }
        let after = own.refusals().counts();
        assert_eq!(after.cutoffs - before.cutoffs, 40);
        assert_eq!(
            after.cutoffs_refused, before.cutoffs_refused,
            "{behind_ms} ms behind"
        );
        (
            leaves(&engine),
            after.held - before.held,
            after.too_far_ahead - before.too_far_ahead,
        )
    };
    let (right, held, left_out) = run(-37);
    assert!(right.iter().all(|of| !of.is_empty()));
    assert_eq!((held, left_out), (0, 0));
    for behind_ms in [100, 1_406] {
        let (windows, held, left_out) = run(behind_ms);
        assert!(held > 0);
        assert_eq!(left_out, 0);
        assert!(windows == right, "{behind_ms} ms behind");
    }
    assert!(run(7_400).2 > 0);
}

// REQ: OA-NOD-056
#[test]
fn what_is_read_back_of_a_cutoff_is_what_the_comparison_lane_took_of_it() {
    // Derivation: `reports_of` is what a node reads back from its log of a window its lane dropped.
    // Three clocks are given to the engine: 1.4 s behind, where every report waits for its cutoff and
    // none is left out; 7.4 s behind, where all are; and one that stands 6 s behind and 5 s behind
    // in turn (its stamps come in pairs, and the engine takes no cutoff at a stamp it has had). The
    // reports of the excerpt are at most 990 ms old when their cutoff comes, so of a cutoff 6 s
    // behind none is taken and of one 5 s behind all are: some and not all. For each window ready
    // at the end the two sets of leaves are the same.
    let mut inputs = common::inputs().clone();
    excerpt::without_the_machine(&mut inputs);
    let own: &'static RealScenario = Box::leak(Box::new(RealScenario::new(inputs).unwrap()));
    let first = own.first_window();
    let mut counts = Vec::new();
    for behind in [
        (|_| 1_400) as fn(u64) -> i64,
        |_| 7_400,
        |cutoff| if cutoff % 2 == 0 { 6_000 } else { 5_000 },
    ] {
        let mut engine = own.engine(0).unwrap();
        let (mut read, mut came) = (std::collections::BTreeMap::new(), 0);
        for cutoff in 0..60 {
            let batch = own.recorded(cutoff).unwrap();
            let keep = vec![true; own.reports(cutoff)];
            let receipt_ns = batch.receipt_ns - behind(cutoff) * 1_000_000;
            let input = own.input(cutoff, receipt_ns, &keep);
            engine.consume(&input).unwrap();
            came += keep.len();
            let of: Vec<u64> = RealEngine::windows_of(&input);
            let reports = RealEngine::reports_of(&input);
            assert_eq!(of, reports.iter().map(|r| r.0).collect::<Vec<u64>>());
            for (window, item) in reports {
                read.entry(window)
                    .or_insert_with(std::collections::BTreeSet::new)
                    .insert(item.leaf);
            }
        }
        let mut total = 0;
        for window in (first..).take_while(|w| engine.is_ready(*w)) {
            let took: std::collections::BTreeSet<oa_record::Hash> =
                engine.local(window).iter().map(|e| e.leaf).collect();
            assert_eq!(took, read.remove(&window).unwrap_or_default(), "{window}");
            total += took.len();
        }
        counts.push((total, came));
    }
    assert!(counts[0].0 > 0);
    assert_eq!(counts[1].0, 0);
    assert!(counts[2].0 > 0 && counts[2].0 < counts[0].0, "{counts:?}");
}

// REQ: OA-NOD-033
#[test]
fn a_window_adopted_again_without_going_back_is_refused() {
    // Derivation: the machine goes back before it adopts a window again; an engine that took
    // one twice would be a state that no checkpoint describes, so it says no, as the toy does,
    // for the window it adopted last and for one before it, and it takes the next.
    let mut run = Run::new();
    run.feed_to(40);
    let first = scenario().first_window();
    assert!(run.next > first + 3);
    for window in [first, run.next - 1] {
        assert!(run.engine.adopt(window, &run.engine.local(window)).is_err());
    }
    let set = run.engine.local(run.next);
    assert!(run.engine.adopt(run.next, &set).is_ok());
}

/// A path under the temporary directory that is removed when it goes out of use.
struct Fresh(PathBuf);

impl Drop for Fresh {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// REQ: OA-NOD-033
#[test]
fn the_scenario_made_from_the_recording_has_the_cutoffs_of_the_log_and_leaves_nothing_behind() {
    // Derivation: `RealScenario::from_recording` converts the recording, runs the session over
    // it and reads the log it wrote, in a directory of its own under the temporary directory
    // that it removes, so the scenario has the cutoffs the committed excerpt has (300) and the
    // directory is gone, whatever happened.
    let recording = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(excerpt::RECORDING_DIR)
        .join(excerpt::RECORDING);
    let dir = Fresh(std::env::temp_dir().join(format!("oa-node-sim-{}", std::process::id())));
    let made = RealScenario::from_recording(&recording).unwrap();
    assert_eq!(made.cutoffs(), scenario().cutoffs());
    assert_eq!(made.cutoffs(), 300);
    assert_eq!(made.setup(), scenario().setup());
    for cutoff in [0, 1, 150, 299] {
        assert_eq!(made.recorded(cutoff), scenario().recorded(cutoff));
    }
    assert!(!dir.0.exists());
    assert!(RealScenario::from_recording(&dir.0.join("zau-2026.11.14-2100-2105Z.oaf")).is_err());
    assert!(!dir.0.exists());
}
