//! The toy engine (shell): a hash over its inputs, with the same two lanes, windows and
//! checkpoints as a node around the regional engine, and none of its cost.
//!
//! Its live lane records each feed batch (the hash of its receipt time and reports is the leaf)
//! and closes a window of receipt time at the first batch of a later window. Its comparison lane
//! holds reports by measurement time, and steps once over the set of a window it is given. What
//! the protocol shows with it (the checks of the simulator) rests on the machine and the
//! hashing; what it shows of the regional engine rests on the real engine's own runs.

use crate::lane::{too_far_ahead, widened, LATE_NS, MAX_OPEN_WINDOWS};
use crate::machine::store::{Reader, Writer};
use crate::machine::Engine;
use oa_record::{
    leaf_hash_parts, window_number, CheckpointBody, Hash, InputHasher, MerkleTree, Window,
    WINDOW_NS,
};
use std::collections::BTreeMap;

/// Leaves the toy records hold at most: 32,768, so that a run of 30 minutes (360 windows of at
/// most 15 reports, a few more with two summaries and a flood) fits; a run of the seeds is a
/// twentieth of it.
const CAPACITY: u64 = 1 << 15;
/// Reports a window holds at most; more are counted and left out. A toy window holds at most 15
/// reports (3 in each of 5 cutoffs): 64 is four times that, and a flood can reach it.
const MAX_PER_WINDOW: usize = 64;

/// One report: where in time it was measured, which one it is, what it says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold struct, size guard waived: one per report of a test run
pub struct Report {
    pub source_ns: i64,
    pub id: u64,
    pub payload: u64,
}

/// A report with the leaf hash it was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per report of a test run
pub struct ToyItem {
    pub leaf: Hash,
    pub report: Report,
}

/// One feed batch: the node's receipt time and the reports it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per batch of a test run
pub struct ToyBatch {
    pub receipt_ns: i64,
    pub reports: Vec<Report>,
}

fn leaf_of_report(report: &Report) -> Hash {
    leaf_hash_parts(&[
        b"openatca.node.toy.report\0",
        &report.source_ns.to_le_bytes(),
        &report.id.to_le_bytes(),
        &report.payload.to_le_bytes(),
    ])
}

/// The item of a report: the report and its leaf.
pub fn item_of(report: Report) -> ToyItem {
    ToyItem {
        leaf: leaf_of_report(&report),
        report,
    }
}

fn batch_leaf(batch: &ToyBatch) -> Hash {
    let leaves: Vec<Hash> = batch.reports.iter().map(leaf_of_report).collect();
    let receipt = batch.receipt_ns.to_le_bytes();
    let mut parts: Vec<&[u8]> = vec![b"openatca.node.toy.batch\0", &receipt];
    parts.extend(leaves.iter().map(|l| l.as_slice()));
    leaf_hash_parts(&parts)
}

fn chain(state: &Hash, with: &Hash) -> Hash {
    leaf_hash_parts(&[b"openatca.node.toy.state\0", state, with])
}

fn window_end_ns(window: u64) -> i64 {
    i64::try_from(window.saturating_add(1))
        .unwrap_or(i64::MAX)
        .saturating_mul(WINDOW_NS)
}

/// The toy's comparison lane at a window boundary.
#[derive(Clone)]
// A7.2: cold struct, size guard waived: one per window held back
pub struct ToySnap {
    lane_tree: MerkleTree,
    lane_state: Hash,
    reconciled: Option<u64>,
}

/// What the toy computes with. A fault of the engine is a deterministic change of its state.
// A7.2: cold struct, size guard waived: one per node of a test run
pub struct ToyEngine {
    origin: String,
    // The live lane.
    tree: MerkleTree,
    window: Option<u64>,
    window_first: u64,
    inputs: InputHasher,
    state: Hash,
    // The comparison lane.
    watermark_ns: Option<i64>,
    windows: BTreeMap<u64, Vec<ToyItem>>,
    reconciled: Option<u64>,
    /// The first and last window the lane dropped a report of for lack of room.
    dropped: Option<(u64, u64)>,
    lane_tree: MerkleTree,
    lane_state: Hash,
    corrupt: bool,
}

impl ToyEngine {
    pub fn new(origin: &str) -> Result<Self, String> {
        let tree = || MerkleTree::new(CAPACITY).map_err(|e| format!("{e:?}"));
        Ok(Self {
            origin: origin.to_owned(),
            tree: tree()?,
            window: None,
            window_first: 0,
            inputs: InputHasher::new(),
            state: [0; 32],
            watermark_ns: None,
            windows: BTreeMap::new(),
            reconciled: None,
            dropped: None,
            lane_tree: tree()?,
            lane_state: [0; 32],
            corrupt: false,
        })
    }

