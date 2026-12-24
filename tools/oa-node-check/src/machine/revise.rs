//! Going back and adopting again (shell): the set of a window only grows.
//!
//! A summary that comes for a window the node has already adopted is added to it. The node goes
//! back to the state before the first window that changes (a snapshot), adopts the union and
//! replays the windows after it, then publishes revised checkpoints, each with a cover strictly
//! larger than the one it replaces. What bounds the work: a summary of a member for a window
//! changes that window once (the sets only grow), and the lane adopts again at most
//! [`super::Engine::REPLAY_WINDOWS_PER_TICK`] windows in a tick, whatever came meanwhile.
//!
//! A revision that replays no more windows than that is done at once, in the comparison lane. A
//! longer one does not touch it: the snapshot is put into a second lane, which adopts a few
//! windows each tick while the first goes on adopting and publishing new windows. When the second
//! has adopted every window the first has, the two are exchanged in one step, and the cells, sets,
//! points, snapshots, the records of the log and the publications change then and not before: a
//! node that stops half way has the log it had. A window the second lane has passed that
//! changes meanwhile is not gone back to; it is late again and goes into the next replay, and
//! one ahead of it goes in. A member that sends summaries one at a time so that each makes a
//! node go back far costs it that many windows a tick and no more, and no summary is lost: the
//! node ends with the same sets, a little later.

use super::*;

/// One window as it will be adopted again.
// A7.2: cold struct, size guard waived: one per window replayed in a revision
struct Target<T> {
    window: u64,
    cell: Cell,
    changed: bool,
    set: Vec<T>,
    union: BTreeSet<Hash>,
}

impl<E: Engine> Replaying<E> {
    /// The bytes of the records the revision will write when the lanes are exchanged.
    pub(super) fn held_bytes(&self) -> usize {
        self.done
            .values()
            .filter_map(|d| d.frame.as_ref())
            .map(|f| f.len() + store::FRAME_OVERHEAD)
            .sum()
    }

    /// The records of the revision waiting for the exchange: how many, the largest in bytes, and
    /// the windows the lane has adopted again so far.
    pub(super) fn pending(&self) -> (usize, usize, usize) {
        let frames = self.done.values().filter_map(|d| d.frame.as_ref());
        (
            frames.clone().count(),
            frames
                .map(|f| f.len() + store::FRAME_OVERHEAD)
                .max()
                .unwrap_or(0),
            self.done.len(),
        )
    }
}

/// One window of a revision, adopted again: what the node holds when the revision is applied.
// A7.2: cold struct, size guard waived: one per window of a revision
struct Done {
    cell: Cell,
    changed: bool,
    /// The record at the window, if the lane adopted it again.
    point: Option<Point>,
    union: Option<BTreeSet<Hash>>,
    body: Option<CheckpointBody>,
    /// The record of the log for a window whose members changed, written when the revision is
    /// applied.
    frame: Option<Vec<u8>>,
}

/// What a revision changes in windows older than memory, which only a read of the log brings.
#[derive(Clone, Copy, Debug, Default)]
// A7.2: cold struct, size guard waived: one per revision
pub(super) struct Deep {
    /// The members of one, or its reports too.
    members: bool,
    /// The reports of one, so that the lane goes back to it. A window in memory whose reports
    /// change does not count, though the same revision takes in a member of an old one.
    record: bool,
}

/// A revision going on in a second lane.
// A7.2: cold struct, size guard waived: one per node at most
pub(super) struct Replaying<E: Engine> {
    lane: E::Replay,
    /// The window of the snapshot the lane was put back to.
    from: u64,
    /// The next window it adopts.
    pub(super) at: u64,
    /// The first window that was late when the revision began.
    first: u64,
    /// Snapshots made on the way, at the ages `snap_kept` keeps them for.
    snaps: BTreeMap<u64, E::Snap>,
    done: BTreeMap<u64, Done>,
    replayed: u64,
    /// The tick the revision began, the first time if it began again (`replay_again`).
    begun: u64,
}

impl<E: Engine> Machine<E> {
    /// The reports the summary of `member` for `window` lists that the node does not hold, which it
    /// asks for [`REQUEST_LEAVES`] at a time.
    pub fn reports_lacked(&self, member: usize, window: u64) -> usize {
        self.summaries.get(&(window, member)).map_or(0, |signed| {
            let leaves = signed.summary.leaves.iter();
            leaves
                .filter(|leaf| !self.items.contains_key(&(window, **leaf)))
                .count()
        })
    }

