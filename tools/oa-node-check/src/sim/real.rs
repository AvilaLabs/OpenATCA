//! The regional engine as the simulator's engine (shell, docs/NODE_NETWORK.md sections 6b, 6c
//! and 11): the live lane is a [`Node`], the comparison lane is its [`Lane`], and the feed is the
//! cutoffs of the committed ZAU excerpt, as the session wrote them to its input log.
//!
//! The state machine, the world and the checks are the ones the toy engine runs with; what
//! changes is the engine behind them and the data it is fed. Every report is a report of the
//! recording, kept or lost by the plan's feed faults, and the same recording is the feed of every
//! node and every seed.

use super::rng::mix_all;
use super::world::{Scenario, FEED_END_MS};
use crate::lane::{
    event_leaf, too_far_ahead, EventLeaf, Lane, LaneSnapshot, MAX_EVENTS_PER_WINDOW,
};
use crate::machine::{origin_of, Engine};
use crate::node::{Node, NodeConfig};
use crate::{excerpt, read_inputs};
use oa_record::{window_number, CheckpointBody, Hash, WINDOW_NS};
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::input_log::{
    input_from_kind_and_body, record_kind_and_body, InputSide, LogInput,
};
use oa_regional_session::{EventKind, NormalizedEvent, ReceiptBatch, RouteTexts};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Leaves the live lane's record holds at most: the excerpt is 301 inputs, a run feeds it once.
const NODE_CAPACITY: u64 = 1 << 16;
/// A second: the engine takes cutoffs only at whole seconds of receipt time (the time resolution
/// the session selects), each later than the one before.
const SECOND_NS: i64 = 1_000_000_000;
/// How many times its own quiet log the real engine's healthy log may be (`Scenario::log_ceiling`).
const LOG_CEILING_MULTIPLE: usize = 6;
/// Leaves the comparison lane's record holds at most: 131,072, which is 16 times the 8,000 or so
/// reports a run of the feed adopts (a window of the excerpt holds 497 at most, 44 windows are
/// fed), and room for the reports a flood puts in the windows.
const LANE_CAPACITY: u64 = 1 << 17;
/// The most bytes a report encodes to as a peer is sent it: its leaf (32), the kind of record (1)
/// and a record of one cutoff with that one report. The largest report of the excerpt is 155
/// bytes; the codec's own bound for a report is 600 (`MAX_RECORD_BODY_BYTES` of the input log is
/// 8,192 reports of under 600 bytes each), and the cutoff's own fields take under 50. A test
/// encodes the largest report the codec can make (a route of sixteen fixes) and holds it under
/// this.
pub const MAX_ITEM_BYTES: usize = 1024;
/// Windows the comparison lane can adopt again in one tick: the measured cost of a window of
/// the excerpt (adopting 17.8 ms at 300 s, a copy of the lane for the snapshot of the window 2.5
/// to 8 ms, 26 ms together) at 8 windows is a fifth of a second of the one second a tick is, which
/// leaves the live lane's 10 ms a cutoff and the rest of the node four fifths of it
/// (docs/NODE_NETWORK.md section 6c).
pub const REPLAY_WINDOWS_PER_TICK: u64 = 8;
/// Windows of memory a simulated node keeps: 8, 40 s of feed, so that a cut-off of a minute
/// already takes a node past what it holds and it goes back from its log (the toy keeps 6). A
/// copy of the lane is 17 to 18 MB, so a node holds 8 of them, then those the spacing keeps.
pub const REAL_KEEP_WINDOWS: u64 = 8;
/// The reports a flooder lists for a window, from this many up to twice as many less one: twice
/// the largest window of the excerpt (497) and up to four times, above any honest window and
/// well below `MAX_EVENTS_PER_WINDOW`, whose 32,768 reports a second would be a minute of the
/// simulator's time for the leaf hashes alone.
pub const FLOOD_LEAVES: u64 = 1_024;

/// What the engines of a scenario were given and did not take, summed over every node of every
/// run: a cutoff or a window the engine refused changes nothing in it, which no check of the
/// simulator would see.
#[derive(Debug, Default)]
// A7.2: cold struct, size guard waived: one per scenario
pub struct Refusals {
    cutoffs: AtomicU64,
    cutoffs_refused: AtomicU64,
    windows: AtomicU64,
    windows_refused: AtomicU64,
    held: AtomicU64,
    too_far_ahead: AtomicU64,
}