    /// The live lane's state hash, for the simulator's own checks.
    pub fn live_state(&self) -> Hash {
        self.state
    }

    fn step(&self, state: Hash, with: &Hash) -> Hash {
        Self::step_of(self.corrupt, state, with)
    }

    fn step_of(corrupt: bool, state: Hash, with: &Hash) -> Hash {
        let next = chain(&state, with);
        if corrupt {
            chain(&next, &[0xBA; 32])
        } else {
            next
        }
    }

    /// One window adopted in a comparison lane (the first's, or a second one's).
    fn step_lane(
        corrupt: bool,
        origin: &str,
        lane: (&mut MerkleTree, &mut Hash, &mut Option<u64>),
        window: u64,
        set: &[ToyItem],
    ) -> Result<CheckpointBody, String> {
        let (tree, state, reconciled) = lane;
        if reconciled.is_some_and(|done| window <= done) {
            return Err("window already reconciled".into());
        }
        if set.iter().any(|item| !Self::intact(item)) {
            return Err("a report does not hash to its leaf".into());
        }
        // As the regional lane does: a report whose measurement time is outside the window is
        // refused, and with it the whole set.
        if set.iter().any(|item| !Self::in_window(item, window)) {
            return Err("a report of another window".into());
        }
        let mut set = set.to_vec();
        set.sort_by_key(|item| (item.report.source_ns, item.report.id, item.leaf));
        set.dedup_by_key(|item| item.leaf);
        let first = tree.size();
        let mut inputs = InputHasher::new();
        for item in &set {
            tree.append(item.leaf).map_err(|e| format!("{e:?}"))?;
            inputs.add(&item.leaf);
        }
        let inputs = inputs.finish();
        *state = Self::step_of(corrupt, *state, &inputs);
        *reconciled = Some(window);
        let size = tree.size();
        Ok(CheckpointBody {
            origin: origin.to_owned(),
            size,
            root: tree.root(),
            window: Window {
                number: window,
                first,
                end: size,
            },
            inputs,
            state: *state,
        })
    }

    fn close(&mut self, number: u64) -> CheckpointBody {
        let size = self.tree.size();
        let body = CheckpointBody {
            origin: self.origin.clone(),
            size,
            root: self.tree.root(),
            window: Window {
                number,
                first: self.window_first,
                end: size,
            },
            inputs: self.inputs.finish(),
            state: self.state,
        };
        self.window_first = size;
        body
    }

    fn observe(&mut self, batch: &ToyBatch) {
        self.watermark_ns = Some(
            self.watermark_ns
                .map_or(batch.receipt_ns, |w| w.max(batch.receipt_ns)),
        );
        for report in &batch.reports {
            // As a node of the regional engine: one measured too far ahead of its clock is left out.
            if too_far_ahead(report.source_ns, batch.receipt_ns) {
                continue;
            }
            let Some(window) = window_number(report.source_ns) else {
                continue;
            };
            if self.reconciled.is_some_and(|done| window <= done) {
                continue;
            }
            let item = item_of(*report);
            // As the regional lane: it holds so many windows, and drops a report of one more.
            if !self.windows.contains_key(&window) && self.windows.len() >= MAX_OPEN_WINDOWS {
                self.dropped = Some(widened(self.dropped, window));
                continue;
            }
            let held = self.windows.entry(window).or_default();
            if held.len() < MAX_PER_WINDOW && !held.iter().any(|h| h.leaf == item.leaf) {
                held.push(item);
            }
        }
    }
}

impl Engine for ToyEngine {
    type Input = ToyBatch;
    type Item = ToyItem;
    type Snap = ToySnap;

    fn consume(&mut self, input: &ToyBatch) -> Result<Option<CheckpointBody>, String> {
        let number = window_number(input.receipt_ns).ok_or("receipt before the epoch")?;
        if self.window.is_some_and(|open| number < open) {
            return Err("batch in an earlier window than the open one".into());
        }
        let mut closed = None;
        if let Some(open) = self.window {
            if number > open {
                closed = Some(self.close(open));
            }
        }
        let leaf = batch_leaf(input);
        self.tree.append(leaf).map_err(|e| format!("{e:?}"))?;
        self.window = Some(number);
        self.inputs.add(&leaf);
        let state = self.state;
        self.state = self.step(state, &leaf);
        self.observe(input);
        Ok(closed)
    }

    fn is_ready(&self, window: u64) -> bool {
        self.reconciled.is_none_or(|done| window > done)
            && self
                .watermark_ns
                .is_some_and(|w| w >= window_end_ns(window).saturating_add(LATE_NS))
    }

    fn local(&self, window: u64) -> Vec<ToyItem> {
        self.windows.get(&window).cloned().unwrap_or_default()
    }

