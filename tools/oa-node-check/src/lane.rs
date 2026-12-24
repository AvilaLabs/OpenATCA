//! The comparison lane of a node (shell, docs/NODE_NETWORK.md section 6).
//!
//! A node runs two lanes. The live lane (`node::Node`) computes the controller's picture from the
//! node's own sources only, as before; nothing a peer sends enters it. The comparison lane is a
//! second engine that computes state over the reconciled input set of each closed window:
//!
//! 1. Each report is placed in a window by its measurement (source) time, never by when it
//!    arrived, and is identified by a leaf hash that leaves out the node-local receipt times.
//! 2. A window is ready when the node has seen a cutoff `LATE_NS` past its end. Nodes then
//!    exchange the window's input hash and list of leaf hashes ([`Lane::summary`]); any report a
//!    node lacks is fetched and accepted only if it hashes to its leaf ([`Lane::adopt`]).
//! 3. Only then is the comparison engine stepped, once, with the window's reports in a fixed
//!    order (source time, sequence, leaf hash) and a receipt time the rule fixes (the end of the
//!    window), and the state hash checkpointed.
//!
//! So a report inside the window at one node and outside at another is a fetch, a counted event,
//! never an alarm. An alarm is raised only when two nodes with the same reconciled input hash
//! have different state hashes ([`alarm_nodes`]): a compute fault.

use crate::node::NodeError;
use oa_record::{
    compare, leaf_hash_parts, picture_hash, window_number, CheckpointBody, Hash, InputHasher,
    MerkleError, MerkleTree, Verdict, Window, WINDOW_NS,
};
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::input_log::{
    apply_with, record_kind_and_body, Evidence, InputSide, LogInput,
};
use oa_regional_session::runtime::{regional_checkpoint_clone, RegionalRuntime};
use oa_regional_session::{NormalizedEvent, ReceiptBatch, RouteTexts};
use std::collections::{BTreeMap, VecDeque};

/// How long after the end of a window a cutoff must be before the window is ready: 5 s of receipt
/// time (one window), set from a measurement. `oa-lateness` read the ADS-B recording
/// `derived/nas-hour-20261119/conus-2050-2200.oaf` (unsealed, 19 Nov 2026 21:00 to 22:00 UTC) and
/// took, for each of 4,425,128 surveillance reports, the time from measurement to receipt: mean
/// 490 ms, median 490 ms, 90th percentile 890 ms, 99th, 99.9th and 99.99th percentiles 990 ms,
/// maximum 990 ms, none later than 5 s. The spread is the one-second snapshot the archive was
/// cut from, so the maximum is just under one second. 5 s is five times that maximum. No other
/// source kind (flight, route, weather, adaptation) has recorded data to measure, so for those
/// the figure is a margin, not a measurement, and live network delay is not in an archive; both
/// are to be remeasured on the first live feed.
pub const LATE_NS: i64 = WINDOW_NS;
/// How far ahead of the cutoff it came with a report may be measured and still be taken, in its
/// turn, by a node whose clock is behind: a window. A clock further behind than that is not a lag
/// to bridge but a fault to be told, and the report is left out.
pub const HOLD_NS: i64 = WINDOW_NS;
/// Windows a lane holds reports for at once: the one filling, the one waiting out `LATE_NS`, and
/// up to 62 more while peers are reconciled (5 minutes of lag at 5 s a window).
pub const MAX_OPEN_WINDOWS: usize = 64;
/// Reports one window holds: 32,768. The largest window of the committed ZAU excerpt holds 497
/// reports (66 times less) and a whole-US window of 5 s averages 6,146 (5.3 times less, measured
/// by `oa-lateness` on a CONUS hour). A report past the cap is counted, not held, and which
/// ones those are depends on the order they arrived in, so two nodes may hold different 32,768
/// of a larger window; the union of what they list is adopted by both (see `adopt`).
pub const MAX_EVENTS_PER_WINDOW: usize = 1 << 15;
/// Comparison checkpoints a lane keeps (the same bound as the live lane's).
pub const MAX_LANE_CHECKPOINTS: usize = crate::node::MAX_CHECKPOINTS;

/// One report with its leaf hash.
// A7.2: cold struct, size guard waived: one per report in an open window
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventLeaf {
    pub leaf: Hash,
    pub event: NormalizedEvent,
}