/// The counts of [`Refusals`] at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per read of the counts
pub struct Counts {
    /// Cutoffs the live lanes were given, and those the engine refused.
    pub cutoffs: u64,
    pub cutoffs_refused: u64,
    /// Windows the comparison lanes adopted, and those the engine refused.
    pub windows: u64,
    pub windows_refused: u64,
    /// Times a report waited for a later cutoff because the node's clock was behind it.
    pub held: u64,
    /// Reports left out because they were measured more than a window after the node's clock.
    pub too_far_ahead: u64,
}

impl std::fmt::Display for Counts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "cutoffs given to the live lanes {}, refused {}; windows adopted by the comparison \
             lanes {}, refused {}; waits of a report for a clock behind it {}, reports too far \
             ahead of the clock {}",
            self.cutoffs,
            self.cutoffs_refused,
            self.windows,
            self.windows_refused,
            self.held,
            self.too_far_ahead
        )
    }
}

impl Refusals {
    pub fn counts(&self) -> Counts {
        Counts {
            cutoffs: self.cutoffs.load(Ordering::Relaxed),
            cutoffs_refused: self.cutoffs_refused.load(Ordering::Relaxed),
            windows: self.windows.load(Ordering::Relaxed),
            windows_refused: self.windows_refused.load(Ordering::Relaxed),
            held: self.held.load(Ordering::Relaxed),
            too_far_ahead: self.too_far_ahead.load(Ordering::Relaxed),
        }
    }
}

/// The regional engine of one node: both lanes.
// A7.2: cold struct, size guard waived: one per simulated node
pub struct RealEngine {
    node: Node,
    /// The last cutoff the live lane took, which a bit flip in memory is made from.
    last: Option<LogInput>,
    corrupt: bool,
    refusals: Arc<Refusals>,
    /// The receipt time of the last cutoff the live lane was given.
    last_receipt_ns: Option<i64>,
    /// Reports measured after the last cutoff's time, waiting for the cutoff they come before.
    held: Vec<NormalizedEvent>,
}

/// The change a node that computes wrong makes to the reports the comparison lane takes: the
/// altitude of the first report that has a position goes up by 1,000 ft, the same at every
/// node with the fault.
fn wrong_report(events: &mut [NormalizedEvent]) {
    for event in events {
        if let EventKind::Position { altitude_ft, .. } = &mut event.kind {
            *altitude_ft = Some(altitude_ft.unwrap_or(0).saturating_add(1_000));
            return;
        }
    }
}

impl RealEngine {
    /// A node on fresh engines, with the inputs that come before the first cutoff (the settings
    /// the session logged first) taken.
    pub fn new(origin: &str, setup: &[LogInput], refusals: Arc<Refusals>) -> Result<Self, String> {
        let runtime = excerpt::runtime()?;
        let config = NodeConfig {
            origin: origin.to_owned(),
            capacity: NODE_CAPACITY,
            keep_snapshots: false,
        };
        let lane = Lane::new(
            origin,
            excerpt::runtime()?,
            InputSide::none(),
            LANE_CAPACITY,
        )
        .map_err(|e| format!("comparison lane: {e:?}"))?;
        let node = Node::new(&config, runtime, InputSide::none())
            .map_err(|e| format!("node: {e:?}"))?
            .with_lane(lane);
        let mut engine = Self {
            node,
            last: None,
            corrupt: false,
            refusals,
            last_receipt_ns: None,
            held: Vec::new(),
        };
        for input in setup {
            engine.consume(input)?;
        }
        Ok(engine)
    }

    /// The node, for the tests that read what each lane holds.
    pub fn node(&self) -> &Node {
        &self.node
    }