    /// Adds the summaries that came late to the windows already adopted. False if nothing was
    /// done: nothing is late, the reports are not all in yet, or the node already went back once
    /// this tick. A revision that replays more windows than the lane adopts in a tick goes on over
    /// the ticks that follow, in a second lane (`replay_step`).
    pub(super) fn revise(&mut self) -> bool {
        if self.cfg.bugs.has(Bug::NeverRevise) {
            self.stale.clear();
            return false;
        }
        let mut begun = None;
        if let Some(tick) = self.replay_again() {
            self.replay = None;
            self.replay_at = u64::MAX;
            self.replay_blocks.clear();
            self.replay_wait.clear();
            self.prune();
            begun = Some(tick);
        }
        if self.replay.is_some() {
            return self.replay_step();
        }
        let next = self.next;
        let gone: Vec<u64> = self
            .stale
            .iter()
            .copied()
            .filter(|w| !self.holds(*w) || *w >= next)
            .collect();
        for w in gone {
            self.stale.remove(&w);
        }
        let mut late: Vec<u64> = Vec::new();
        for w in &self.stale {
            let have = self.have(*w);
            if self.held_mask(*w) & !have.present != 0 || self.void_mask(*w) & !have.void != 0 {
                late.push(*w);
            }
        }
        self.stale.retain(|w| late.contains(w));
        self.stale_since.retain(|w, _| late.contains(w));
        let Some(first) = late.first().copied() else {
            self.blocked.clear();
            self.held_from = None;
            return false;
        };
        if self.last_revise_tick == self.ticks
            || (self.ticks < self.replay_ready && !self.cfg.bugs.has(Bug::NoReplayBudget))
        {
            return false;
        }
        if self.ticks.saturating_sub(self.last_idle_tick) < 4 {
            return false;
        }
        for w in &late {
            self.stale_since.entry(*w).or_insert(self.ticks);
        }
        // The late windows as they will be adopted again. A late window whose reports are not all
        // held is left for later (its member is waited for, `target_for`), but the first one
        // holds the revision up: the windows after it are not adopted before it.
        self.blocked.clear();
        let mut ready: Vec<Target<E::Item>> = Vec::new();
        for w in &late {
            if let Some(target) = self.target_for(*w) {
                ready.push(target);
            }
        }
        if ready.first().map(|t| t.window) != Some(first) {
            return false;
        }
        if !ready.iter().any(|t| t.changed) {
            self.last_idle_tick = self.ticks;
            return false;
        }
        // The replay could begin now. It waits for an audit, for a time (`audit.rs`), but not one
        // that was under way and begins again.
        if begun.is_none() && self.replay_held(first) {
            return false;
        }
        // The first window whose set differs; the lane goes back to the newest snapshot at or
        // before it, which a node that keeps one for each window is the window itself. Older than
        // the snapshots held, that is the start of the lane.
        let rewind = ready
            .iter()
            .find(|t| t.union != self.unions.get(&t.window).cloned().unwrap_or_default())
            .map(|t| (t.window, self.snapshot_before(t.window)));
        let floor = self.data_floor();
        let deep = Deep {
            members: first < floor,
            record: rewind.as_ref().is_some_and(|(w, _)| *w < floor),
        };
        let rewind = rewind.map(|(_, back)| back);
        let rate = E::REPLAY_WINDOWS_PER_TICK.max(1);
        let count = rewind
            .as_ref()
            .map_or(0, |(from, _)| next.saturating_sub(*from));
        // What a replay that began again adopted in this tick is of the same budget.
        let did = if count == 0 || count <= rate.saturating_sub(self.replayed_tick) {
            self.revise_now(ready, rewind, first, deep)
        } else {
            self.begin_replay(ready, rewind, (first, deep), begun.unwrap_or(self.ticks))
        };
        if did || self.replay.is_some() {
            self.held_from = None;
        }
        did
    }

    /// The newest snapshot at or before `window`, or the start of the lane.
    fn snapshot_before(&self, window: u64) -> (u64, E::Snap) {
        match self.snaps.range(..=window).next_back() {
            Some((from, snap)) => (*from, snap.clone()),
            None => (self.cfg.first_window, self.genesis.clone()),
        }
    }