/// What the lane counts instead of alarming.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per lane
pub struct LaneCounters {
    /// Reports this lane lacked at reconciliation and fetched from a peer.
    pub fetched: u64,
    /// Reports that reached the lane after their window was reconciled.
    pub late: u64,
    /// Reports past `MAX_EVENTS_PER_WINDOW`.
    pub over_budget: u64,
    /// Reports that carry route text, which the lane does not reconcile in stage 1.
    pub unsupported: u64,
    /// Windows reconciled.
    pub windows: u64,
    /// Windows the engine refused to step over: the checkpoint of such a window has the state
    /// of the one before.
    pub refused: u64,
}

/// Why a window could not be reconciled.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: error value on the refusal path
pub enum LaneError {
    /// A report offered for the window does not hash to the leaf it came with: refused whole.
    HashMismatch,
    /// A report whose measurement time is outside the window.
    WrongWindow,
    Encode(String),
    Record(MerkleError),
    Node(NodeError),
}

/// What a lane sends a peer for a window: the window's input hash and its leaf hashes.
// A7.2: cold struct, size guard waived: one per window and peer
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub window: u64,
    pub inputs: Hash,
    pub leaves: Vec<Hash>,
}

/// The comparison lane's computing state at a window boundary: the engine, the record of the
/// reports it stepped over, the picture hash, which window it reconciled last and the
/// checkpoints it made. What the lane holds for windows still waiting (`windows`, the watermark)
/// and its counters are not part of it: they are of the feed and of the run, not of the state a
/// revision goes back to.
// A7.2: cold struct, size guard waived: one per window held back
pub struct LaneSnapshot {
    runtime: RegionalRuntime,
    tree: MerkleTree,
    picture: Hash,
    reconciled_through: Option<u64>,
    checkpoints: VecDeque<CheckpointBody>,
}

/// The second engine of a node and what it holds.
// A7.2: cold struct, size guard waived: one per node
pub struct Lane {
    origin: String,
    runtime: Box<RegionalRuntime>,
    side: Box<InputSide>,
    windows: BTreeMap<u64, Vec<EventLeaf>>,
    /// The first and last window a report of which was dropped for lack of room.
    dropped: Option<(u64, u64)>,
    watermark_ns: i64,
    reconciled_through: Option<u64>,
    tree: MerkleTree,
    picture: Hash,
    checkpoints: VecDeque<CheckpointBody>,
    counters: LaneCounters,
}

/// The leaf of a report: the hash of the report as the input log would write it alone, with the
/// receipt times, which belong to the node, left out.
pub fn event_leaf(event: &NormalizedEvent) -> Result<Hash, LaneError> {
    let mut plain = *event;
    plain.receipt_ns = 0;
    plain.input_receipt_ns = 0;
    let step = LogInput::Step {
        batch: ReceiptBatch {
            receipt_ns: 0,
            source_clock_regressions: 0,
            events: vec![plain],
            route_text: RouteTexts::new(),
        },
        stamp: Stamp::default(),
    };
    let (kind, body) = record_kind_and_body(&step).map_err(LaneError::Encode)?;
    Ok(leaf_hash_parts(&[
        b"openatca.node.report.v1\0",
        &[kind],
        &body,
    ]))
}

/// Whether a report measured at `source_ns` is too far ahead of the cutoff at `receipt_ns` it came
/// with to be taken at all. It is asked once of a report, of that cutoff.
pub fn too_far_ahead(source_ns: i64, receipt_ns: i64) -> bool {
    source_ns.saturating_sub(receipt_ns) > HOLD_NS
}

/// The reports of a cutoff that a lane takes, each with its window: those without route text,
/// with a measurement time and a leaf, and not too far ahead of the cutoff.
pub fn reports_of(batch: &ReceiptBatch) -> Vec<(u64, EventLeaf)> {
    batch
        .events
        .iter()
        .filter(|event| event.kind.route_text().is_none())
        .filter(|event| !too_far_ahead(event.source_ns, batch.receipt_ns))
        .filter_map(|event| {
            let window = window_number(event.source_ns)?;
            let leaf = event_leaf(event).ok()?;
            Some((
                window,
                EventLeaf {
                    leaf,
                    event: *event,
                },
            ))
        })
        .collect()
}

/// A span of windows widened to take in `window`.
pub(crate) fn widened(span: Option<(u64, u64)>, window: u64) -> (u64, u64) {
    span.map_or((window, window), |(first, last)| {
        (first.min(window), last.max(window))
    })
}

fn window_end_ns(window: u64) -> i64 {
    i64::try_from(window.saturating_add(1))
        .unwrap_or(i64::MAX)
        .saturating_mul(WINDOW_NS)
}

