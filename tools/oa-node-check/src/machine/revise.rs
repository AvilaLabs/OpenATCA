//! Going back and adopting again (shell): the set of a window only grows.
//!
//! A summary that comes for a window the node has already adopted is added to it. The node goes
//! back to the state before the first window that changes (a snapshot held in memory), adopts
//! the union and replays the windows after it, then publishes revised checkpoints, each with a
//! cover strictly larger than the one it replaces. What bounds the work: a node goes back at most
//! [`super::KEEP_WINDOWS`] windows (all of them, after reading its log), a summary of a member
//! for a window changes that window once (the sets only grow), and after a revision that replayed
//! `k` windows the next waits `k` over [`super::Engine::REPLAY_WINDOWS_PER_TICK`] ticks, whatever
//! came meanwhile going into that one. A member that sends summaries one at a time so that each
//! makes a node go back far can then cost it that many windows a tick and no more, and no
//! summary is lost: the node ends with the same sets, a little later.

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

impl<E: Engine> Machine<E> {
    /// Adds the summaries that came late to the windows already adopted. False if nothing was
    /// done: nothing is late, the reports are not all in yet, or the node already went back once
    /// this tick.
    pub(super) fn revise(&mut self) -> bool {
        if self.cfg.bugs.has(Bug::NeverRevise) {
            self.stale.clear();
            return false;
        }
        let horizon = self.horizon();
        let next = self.next;
        self.stale.retain(|w| *w >= horizon && *w < next);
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
        // Older than the snapshots held: back to the start of the lane, every window again.
        let oldest = self.snaps.keys().next().copied().unwrap_or(self.next);
        let deep = first < oldest;
        let start = if deep { self.cfg.first_window } else { first };
        let Some(targets) = self.targets_from(start) else {
            return false;
        };
        if !targets.iter().any(|t| t.changed) {
            self.last_idle_tick = self.ticks;
            return false;
        }
        let rewind = if deep {
            Some(start)
        } else {
            targets
                .iter()
                .find(|t| t.union != self.unions.get(&t.window).cloned().unwrap_or_default())
                .map(|t| t.window)
        };
        if let Some(from) = rewind {
            if deep && from == self.cfg.first_window {
                let genesis = self.genesis.clone();
                self.engine.restore(&genesis);
            } else {
                let Some(snap) = self.snaps.get(&from).cloned() else {
                    return false;
                };
                self.engine.restore(&snap);
            }
        }
        let mut bodies: BTreeMap<u64, CheckpointBody> = BTreeMap::new();
        for target in &targets {
            if rewind.is_some_and(|from| target.window >= from) {
                let snap = self.engine.snapshot();
                match self.engine.adopt(target.window, &target.set) {
                    Ok(body) => {
                        self.snaps.insert(target.window, snap);
                        self.note_point(&body);
                        bodies.insert(target.window, body);
                    }
                    Err(error) => {
                        self.out.push(Action::Publish(Notice::Stuck(error)));
                        self.set_phase(Phase::Stuck);
                        return false;
                    }
                }
            }
        }
        for target in &targets {
            let idx = self.index_of(target.window);
            self.cells.set(idx, target.cell);
            if target.changed {
                let mut w = Writer::default();
                w.u8(TAG_REVISE)
                    .u64(target.window)
                    .u64(target.cell.present)
                    .u64(target.cell.void)
                    .u32(u32::try_from(target.set.len()).unwrap_or(u32::MAX));
                target.set.iter().for_each(|item| {
                    w.bytes(&E::encode_item(item));
                });
                self.write(File::Log, &w.0);
            }
            self.unions.insert(target.window, target.union.clone());
        }
        let last = targets.last().map_or(first, |t| t.window);
        let replayed = u64::try_from(bodies.len()).unwrap_or(u64::MAX);
        let publish_from = self.normal_horizon();
        for target in targets {
            if target.window < publish_from {
                continue;
            }
            let body = match bodies.remove(&target.window) {
                Some(body) => body,
                None => match self.own.get(&(LaneKind::Compare, target.window)) {
                    Some(own) => own.body.clone(),
                    None => continue,
                },
            };
            let cover = self.cover_through(target.window);
            self.derive(LaneKind::Compare, body, cover);
            self.recheck_shadow(target.window);
        }
        self.last_revise_tick = self.ticks;
        if deep {
            self.deep_gain += 1;
        }
        // The windows a proof made void that the node owed a revision of, and that this one
        // brought up to date (it may have been any revision: the snapshots a restart left reach
        // back as far as the log did).
        let done: Vec<u64> = self
            .owed
            .iter()
            .copied()
            .filter(|w| self.have(*w).void & self.void_mask(*w) == self.void_mask(*w))
            .collect();
        for w in done {
            self.owed.remove(&w);
        }
        self.replay_ready = self
            .ticks
            .saturating_add(replayed.div_ceil(E::REPLAY_WINDOWS_PER_TICK.max(1)));
        self.revisions += 1;
        self.out.push(Action::Publish(Notice::Revised {
            from: first,
            to: last,
            replayed,
        }));
        self.note_absent(last);
        true
    }

    /// The windows from `first` to the latest adopted as they will be adopted again: each with
    /// the members it has and those whose summaries came late, and the reports of that set. `None`
    /// if a report of a member the window has is not held yet (it is asked for). A late member
    /// whose reports are not all in after `ABSENT_NS` is left out, so that a summary nobody backs
    /// holds nobody up; it is added when its reports come. The wait is the oldest late window's.
    fn targets_from(&mut self, first: u64) -> Option<Vec<Target<E::Item>>> {
        let mut targets = Vec::new();
        let mut waiting = false;
        self.blocked.clear();
        for window in first..self.next {
            let have_cell = self.have(window);
            let have = have_cell.present;
            let void = self.void_mask(window) | have_cell.void;
            // A member void for the window leaves it, and its reports with it.
            let mut mask = (self.held_mask(window) | have) & !void;
            if self.cfg.bugs.has(Bug::ShrinkRevision) && mask != have && window == first {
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
                    targets.push(Target {
                        window,
                        cell,
                        changed: cell != have_cell,
                        set,
                        union,
                    });
                }
                None => {
                    // Only a window the node adopted with every member it holds now: its
                    // reports were lost since (a window with a member to add waits for that
                    // member's reports, which are asked for as those of a stale one).
                    if mask & !have == 0 {
                        self.blocked.insert(window);
                    }
                    waiting = true;
                }
            }
        }
        (!waiting).then_some(targets)
    }
}