    fn reports_of(input: &ToyBatch) -> Vec<(u64, ToyItem)> {
        input
            .reports
            .iter()
            .filter(|r| !too_far_ahead(r.source_ns, input.receipt_ns))
            .filter_map(|r| Some((window_number(r.source_ns)?, item_of(*r))))
            .collect()
    }

    fn windows_of(input: &ToyBatch) -> Vec<u64> {
        input
            .reports
            .iter()
            .filter(|r| !too_far_ahead(r.source_ns, input.receipt_ns))
            .filter_map(|r| window_number(r.source_ns))
            .collect()
    }

    fn dropped(&self, window: u64) -> bool {
        self.reconciled.is_none_or(|done| window > done)
            && self
                .dropped
                .is_some_and(|(first, last)| (first..=last).contains(&window))
    }

    fn leaf(item: &ToyItem) -> Hash {
        item.leaf
    }

    const MAX_ITEMS: usize = MAX_PER_WINDOW;
    // A leaf (32), a time (8), an id (8), a payload (8), and the length of it all (4).
    const MAX_ITEM_BYTES: usize = 60;
    // The toy replays windows for nothing, so its rate is set so that its short memory of
    // `TOY_KEEP_WINDOWS` windows is a rewind that costs more than a tick.
    const REPLAY_WINDOWS_PER_TICK: u64 = 2;

    fn intact(item: &ToyItem) -> bool {
        leaf_of_report(&item.report) == item.leaf
    }

    fn in_window(item: &ToyItem, window: u64) -> bool {
        window_number(item.report.source_ns) == Some(window)
    }

    fn adopt(&mut self, window: u64, set: &[ToyItem]) -> Result<CheckpointBody, String> {
        let body = Self::step_lane(
            self.corrupt,
            &self.origin,
            (
                &mut self.lane_tree,
                &mut self.lane_state,
                &mut self.reconciled,
            ),
            window,
            set,
        )?;
        self.windows.retain(|w, _| *w > window);
        Ok(body)
    }

    fn snapshot(&self) -> Result<ToySnap, String> {
        Ok(ToySnap {
            lane_tree: self.lane_tree.clone(),
            lane_state: self.lane_state,
            reconciled: self.reconciled,
        })
    }

    fn restore(&mut self, snap: &ToySnap) -> Result<(), String> {
        self.lane_tree = snap.lane_tree.clone();
        self.lane_state = snap.lane_state;
        self.reconciled = snap.reconciled;
        Ok(())
    }

    type Replay = ToySnap;

    fn replay_begin(&self, snap: &ToySnap) -> Result<ToySnap, String> {
        Ok(snap.clone())
    }

    fn replay_adopt(
        &self,
        lane: &mut ToySnap,
        window: u64,
        set: &[ToyItem],
    ) -> Result<CheckpointBody, String> {
        Self::step_lane(
            self.corrupt,
            &self.origin,
            (
                &mut lane.lane_tree,
                &mut lane.lane_state,
                &mut lane.reconciled,
            ),
            window,
            set,
        )
    }

    fn replay_snapshot(&self, lane: &ToySnap) -> Result<ToySnap, String> {
        Ok(lane.clone())
    }

    fn replay_exchange(&mut self, lane: &mut ToySnap) -> Result<(), String> {
        self.lane_tree = lane.lane_tree.clone();
        self.lane_state = lane.lane_state;
        self.reconciled = lane.reconciled;
        Ok(())
    }

    fn encode_input(input: &ToyBatch) -> Vec<u8> {
        let mut w = Writer::default();
        w.0.extend_from_slice(&input.receipt_ns.to_le_bytes());
        w.u32(u32::try_from(input.reports.len()).unwrap_or(u32::MAX));
        for report in &input.reports {
            w.0.extend_from_slice(&report.source_ns.to_le_bytes());
            w.u64(report.id).u64(report.payload);
        }
        w.0
    }

    fn decode_input(bytes: &[u8]) -> Option<ToyBatch> {
        let mut r = Reader::new(bytes);
        let receipt_ns = i64::from_le_bytes(r.u64()?.to_le_bytes());
        let count = r.u32()?;
        let mut reports = Vec::new();
        for _ in 0..count {
            let source_ns = i64::from_le_bytes(r.u64()?.to_le_bytes());
            reports.push(Report {
                source_ns,
                id: r.u64()?,
                payload: r.u64()?,
            });
        }
        r.done().then_some(ToyBatch {
            receipt_ns,
            reports,
        })
    }

    fn encode_item(item: &ToyItem) -> Vec<u8> {
        let mut w = Writer::default();
        w.hash(&item.leaf);
        w.0.extend_from_slice(&item.report.source_ns.to_le_bytes());
        w.u64(item.report.id).u64(item.report.payload);
        w.0
    }