    /// A revision of few windows, done at once in the comparison lane.
    fn revise_now(
        &mut self,
        ready: Vec<Target<E::Item>>,
        rewind: Option<(u64, E::Snap)>,
        first: u64,
        deep: Deep,
    ) -> bool {
        let mut by_window: BTreeMap<u64, Target<E::Item>> =
            ready.into_iter().map(|t| (t.window, t)).collect();
        let from = rewind.as_ref().map(|(from, _)| *from);
        for window in from.unwrap_or(self.next)..self.next {
            if by_window.contains_key(&window) {
                continue;
            }
            let Some(target) = self.target_for(window) else {
                return false;
            };
            by_window.insert(window, target);
        }
        let targets: Vec<Target<E::Item>> = by_window.into_values().collect();
        if let Some((_, snap)) = &rewind {
            if let Err(error) = self.engine.restore(snap) {
                self.stuck(error);
                return false;
            }
        }
        let Some(mut bodies) = self.adopt_again(&targets, from) else {
            return false;
        };
        self.thin_snapshots();
        let replayed = u64::try_from(bodies.len()).unwrap_or(u64::MAX);
        let done: BTreeMap<u64, Done> = targets
            .into_iter()
            .map(|t| {
                let body = bodies.remove(&t.window);
                (t.window, Self::done_of(t, body))
            })
            .collect();
        if replayed > 0 {
            self.note_revised(replayed);
            self.out.push(Action::Publish(Notice::Replay {
                tick: self.ticks,
                windows: replayed,
            }));
        }
        self.commit_revision(done, first, replayed, deep);
        self.replay_ready = self
            .ticks
            .saturating_add(replayed.div_ceil(E::REPLAY_WINDOWS_PER_TICK.max(1)));
        true
    }

    /// What a window adopted again is, kept until the revision is applied.
    fn done_of(target: Target<E::Item>, body: Option<CheckpointBody>) -> Done {
        let frame = target.changed.then(|| {
            let mut w = Writer::default();
            w.u8(TAG_REVISE)
                .u64(target.window)
                .u64(target.cell.present)
                .u64(target.cell.void)
                .u32(u32::try_from(target.set.len()).unwrap_or(u32::MAX));
            target.set.iter().for_each(|item| {
                w.bytes(&E::encode_item(item));
            });
            w.0
        });
        Done {
            cell: target.cell,
            changed: target.changed,
            point: body.as_ref().map(|b| Point {
                size: b.size,
                root: b.root,
                inputs: b.inputs,
            }),
            union: Some(target.union),
            body,
            frame,
        }
    }

    /// Applies a revision: the cells and sets of its windows, the records of the log, and the
    /// publications. `replayed` is how many windows the lane adopted again.
    fn commit_revision(
        &mut self,
        done: BTreeMap<u64, Done>,
        first: u64,
        replayed: u64,
        deep: Deep,
    ) {
        for (window, d) in &done {
            let idx = self.index_of(*window);
            self.cells.set(idx, d.cell);
            if let Some(frame) = &d.frame {
                let start = self.log_len;
                self.write(File::Log, frame);
                self.read_too(self.block_of(*window), start);
            }
            if let Some(union) = &d.union {
                if self.holds(*window) {
                    self.unions.insert(*window, union.clone());
                } else if d.frame.is_some() {
                    // The set it had, which is kept while a block is on its way (`prune`), is not
                    // the newest any more: the one of the new frame is taken when it comes. A
                    // window that was only replayed keeps its set: no frame brings it again, and an
                    // older range that comes later would put the older one in its place.
                    self.unions.remove(window);
                    self.union_at.remove(window);
                }
            }
            if let (Some(point), Ok(at)) = (d.point, usize::try_from(idx)) {
                if let Some(held) = self.points.get_mut(at) {
                    *held = point;
                    self.refresh_inputs_digest(*window);
                }
            }
        }
        let last = done.keys().next_back().copied().unwrap_or(first);
        let publish_from = self.normal_horizon();
        // A cover is of every window through its own, so only from the first window whose members
        // changed on is there anything new to say.
        let grown = done
            .iter()
            .find(|(_, d)| d.changed)
            .map_or(first, |(w, _)| *w);
        for (window, d) in &done {
            if *window >= publish_from && *window < grown {
                if let Some(body) = d.body.clone() {
                    self.settle_same(body);
                }
            }
        }
        let mut done = done;
        for window in grown.max(publish_from)..self.next {
            let body = match done.get_mut(&window).and_then(|d| d.body.take()) {
                Some(body) => body,
                None => match self.own.get(&(LaneKind::Compare, window)) {
                    Some(own) => own.body.clone(),
                    None => continue,
                },
            };
            let cover = self.cover_through(window);
            self.derive(LaneKind::Compare, body, cover);
            self.recheck_shadow(window);
        }
        self.last_revise_tick = self.ticks;
        // A window that gains a member and no report is adopted again without a replay: what the
        // read of the log brought all the same.
        self.went_back(first, deep);
        // The windows a proof made void that the node owed a revision of, and that this one
        // brought up to date (it may have been any revision: the snapshots a restart left reach
        // back as far as the log did). What is owed is kept apart from the proofs: those of a
        // window in no block held are in the log only.
        let cells = &self.cells;
        let start = self.cfg.first_window;
        self.owed.retain(|w, members| {
            *members & !cells.get(w.saturating_sub(start)).unwrap_or_default().void != 0
        });
        self.owed_from = None;
        self.revisions += 1;
        self.search_revised(done.iter().filter(|(_, d)| d.changed).map(|(w, _)| *w));
        self.out.push(Action::Publish(Notice::Revised {
            from: first,
            to: last,
            replayed,
        }));
        self.note_absent(last);
    }