    /// The cutoff as the engine is given it. The engine refuses a whole cutoff that holds a
    /// report measured after it, or that is not later than the last, so what feeds a node keeps
    /// such reports back: each waits for the first cutoff at or after its measurement, and only
    /// one more than [`crate::lane::HOLD_NS`] ahead of the cutoff it came with is left out: one that waits
    /// already is not asked again, so what is taken of a cutoff is what [`Engine::reports_of`]
    /// gives of it. `None` when the clock stands at the second of the last cutoff, and then every
    /// report waits. It is a function of the cutoffs given so far, so a node that replays its log
    /// keeps back and gives the same.
    fn admit(&mut self, batch: &ReceiptBatch) -> Option<ReceiptBatch> {
        let now = batch.receipt_ns;
        let due = self.last_receipt_ns.is_none_or(|last| now > last);
        let mut events = Vec::with_capacity(self.held.len() + batch.events.len());
        let mut held = Vec::new();
        let waiting = self.held.drain(..).map(|event| (event, true));
        let came = batch.events.iter().map(|event| (*event, false));
        for (mut event, waited) in waiting.chain(came) {
            if due && event.source_ns <= now {
                event.receipt_ns = now;
                if event.input_receipt_ns > now || event.input_receipt_ns < event.source_ns {
                    event.input_receipt_ns = now;
                }
                events.push(event);
            } else if waited || !too_far_ahead(event.source_ns, now) {
                held.push(event);
            } else {
                self.refusals.too_far_ahead.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.refusals.held.fetch_add(
            u64::try_from(held.len()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
        self.held = held;
        if !due {
            return None;
        }
        self.last_receipt_ns = Some(now);
        Some(ReceiptBatch {
            receipt_ns: now,
            source_clock_regressions: batch.source_clock_regressions,
            events,
            route_text: batch.route_text.clone(),
        })
    }

    fn lane(&self) -> Result<&Lane, String> {
        self.node.lane().ok_or_else(|| "no comparison lane".into())
    }

    fn lane_mut(&mut self) -> Result<&mut Lane, String> {
        self.node
            .lane_mut()
            .ok_or_else(|| "no comparison lane".into())
    }
}

fn step_of(event: NormalizedEvent, receipt_ns: i64) -> LogInput {
    LogInput::Step {
        batch: ReceiptBatch {
            receipt_ns,
            source_clock_regressions: 0,
            events: vec![event],
            route_text: RouteTexts::new(),
        },
        stamp: Stamp::default(),
    }
}

/// The record's kind and body of a report alone: the leaf is made of the same, with the receipt
/// times left out.
fn plain_report(event: &NormalizedEvent) -> LogInput {
    let mut plain = *event;
    plain.receipt_ns = 0;
    plain.input_receipt_ns = 0;
    step_of(plain, 0)
}

/// One window adopted in a comparison lane (the first's, or a second one's), counted in the
/// refusals of the scenario.
fn adopt_in(
    lane: &mut Lane,
    corrupt: bool,
    refusals: &Refusals,
    window: u64,
    set: &[EventLeaf],
) -> Result<CheckpointBody, String> {
    let refused_before = lane.counters().refused;
    if lane.reconciled_through().is_some_and(|done| window <= done) {
        return Err("window already reconciled".into());
    }
    let adopted = if corrupt {
        lane.adopt_with(window, set, wrong_report)
    } else {
        lane.adopt(window, set)
    };
    refusals.windows.fetch_add(1, Ordering::Relaxed);
    refusals.windows_refused.fetch_add(
        lane.counters().refused.saturating_sub(refused_before),
        Ordering::Relaxed,
    );
    let (body, _) = adopted.map_err(|e| format!("{e:?}"))?;
    Ok(body)
}

impl Engine for RealEngine {
    type Input = LogInput;
    type Item = EventLeaf;
    type Snap = Arc<LaneSnapshot>;

    fn consume(&mut self, input: &LogInput) -> Result<Option<CheckpointBody>, String> {
        let admitted;
        let input = if let LogInput::Step { batch, stamp } = input {
            let Some(batch) = self.admit(batch) else {
                return Ok(None);
            };
            admitted = LogInput::Step {
                batch,
                stamp: *stamp,
            };
            &admitted
        } else {
            input
        };
        let consumed = self.node.consume(input).map_err(|e| format!("{e:?}"))?;
        if matches!(input, LogInput::Step { .. }) {
            self.refusals.cutoffs.fetch_add(1, Ordering::Relaxed);
            if consumed.refused.is_some() {
                self.refusals
                    .cutoffs_refused
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
        if matches!(input, LogInput::Step { batch, .. } if !batch.events.is_empty()) {
            self.last = Some(input.clone());
        }
        Ok(consumed.closed)
    }

    fn is_ready(&self, window: u64) -> bool {
        self.node.lane().is_some_and(|lane| lane.is_ready(window))
    }

    fn local(&self, window: u64) -> Vec<EventLeaf> {
        self.node
            .lane()
            .map_or_else(Vec::new, |lane| lane.local(window).to_vec())
    }

    fn reports_of(input: &LogInput) -> Vec<(u64, EventLeaf)> {
        let (LogInput::Step { batch, .. } | LogInput::StepPerformance { batch, .. }) = input else {
            return Vec::new();
        };
        crate::lane::reports_of(batch)
    }

    fn windows_of(input: &LogInput) -> Vec<u64> {
        let (LogInput::Step { batch, .. } | LogInput::StepPerformance { batch, .. }) = input else {
            return Vec::new();
        };
        batch
            .events
            .iter()
            .filter(|event| event.kind.route_text().is_none())
            .filter(|event| !too_far_ahead(event.source_ns, batch.receipt_ns))
            .filter_map(|event| window_number(event.source_ns))
            .collect()
    }

    fn dropped(&self, window: u64) -> bool {
        self.node.lane().is_some_and(|lane| lane.dropped(window))
    }

    fn leaf(item: &EventLeaf) -> Hash {
        item.leaf
    }

    const MAX_ITEMS: usize = MAX_EVENTS_PER_WINDOW;
    const MAX_ITEM_BYTES: usize = MAX_ITEM_BYTES;
    const REPLAY_WINDOWS_PER_TICK: u64 = REPLAY_WINDOWS_PER_TICK;

    fn intact(item: &EventLeaf) -> bool {
        event_leaf(&item.event).is_ok_and(|leaf| leaf == item.leaf)
    }

    fn in_window(item: &EventLeaf, window: u64) -> bool {
        window_number(item.event.source_ns) == Some(window)
    }

    fn adopt(&mut self, window: u64, set: &[EventLeaf]) -> Result<CheckpointBody, String> {
        let corrupt = self.corrupt;
        let refusals = Arc::clone(&self.refusals);
        adopt_in(self.lane_mut()?, corrupt, &refusals, window, set)
    }

    fn snapshot(&self) -> Result<Arc<LaneSnapshot>, String> {
        Ok(Arc::new(self.lane()?.snapshot()?))
    }

    fn restore(&mut self, snap: &Arc<LaneSnapshot>) -> Result<(), String> {
        self.lane_mut()?.restore(snap)
    }

    type Replay = Lane;

    fn replay_begin(&self, snap: &Arc<LaneSnapshot>) -> Result<Lane, String> {
        self.lane()?.fork(snap)
    }

    fn replay_adopt(
        &self,
        lane: &mut Lane,
        window: u64,
        set: &[EventLeaf],
    ) -> Result<CheckpointBody, String> {
        adopt_in(lane, self.corrupt, &self.refusals, window, set)
    }

    fn replay_snapshot(&self, lane: &Lane) -> Result<Arc<LaneSnapshot>, String> {
        Ok(Arc::new(lane.snapshot()?))
    }

    fn replay_exchange(&mut self, lane: &mut Lane) -> Result<(), String> {
        self.lane_mut()?.exchange(lane);
        Ok(())
    }

    fn encode_input(input: &LogInput) -> Vec<u8> {
        match record_kind_and_body(input) {
            Ok((kind, body)) => {
                let mut bytes = Vec::with_capacity(body.len() + 1);
                bytes.push(kind);
                bytes.extend_from_slice(&body);
                bytes
            }
            Err(_) => Vec::new(),
        }
    }

    fn decode_input(bytes: &[u8]) -> Option<LogInput> {
        let (kind, body) = bytes.split_first()?;
        input_from_kind_and_body(*kind, body)
    }

    fn encode_item(item: &EventLeaf) -> Vec<u8> {
        let Ok((kind, body)) = record_kind_and_body(&plain_report(&item.event)) else {
            return Vec::new();
        };
        let mut bytes = Vec::with_capacity(body.len() + 33);
        bytes.extend_from_slice(&item.leaf);
        bytes.push(kind);
        bytes.extend_from_slice(&body);
        bytes
    }

    fn decode_item(bytes: &[u8]) -> Option<EventLeaf> {
        let (leaf, rest) = bytes.split_at_checked(32)?;
        let (kind, body) = rest.split_first()?;
        let leaf: Hash = leaf.try_into().ok()?;
        match input_from_kind_and_body(*kind, body)? {
            LogInput::Step { batch, .. } => {
                let [event] = batch.events.as_slice() else {
                    return None;
                };
                batch.route_text.is_empty().then_some(EventLeaf {
                    leaf,
                    event: *event,
                })
            }
            _ => None,
        }
    }

    fn corrupt_compute(&mut self) {
        self.corrupt = true;
    }

    /// A measurement no source made is applied to both lanes and the record is not told: the
    /// first position of the last cutoff the live lane took, half a second later with a bit of
    /// its latitude changed (`pick` chooses it), at the time of the next cutoff (which the
    /// engine then refuses as not later than the last, as it does for any cutoff it has had).
    /// The memory of the engine holds something the inputs do not say. The comparison lane takes
    /// it a second after the last window it reconciled, the time it computes at.
    fn flip_state(&mut self, pick: u64) {
        let Some(LogInput::Step { batch, .. }) = &self.last else {
            return;
        };
        let Some(event) = batch
            .events
            .iter()
            .find(|e| matches!(e.kind, EventKind::Position { .. }))
        else {
            return;
        };
        let mut event = *event;
        event.sequence |= 1 << 41;
        if let EventKind::Position { latitude_e7, .. } = &mut event.kind {
            *latitude_e7 ^= 1 << (pick % 20);
        }
        let event = event;
        let again = |receipt_ns: i64| {
            let mut event = event;
            event.source_ns = receipt_ns.saturating_sub(500_000_000);
            event.receipt_ns = receipt_ns;
            event.input_receipt_ns = receipt_ns;
            step_of(event, receipt_ns)
        };
        self.node
            .inject_unrecorded(&again(batch.receipt_ns.saturating_add(SECOND_NS)));
        if let Some(lane) = self.node.lane_mut() {
            if let Some(done) = lane.reconciled_through() {
                let end = i64::try_from(done.saturating_add(1))
                    .unwrap_or(i64::MAX)
                    .saturating_mul(WINDOW_NS);
                lane.inject_unrecorded(&again(end.saturating_add(SECOND_NS)));
            }
        }
    }

    /// One bit of the report: of its sequence number, or (when `pick` is odd and the report has a
    /// position) of the latitude, so that it no longer hashes to its leaf and still belongs to the
    /// window.
    fn flip_item(item: &mut EventLeaf, pick: u64) {
        let bit = (pick >> 1) % 31;
        match &mut item.event.kind {
            EventKind::Position { latitude_e7, .. } if pick & 1 == 1 => *latitude_e7 ^= 1 << bit,
            _ => item.event.sequence ^= 1 << bit,
        }
    }

    fn ingest_peer(&mut self, item: &EventLeaf) {
        let Some(LogInput::Step { batch, .. }) = &self.last else {
            return;
        };
        let input = step_of(item.event, batch.receipt_ns);
        let _ = self.node.consume(&input);
    }
}

/// The excerpt's cutoffs as the feed of every node, decoded once.
// A7.2: cold struct, size guard waived: one per process
pub struct RealScenario {
    /// What the session logged before its first cutoff.
    setup: Vec<LogInput>,
    /// The cutoffs, in order, one for each second.
    steps: Vec<(ReceiptBatch, Stamp)>,
    refusals: Arc<Refusals>,
    /// The cutoffs start over after the last, later by the length of them all.
    looped: bool,
}

impl RealScenario {
    /// The scenario of an input log's inputs: the cutoffs are its steps, and what comes before
    /// the first is the setup.
    pub fn new(inputs: Vec<LogInput>) -> Result<Self, String> {
        let mut setup = Vec::new();
        let mut steps = Vec::new();
        for input in inputs {
            match input {
                LogInput::Step { batch, stamp } => steps.push((batch, stamp)),
                other if steps.is_empty() => setup.push(other),
                _ => return Err("an input after the first cutoff that is not a cutoff".into()),
            }
        }
        if steps.is_empty() {
            return Err("the log holds no cutoff".into());
        }
        Ok(Self {
            setup,
            steps,
            refusals: Arc::default(),
            looped: false,
        })
    }

    /// The scenario with its cutoffs given over and over, for a run longer than they are.
    #[must_use]
    pub fn looped(mut self) -> Self {
        self.looped = true;
        self
    }

    /// Converts the committed recording `recording` (the file [`excerpt::RECORDING`]), runs the
    /// session over it into a scratch directory of this process's own under the temporary
    /// directory, reads its input log back and removes the directory, whatever came of it.
    pub fn from_recording(recording: &Path) -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("oa-node-sim-{}", std::process::id()));
        let made = Scratch(dir).read(recording);
        Self::new(made?)
    }

    /// The cutoffs the feed has.
    pub fn cutoffs(&self) -> usize {
        self.steps.len()
    }

    /// The cutoff of the excerpt as it was recorded.
    pub fn recorded(&self, cutoff: u64) -> Option<&ReceiptBatch> {
        self.steps
            .get(usize::try_from(cutoff).ok()?)
            .map(|(batch, _)| batch)
    }

    /// The setup inputs.
    pub fn setup(&self) -> &[LogInput] {
        &self.setup
    }

    /// Bytes of the log a node writes with the whole feed (to `FEED_END_MS`) and no fault: each
    /// cutoff as the engine encodes it, each report of it once more in the record of its window's
    /// adoption (a length of four bytes before it), and a leaf of 32 bytes of it in the summary of
    /// each of the `members` for its window. (Measured with four members: 8,546,453 bytes, of
    /// which the feed is 2,310,360 and the reports 3,760,760; this figure is within a tenth of
    /// that, see tests/real_sim.rs.)
    pub fn quiet_log_bytes(&self, members: usize) -> usize {
        let cutoffs = usize::try_from(FEED_END_MS / 1_000).unwrap_or(0);
        let mut bytes = 0usize;
        for cutoff in 0..cutoffs {
            let Ok(c) = u64::try_from(cutoff) else { break };
            let keep = vec![true; self.reports(c)];
            let receipt_ns = self.recorded(c).map_or(0, |batch| batch.receipt_ns);
            bytes = bytes.saturating_add(Self::encode_input_of(&self.input(c, receipt_ns, &keep)));
            for event in self
                .recorded(c)
                .map(|b| b.events.as_slice())
                .unwrap_or_default()
            {
                let item = EventLeaf {
                    leaf: Hash::default(),
                    event: *event,
                };
                let own = 4 + <RealEngine as Engine>::encode_item(&item).len();
                bytes = bytes.saturating_add(own + 32 * members);
            }
        }
        bytes
    }

    fn encode_input_of(input: &LogInput) -> usize {
        <RealEngine as Engine>::encode_input(input).len()
    }

    /// What the engines made by this scenario were given and refused so far.
    pub fn refusals(&self) -> &Refusals {
        &self.refusals
    }
}

/// A scratch directory that is removed when it goes out of use.
struct Scratch(PathBuf);

impl Scratch {
    fn read(&self, recording: &Path) -> Result<Vec<LogInput>, String> {
        let _ = std::fs::remove_dir_all(&self.0);
        let log = excerpt::write_log(recording, &self.0)?;
        let mut inputs = read_inputs(&log, &excerpt::runtime()?)?;
        excerpt::without_the_machine(&mut inputs);
        Ok(inputs)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Scenario for RealScenario {
    type E = RealEngine;

    fn engine(&self, id: usize) -> Result<RealEngine, String> {
        RealEngine::new(&origin_of(id), &self.setup, Arc::clone(&self.refusals))
    }

    fn first_window(&self) -> u64 {
        window_number(excerpt::FROM_NS).unwrap_or(0)
    }

    fn epoch_ms(&self) -> u64 {
        u64::try_from(excerpt::FROM_NS / 1_000_000).unwrap_or(0)
    }

    fn keep_windows(&self) -> u64 {
        REAL_KEEP_WINDOWS
    }

    fn flood_leaves(&self) -> u64 {
        FLOOD_LEAVES
    }

    /// The log of a node that is fed the whole feed and is not faulted holds each cutoff as it
    /// came, for each window it adopts one record with every report of the window (the engine's
    /// items, each with its length), and the summary of each member for the window, a leaf of 32
    /// bytes for each report: `quiet_log_bytes`. The toy's ceiling is 6.2 times
    /// its quiet log with five members and 7.5 times with four (132,549 to 162,634 bytes over
    /// seeds 1 to 3, against 1,000,000), and the ceiling of the real engine is 6 times its own.
    fn log_ceiling(&self, members: usize) -> usize {
        LOG_CEILING_MULTIPLE.saturating_mul(self.quiet_log_bytes(members))
    }

    fn reports(&self, cutoff: u64) -> usize {
        self.recorded(cutoff).map_or(0, |batch| batch.events.len())
    }

    fn input(&self, cutoff: u64, receipt_ns: i64, keep: &[bool]) -> LogInput {
        // The cutoff is stamped with the whole second the node's clock is in.
        let receipt_ns = receipt_ns.div_euclid(SECOND_NS).saturating_mul(SECOND_NS);
        let count = u64::try_from(self.steps.len()).unwrap_or(u64::MAX);
        let (cutoff, later_s) = if self.looped {
            (cutoff % count, cutoff / count * count)
        } else {
            (cutoff, 0)
        };
        let later_ns = i64::try_from(later_s)
            .unwrap_or(0)
            .saturating_mul(SECOND_NS);
        let events = self
            .recorded(cutoff)
            .map(|batch| batch.events.as_slice())
            .unwrap_or_default()
            .iter()
            .zip(keep)
            .filter(|(_, kept)| **kept)
            .map(|(event, _)| NormalizedEvent {
                receipt_ns,
                source_ns: event.source_ns.saturating_add(later_ns),
                ..*event
            })
            .collect();
        LogInput::Step {
            batch: ReceiptBatch {
                receipt_ns,
                source_clock_regressions: 0,
                events,
                route_text: RouteTexts::new(),
            },
            stamp: Stamp::default(),
        }
    }

    fn logged(input: &LogInput) -> Option<(i64, Vec<(i64, Hash)>)> {
        let (LogInput::Step { batch, .. } | LogInput::StepPerformance { batch, .. }) = input else {
            return None;
        };
        let reports = batch
            .events
            .iter()
            .filter(|event| event.kind.route_text().is_none())
            .filter_map(|event| Some((event.source_ns, event_leaf(event).ok()?)))
            .collect();
        Some((batch.receipt_ns, reports))
    }

    /// A report of an aircraft of the recording, moved a little, with a sequence number of its
    /// own: a report no node holds.
    fn fabricated(&self, window: u64, k: u64, stray: bool) -> Option<EventLeaf> {
        let template = self
            .steps
            .iter()
            .flat_map(|(batch, _)| batch.events.iter())
            .find(|event| matches!(event.kind, EventKind::Position { .. }))?;
        let at = if stray {
            window.checked_add(3)?
        } else {
            window
        };
        let offset = mix_all(&[window, k, 7]) % 4_000;
        let source_ns = i64::try_from(at)
            .ok()?
            .checked_mul(WINDOW_NS)?
            .checked_add(i64::try_from(offset).ok()?.checked_mul(1_000_000)?)?;
        let mut event = *template;
        event.source_ns = source_ns;
        event.sequence = (1 << 40) + window.checked_mul(65_536)? + k;
        if let EventKind::Position { latitude_e7, .. } = &mut event.kind {
            *latitude_e7 = latitude_e7.saturating_add(i32::try_from(k % 4_096).ok()?);
        }
        let leaf = event_leaf(&event).ok()?;
        Some(EventLeaf { leaf, event })
    }
}