impl Lane {
    pub fn new(
        origin: &str,
        runtime: RegionalRuntime,
        side: InputSide,
        capacity: u64,
    ) -> Result<Self, MerkleError> {
        Ok(Self {
            origin: origin.to_owned(),
            runtime: Box::new(runtime),
            side: Box::new(side),
            windows: BTreeMap::new(),
            dropped: None,
            watermark_ns: i64::MIN,
            reconciled_through: None,
            tree: MerkleTree::new(capacity)?,
            picture: picture_hash(&[]),
            checkpoints: VecDeque::new(),
            counters: LaneCounters::default(),
        })
    }

    /// The last window this lane reconciled, if it reconciled one.
    pub fn reconciled_through(&self) -> Option<u64> {
        self.reconciled_through
    }

    pub fn counters(&self) -> LaneCounters {
        self.counters
    }

    pub fn checkpoints(&self) -> Vec<CheckpointBody> {
        self.checkpoints.iter().cloned().collect()
    }

    /// Takes in the reports of one cutoff, by measurement time.
    pub fn observe(&mut self, batch: &ReceiptBatch) {
        self.watermark_ns = self.watermark_ns.max(batch.receipt_ns);
        for event in &batch.events {
            if event.kind.route_text().is_some() {
                self.counters.unsupported += 1;
                continue;
            }
            let Some(window) = window_number(event.source_ns) else {
                continue;
            };
            if self.reconciled_through.is_some_and(|done| window <= done) {
                self.counters.late += 1;
                continue;
            }
            let Ok(leaf) = event_leaf(event) else {
                continue;
            };
            if !self.windows.contains_key(&window) && self.windows.len() >= MAX_OPEN_WINDOWS {
                self.dropped = Some(widened(self.dropped, window));
                self.counters.over_budget += 1;
                continue;
            }
            let held = self.windows.entry(window).or_default();
            if held.len() >= MAX_EVENTS_PER_WINDOW {
                self.counters.over_budget += 1;
            } else if !held.iter().any(|e| e.leaf == leaf) {
                held.push(EventLeaf {
                    leaf,
                    event: *event,
                });
            }
        }
    }

    /// Whether a report of the window was dropped, or may have been, for lack of room
    /// (`MAX_OPEN_WINDOWS`): the span from the first such window to the last, until the lane has
    /// reconciled it.
    pub fn dropped(&self, window: u64) -> bool {
        self.reconciled_through.is_none_or(|done| window > done)
            && self
                .dropped
                .is_some_and(|(first, last)| (first..=last).contains(&window))
    }

    /// The windows this lane holds reports for, oldest first.
    pub fn open_windows(&self) -> Vec<u64> {
        self.windows.keys().copied().collect()
    }

    /// Whether the window has waited out the late-arrival allowance at this lane.
    pub fn is_ready(&self, window: u64) -> bool {
        self.reconciled_through.is_none_or(|done| window > done)
            && self.watermark_ns >= window_end_ns(window).saturating_add(LATE_NS)
    }

    /// The reports this lane holds for a window.
    pub fn local(&self, window: u64) -> &[EventLeaf] {
        self.windows.get(&window).map_or(&[], Vec::as_slice)
    }

    /// The input hash and leaf list the lane sends its peers for a window.
    pub fn summary(&self, window: u64) -> Summary {
        let mut leaves: Vec<Hash> = self.local(window).iter().map(|e| e.leaf).collect();
        leaves.sort_unstable();
        let mut hasher = InputHasher::new();
        leaves.iter().for_each(|leaf| hasher.add(leaf));
        Summary {
            window,
            inputs: hasher.finish(),
            leaves,
        }
    }

    /// Reconciles a window: takes `all`, the union of the reports every peer holds, accepts each
    /// report this lane lacks only if it hashes to its leaf, steps the comparison engine once over
    /// the whole set and checkpoints the state. Returns the checkpoint and the leaves fetched.
    pub fn adopt(
        &mut self,
        window: u64,
        all: &[EventLeaf],
    ) -> Result<(CheckpointBody, Vec<Hash>), LaneError> {
        self.adopt_with(window, all, |_| {})
    }