    /// A revision began with a window older than memory holds: what a read of the log brought.
    fn went_back(&mut self, first: u64, deep: Deep) {
        if deep.members {
            self.deep_gain += 1;
            self.deep_replays += u64::from(deep.record);
            self.out.push(Action::Publish(Notice::Gone { first }));
        }
    }

    /// Whether the revision going on in the second lane is to begin again, and the tick it first
    /// began. What makes a node go back comes in bursts, in any order: the proofs of one search
    /// are a message each, and the first to come begins the revision. One for an older window,
    /// milliseconds later, would wait for all of it and then make the node go over the same
    /// windows a second time. So in the [`REPLAY_AGAIN_TICKS`] ticks after the one a revision
    /// began in, once a tick, it begins again if a window it has passed changes and can be
    /// adopted now. After that it goes on to its end whatever comes, so a member that sends one
    /// change after another costs each revision the windows of those ticks and no more.
    fn replay_again(&mut self) -> Option<u64> {
        let (begun, at) = self.replay.as_ref().map(|rp| (rp.begun, rp.at))?;
        let since = self.ticks.saturating_sub(begun);
        if since == 0 || since > REPLAY_AGAIN_TICKS || self.last_revise_tick == self.ticks {
            return None;
        }
        let passed = self.stale.range(..at).copied().find(|w| {
            let have = self.have(*w);
            self.holds(*w)
                && (self.held_mask(*w) & !have.present != 0 || self.void_mask(*w) & !have.void != 0)
                // One the revision adopts already as it is now.
                && self.replay.as_ref().and_then(|rp| rp.done.get(w)).is_none_or(|d| {
                    self.held_mask(*w) & !d.cell.present & !self.void_mask(*w) != 0
                        || self.void_mask(*w) & !d.cell.void != 0
                })
        })?;
        self.target_for(passed).map(|_| begun)
    }

    /// Begins a revision of more windows than the lane adopts in a tick: the snapshot goes into a
    /// second lane, and the first stays as it is.
    fn begin_replay(
        &mut self,
        ready: Vec<Target<E::Item>>,
        rewind: Option<(u64, E::Snap)>,
        (first, deep): (u64, Deep),
        begun: u64,
    ) -> bool {
        let Some((from, snap)) = rewind else {
            return false;
        };
        let lane = match self.engine.replay_begin(&snap) {
            Ok(lane) => lane,
            Err(error) => {
                self.stuck(error);
                return false;
            }
        };
        // The late windows before the snapshot change in their members only: their sets did not.
        let done: BTreeMap<u64, Done> = ready
            .into_iter()
            .filter(|t| t.window < from)
            .map(|t| (t.window, Self::done_of(t, None)))
            .collect();
        // What memory holds of the windows from `from` is those from its own horizon on: what is
        // older is read from the log, a block at a time.
        self.replay_floor = self.data_floor();
        self.replay_at = from.max(self.replay_floor);
        self.replay = Some(Replaying {
            lane,
            from,
            at: from,
            first,
            snaps: BTreeMap::new(),
            done,
            replayed: 0,
            begun,
        });
        self.last_revise_tick = self.ticks;
        self.went_back(first, deep);
        self.replay_step()
    }