    fn decode_item(bytes: &[u8]) -> Option<ToyItem> {
        let mut r = Reader::new(bytes);
        let leaf = r.hash()?;
        let source_ns = i64::from_le_bytes(r.u64()?.to_le_bytes());
        let report = Report {
            source_ns,
            id: r.u64()?,
            payload: r.u64()?,
        };
        r.done().then_some(ToyItem { leaf, report })
    }

    fn corrupt_compute(&mut self) {
        self.corrupt = true;
    }

    fn flip_state(&mut self, pick: u64) {
        flip_bit(&mut self.state, pick);
        flip_bit(&mut self.lane_state, pick >> 8);
    }

    fn flip_item(item: &mut ToyItem, pick: u64) {
        item.report.payload ^= 1 << (pick % 64);
    }

    fn ingest_peer(&mut self, item: &ToyItem) {
        if self.tree.append(item.leaf).is_ok() {
            self.inputs.add(&item.leaf);
            let state = self.state;
            self.state = self.step(state, &item.leaf);
        }
    }
}

fn flip_bit(hash: &mut Hash, pick: u64) {
    let byte = usize::try_from((pick / 8) % 32).unwrap_or(0);
    if let Some(b) = hash.get_mut(byte) {
        *b ^= 1 << (pick % 8);
    }
}

/// The toy engine fed by a generated stream of reports.
// A7.2: cold struct, size guard waived: one per run
#[derive(Clone, Copy, Debug)]
pub struct ToyScenario {
    pub seed: u64,
    /// Reports added to each cutoff beyond the three at most a generated seed has: none for the
    /// seeds of the sweep, and a crowd for the test of a window larger than the cap.
    pub crowd: u64,
}

/// Milliseconds at virtual time zero: a multiple of the window, so windows line up.
pub const EPOCH_MS: u64 = 1_794_690_000_000;

/// Windows of memory a simulated node keeps: few, so that a partition of half a minute already
/// takes a node past what it holds and it goes back from its log.
pub const TOY_KEEP_WINDOWS: u64 = 6;

impl ToyScenario {
    fn report(&self, cutoff: u64, j: u64) -> Report {
        let offset = super::rng::mix_all(&[self.seed, cutoff, j, 1]) % 900;
        let ms = EPOCH_MS + cutoff * 1_000 + offset;
        Report {
            source_ns: i64::try_from(ms * 1_000_000).unwrap_or(0),
            id: if j < 4 {
                cutoff * 4 + j
            } else {
                (1 << 32) + cutoff * 1_024 + j
            },
            payload: super::rng::mix_all(&[self.seed, cutoff, j, 2]),
        }
    }
}

impl super::world::Scenario for ToyScenario {
    type E = ToyEngine;

    fn fabricated(&self, window: u64, k: u64, stray: bool) -> Option<ToyItem> {
        // A report no honest node holds: inside the window, or (stray) a few windows later.
        let at = if stray { window + 3 } else { window };
        let offset = super::rng::mix_all(&[self.seed, window, k, 7]) % 4_000;
        let source_ns = i64::try_from(at).ok()?.checked_mul(WINDOW_NS)?
            + i64::try_from(offset).ok()? * 1_000_000;
        Some(item_of(Report {
            source_ns,
            id: (1 << 40) + window * 16 + k,
            payload: super::rng::mix_all(&[self.seed, window, k, 8]),
        }))
    }

    fn engine(&self, id: usize) -> Result<ToyEngine, String> {
        ToyEngine::new(&crate::machine::origin_of(id))
    }

    fn first_window(&self) -> u64 {
        EPOCH_MS / (WINDOW_NS as u64 / 1_000_000)
    }

    fn epoch_ms(&self) -> u64 {
        EPOCH_MS
    }

    fn keep_windows(&self) -> u64 {
        TOY_KEEP_WINDOWS
    }

    fn reports(&self, cutoff: u64) -> usize {
        usize::try_from(super::rng::mix_all(&[self.seed, cutoff, 0xc]) % 4 + self.crowd)
            .unwrap_or(0)
    }

    fn logged(input: &ToyBatch) -> Option<(i64, Vec<(i64, Hash)>)> {
        let reports = input
            .reports
            .iter()
            .map(|r| (r.source_ns, leaf_of_report(r)))
            .collect();
        Some((input.receipt_ns, reports))
    }

    fn input(&self, cutoff: u64, receipt_ns: i64, keep: &[bool]) -> ToyBatch {
        let reports = keep
            .iter()
            .enumerate()
            .filter(|(_, k)| **k)
            .map(|(j, _)| self.report(cutoff, j as u64))
            .collect();
        ToyBatch {
            receipt_ns,
            reports,
        }
    }
}