    /// As [`Lane::adopt`], with `change` given the reports in the order the engine takes them
    /// after the leaves are checked and the record and the input hash are made, so that the
    /// checkpoint names the reports as they were and the engine computes over others. It is the
    /// fault of docs/NODE_NETWORK.md section 11 (an engine that computes wrong over inputs that
    /// are right), made the same way at every lane given the same change.
    pub fn adopt_with(
        &mut self,
        window: u64,
        all: &[EventLeaf],
        change: impl FnOnce(&mut [NormalizedEvent]),
    ) -> Result<(CheckpointBody, Vec<Hash>), LaneError> {
        let mut set: Vec<EventLeaf> = Vec::with_capacity(all.len());
        for item in all {
            if window_number(item.event.source_ns) != Some(window) {
                return Err(LaneError::WrongWindow);
            }
            if event_leaf(&item.event)? != item.leaf {
                return Err(LaneError::HashMismatch);
            }
            set.push(*item);
        }
        set.sort_by_key(|e| (e.event.source_ns, e.event.sequence, e.leaf));
        set.dedup_by_key(|e| e.leaf);
        let mut fetched = Vec::new();
        for item in &set {
            if !self.local(window).iter().any(|own| own.leaf == item.leaf) {
                fetched.push(item.leaf);
            }
        }
        let first = self.tree.size();
        let mut inputs = InputHasher::new();
        for item in &set {
            self.tree.append(item.leaf).map_err(LaneError::Record)?;
            inputs.add(&item.leaf);
        }
        let end_ns = window_end_ns(window);
        let mut events: Vec<NormalizedEvent> = set
            .iter()
            .map(|e| NormalizedEvent {
                receipt_ns: end_ns,
                input_receipt_ns: end_ns,
                ..e.event
            })
            .collect();
        change(&mut events);
        let step = LogInput::Step {
            batch: ReceiptBatch {
                receipt_ns: end_ns,
                source_clock_regressions: 0,
                events,
                route_text: RouteTexts::new(),
            },
            stamp: Stamp::default(),
        };
        if self.apply(&step).is_some() {
            self.counters.refused += 1;
        }
        let size = self.tree.size();
        let body = CheckpointBody {
            origin: self.origin.clone(),
            size,
            root: self.tree.root(),
            window: Window {
                number: window,
                first,
                end: size,
            },
            inputs: inputs.finish(),
            state: self.picture,
        };
        if self.checkpoints.len() >= MAX_LANE_CHECKPOINTS {
            self.checkpoints.pop_front();
        }
        self.checkpoints.push_back(body.clone());
        self.windows.retain(|w, _| *w > window);
        self.reconciled_through = Some(window);
        self.counters.fetched += u64::try_from(fetched.len()).unwrap_or(u64::MAX);
        self.counters.windows += 1;
        Ok((body, fetched))
    }

    /// A copy of the computing state as it is now (the engine has no serialised form, so this is
    /// a deep copy of the runtime, `regional_checkpoint_clone`).
    pub fn snapshot(&self) -> Result<LaneSnapshot, String> {
        Ok(LaneSnapshot {
            runtime: regional_checkpoint_clone(&self.runtime)?,
            tree: self.tree.clone(),
            picture: self.picture,
            reconciled_through: self.reconciled_through,
            checkpoints: self.checkpoints.clone(),
        })
    }

    /// Puts the computing state back to a snapshot of this lane. The snapshot is left as it is, so
    /// it can be gone back to again.
    pub fn restore(&mut self, snapshot: &LaneSnapshot) -> Result<(), String> {
        *self.runtime = regional_checkpoint_clone(&snapshot.runtime)?;
        self.tree = snapshot.tree.clone();
        self.picture = snapshot.picture;
        self.reconciled_through = snapshot.reconciled_through;
        self.checkpoints = snapshot.checkpoints.clone();
        Ok(())
    }

    /// A second lane in the state of `snapshot`: it holds no open windows and none of this
    /// lane's counters, so that it can adopt windows a revision goes over again while this one
    /// goes on (`exchange` then makes it the lane).
    pub fn fork(&self, snapshot: &LaneSnapshot) -> Result<Lane, String> {
        Ok(Lane {
            origin: self.origin.clone(),
            runtime: Box::new(regional_checkpoint_clone(&snapshot.runtime)?),
            side: Box::new(InputSide::none()),
            windows: BTreeMap::new(),
            dropped: None,
            watermark_ns: i64::MIN,
            reconciled_through: snapshot.reconciled_through,
            tree: snapshot.tree.clone(),
            picture: snapshot.picture,
            checkpoints: snapshot.checkpoints.clone(),
            counters: LaneCounters::default(),
        })
    }