    /// Adopts the next windows of the revision going on in the second lane, as many as the lane
    /// adopts in a tick less those it adopted already this tick, and exchanges the lanes when the
    /// second has adopted every window the first has. A window whose reports are not all here
    /// holds it where it is (`target_for` waits for the member and then leaves it out), and the
    /// first lane goes on meanwhile.
    pub(super) fn replay_step(&mut self) -> bool {
        let Some(mut rp) = self.replay.take() else {
            return false;
        };
        let rate = E::REPLAY_WINDOWS_PER_TICK.max(1);
        let mut budget = if self.cfg.bugs.has(Bug::NoReplayBudget) {
            u64::MAX
        } else {
            rate.saturating_sub(self.replayed_tick)
        };
        let mut n = 0u64;
        while budget > 0 && rp.at < self.next {
            let window = rp.at;
            // The windows older than memory come from the log, a block at a time, the next
            // one read ahead.
            if !self.holds(window) {
                self.want_replay_block(self.block_of(window));
                break;
            }
            self.blocked.remove(&window);
            let Some(target) = self.target_for(window) else {
                break;
            };
            if !(window == rp.from && self.snaps.contains_key(&window)) && self.kept(window) {
                match self.engine.replay_snapshot(&rp.lane) {
                    Ok(snap) => {
                        rp.snaps.insert(window, snap);
                    }
                    Err(error) => {
                        self.replay_at = u64::MAX;
                        self.stuck(error);
                        return false;
                    }
                }
            }
            match self.engine.replay_adopt(&mut rp.lane, window, &target.set) {
                Ok(body) => {
                    rp.done.insert(window, Self::done_of(target, Some(body)));
                }
                Err(error) => {
                    self.replay_at = u64::MAX;
                    self.stuck(error);
                    return false;
                }
            }
            rp.at = window.saturating_add(1);
            self.replay_at = rp.at.max(self.replay_floor);
            rp.replayed += 1;
            n += 1;
            budget -= 1;
        }
        if n > 0 {
            self.replayed_tick += n;
            self.out.push(Action::Publish(Notice::Replay {
                tick: self.ticks,
                windows: n,
            }));
        }
        if rp.at >= self.next {
            return self.exchange_replay(rp);
        }
        let at = rp.at;
        self.replay = Some(rp);
        self.read_ahead(at);
        n > 0
    }

    /// The block of the window the replay stands at is wanted, and the next after it is read
    /// ahead; the blocks it has passed are dropped, and are not waited for: it may have gone through one
    /// that a session holds while a read of the block was still on its way.
    fn read_ahead(&mut self, at: u64) {
        let current = self.block_of(at);
        self.replay_wait.retain(|b| *b >= current);
        let passed: Vec<u64> = self
            .replay_blocks
            .iter()
            .copied()
            .filter(|b| *b < current)
            .collect();
        for block in &passed {
            self.replay_blocks.remove(block);
        }
        if !passed.is_empty() {
            self.prune();
        }
        let last = self.block_of(self.next.saturating_sub(1).max(self.cfg.first_window));
        for block in current..=(current + REPLAY_BLOCKS - 1).min(last) {
            if self.block_windows(block).0 < self.data_floor() {
                self.want_replay_block(block);
            }
        }
    }

    /// Reads a block for the replay, unless it holds it or waits for it.
    fn want_replay_block(&mut self, block: u64) {
        if self.replay_blocks.contains(&block) || self.replay_wait.contains(&block) {
            return;
        }
        self.replay_wait.insert(block);
        self.request_block(block);
    }

    /// The second lane has adopted every window the first has: they are exchanged, and everything
    /// the revision changes changes now.
    fn exchange_replay(&mut self, mut rp: Replaying<E>) -> bool {
        if let Err(error) = self.engine.replay_exchange(&mut rp.lane) {
            self.stuck(error);
            return false;
        }
        self.replay_at = u64::MAX;
        self.replay_blocks.clear();
        self.replay_wait.clear();
        let from = rp.from;
        self.snaps.retain(|w, _| *w <= from);
        self.snaps.extend(rp.snaps);
        self.thin_snapshots();
        let replayed = rp.replayed;
        self.commit_revision(rp.done, rp.first, replayed, Deep::default());
        self.replay_ready = self.ticks;
        self.prune();
        true
    }

    /// Adopts again every window of `targets` from `rewind` on, with the snapshots that are kept
    /// at their age made on the way; the checkpoints made. None if the engine failed (the node is
    /// stuck then).
    fn adopt_again(
        &mut self,
        targets: &[Target<E::Item>],
        rewind: Option<u64>,
    ) -> Option<BTreeMap<u64, CheckpointBody>> {
        let mut bodies: BTreeMap<u64, CheckpointBody> = BTreeMap::new();
        for target in targets {
            if rewind.is_none_or(|from| target.window < from) {
                continue;
            }
            // The snapshot the lane went back to is of the state before this window, which the
            // revision does not change: it stays. Of the others only one that is kept at its
            // age is made (it would be dropped at once, and for the regional lane each is a copy
            // of the whole engine); the one the window had was of the sets before the revision.
            let stays = rewind == Some(target.window) && self.snaps.contains_key(&target.window);
            let snap = if stays {
                None
            } else {
                self.snaps.remove(&target.window);
                if self.kept(target.window) {
                    match self.engine.snapshot() {
                        Ok(snap) => Some(snap),
                        Err(error) => {
                            self.stuck(error);
                            return None;
                        }
                    }
                } else {
                    None
                }
            };
            match self.engine.adopt(target.window, &target.set) {
                Ok(body) => {
                    if let Some(snap) = snap {
                        self.snaps.insert(target.window, snap);
                    }
                    self.note_point(&body);
                    bodies.insert(target.window, body);
                }
                Err(error) => {
                    self.stuck(error);
                    return None;
                }
            }
        }
        Some(bodies)
    }

    /// A window adopted again with the sets it had. Its checkpoint is the one the node published,
    /// unless the engine computed wrong one of the two times (its memory was damaged, and the
    /// snapshot gone back to is older than the damage). The node does not say two things of one
    /// set, which is what a liar does: as after a restart that computes another checkpoint than
    /// the one it had published, its own is left out of every comparison and is sent no more.
    fn settle_same(&mut self, body: CheckpointBody) {
        let key = (LaneKind::Compare, body.window.number);
        if let Some(own) = self.own.get_mut(&key) {
            if own.body != body {
                own.body = body;
                own.sendable = false;
                own.diverged = true;
                own.tag = None;
                self.dirty.insert(key);
            }
        }
    }

    fn stuck(&mut self, error: String) {
        self.out.push(Action::Publish(Notice::Stuck(error)));
        self.set_phase(Phase::Stuck);
    }

    /// One window as it will be adopted again: the members it has and those whose summaries came
    /// late, and the reports of that set. `None` if a report of a member the window has is not
    /// held yet (it is asked for). A late member whose reports are not all in after `ABSENT_NS` is
    /// left out, so that a summary nobody backs holds nobody up; it is added when its reports
    /// come. The wait is the oldest late window's.
    fn target_for(&mut self, window: u64) -> Option<Target<E::Item>> {
        let have_cell = self.have(window);
        let have = have_cell.present;
        let void = self.void_mask(window) | have_cell.void;
        // A member void for the window leaves it, and its reports with it.
        let mut mask = (self.held_mask(window) | have) & !void;
        if self.cfg.bugs.has(Bug::ShrinkRevision)
            && mask != have
            && self.stale.first() == Some(&window)
        {
            // The planted bug: a member the window had is dropped in the place of the one added.
            let dropped = have & !(1 << self.cfg.id);
            mask &= !(dropped & dropped.wrapping_neg());
        }
        let mut found = self.set_of(window, mask);
        // The wait is counted from the oldest late window: those after it are late again and
        // again for a member whose reports never come (it lists what it does not serve), and
        // each new one waiting its own `ABSENT_NS` would hold every revision back for good.
        let since = |w: &u64| self.stale_since.get(w).copied();
        let past = |at: Option<u64>| {
            at.is_some_and(|at| self.ticks.saturating_sub(at) >= self.absent_ticks())
        };
        let waited =
            past(since(&window)) || self.stale.first().is_some_and(|lead| past(since(lead)));
        if found.is_none() && waited {
            let mut kept = have;
            for m in 0..self.cfg.members {
                let bit = 1u64 << m;
                if mask & !have & bit != 0 && self.set_of(window, kept | bit).is_some() {
                    kept |= bit;
                }
            }
            mask = kept;
            found = self.set_of(window, mask);
        }
        match found {
            Some((set, union)) => {
                let cell = Cell {
                    present: mask,
                    void,
                };
                Some(Target {
                    window,
                    cell,
                    changed: cell != have_cell,
                    set,
                    union,
                })
            }
            None => {
                // Only a window the node adopted with every member it holds now: its
                // reports were lost since (a window with a member to add waits for that
                // member's reports, which are asked for as those of a stale one).
                if mask & !have == 0 {
                    self.blocked.insert(window);
                    self.read_lost(window);
                }
                None
            }
        }
    }
}