    /// Swaps the computing state with that of another lane of the same node (`fork`): the engine,
    /// the record, the picture, the last window and the checkpoints. The windows this lane holds
    /// for reports still to come, its watermark and its counters stay.
    pub fn exchange(&mut self, other: &mut Lane) {
        std::mem::swap(&mut self.runtime, &mut other.runtime);
        std::mem::swap(&mut self.side, &mut other.side);
        std::mem::swap(&mut self.tree, &mut other.tree);
        std::mem::swap(&mut self.picture, &mut other.picture);
        std::mem::swap(&mut self.reconciled_through, &mut other.reconciled_through);
        std::mem::swap(&mut self.checkpoints, &mut other.checkpoints);
    }

    /// Applies an input to the engine; the reason it refused it, if it did.
    fn apply(&mut self, input: &LogInput) -> Option<String> {
        let applied = apply_with(&mut self.runtime, &mut self.side, input);
        match applied.evidence {
            Evidence::Frame {
                frame,
                pixels,
                state,
                alerts,
                entry,
                ..
            } => {
                self.picture = picture_hash(&[frame, pixels, state, alerts, entry]);
                None
            }
            Evidence::Refused(reason) => Some(reason),
            _ => None,
        }
    }

    /// Applies an input to the comparison engine and not to its record: a bit flip in its memory,
    /// for fault injection.
    pub fn inject_unrecorded(&mut self, input: &LogInput) {
        self.apply(input);
    }
}

/// The nodes to alarm for one window's comparison checkpoints (one for each node, in order).
/// Only a compute fault alarms: the same reconciled input hash and a different state hash. A
/// checkpoint whose input hash differs from the others' is a counted data-path event, not an
/// alarm. With an agreed checkpoint (two nodes holding the same) the nodes that differ from it
/// with the same inputs are named; with none, or a split, every node of a same-inputs pair that
/// differs is.
pub fn alarm_nodes(checkpoints: &[CheckpointBody]) -> Vec<usize> {
    let reference = match oa_record::agreed_checkpoint(checkpoints) {
        oa_record::Agreement::Agreed(i) => checkpoints.get(i),
        oa_record::Agreement::Split | oa_record::Agreement::None => None,
    };
    let mut alarms = Vec::new();
    for (index, body) in checkpoints.iter().enumerate() {
        let raised = match reference {
            Some(agreed) => compare(agreed, body) == Verdict::Compute,
            None => checkpoints
                .iter()
                .enumerate()
                .any(|(other, b)| other != index && compare(b, body) == Verdict::Compute),
        };
        if raised {
            alarms.push(index);
        }
    }
    alarms
}

/// What reconciling one window did, for every node in order.
// A7.2: cold struct, size guard waived: one per window
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowReport {
    pub window: u64,
    /// The comparison checkpoint of each node.
    pub checkpoints: Vec<CheckpointBody>,
    /// The leaves each node fetched from a peer: a counted data-path event, not an alarm.
    pub fetched: Vec<Vec<Hash>>,
    /// The nodes the alarm names: a compute fault, the only alarm there is.
    pub alarms: Vec<usize>,
}

/// Reconciles, oldest first, every window that is ready at every node's lane and not yet
/// reconciled: the nodes exchange summaries, the union of their reports is each node's set, a
/// report is taken only if it hashes to its leaf, and each lane steps once and checkpoints.
/// Nodes without a lane are left out.
pub fn reconcile_ready(
    nodes: &mut [&mut crate::node::Node],
) -> Result<Vec<WindowReport>, LaneError> {
    let mut reports = Vec::new();
    loop {
        let candidate = nodes
            .iter()
            .filter_map(|n| n.lane())
            .filter_map(|l| l.open_windows().first().copied())
            .min();
        let Some(window) = candidate else { break };
        if !nodes
            .iter()
            .filter_map(|n| n.lane())
            .all(|l| l.is_ready(window))
        {
            break;
        }
        // The summaries are exchanged; what a node lacks is fetched from the peer that holds it.
        let mut union: BTreeMap<Hash, EventLeaf> = BTreeMap::new();
        for lane in nodes.iter().filter_map(|n| n.lane()) {
            for item in lane.local(window) {
                union.entry(item.leaf).or_insert(*item);
            }
        }
        let all: Vec<EventLeaf> = union.into_values().collect();
        let mut report = WindowReport {
            window,
            checkpoints: Vec::new(),
            fetched: Vec::new(),
            alarms: Vec::new(),
        };
        for lane in nodes.iter_mut().filter_map(|n| n.lane_mut()) {
            let (body, fetched) = lane.adopt(window, &all)?;
            report.checkpoints.push(body);
            report.fetched.push(fetched);
        }
        report.alarms = alarm_nodes(&report.checkpoints);
        reports.push(report);
    }
    Ok(reports)
}
