//! Going back further than memory holds (shell): from the node's own log.
//!
//! Snapshots, summaries and reports are kept in memory for the last [`super::KEEP_WINDOWS`]
//! windows. After a partition longer than that, both sides hold different sets for windows older
//! than that, and a checkpoint of today covers all of them (it is a function of every window
//! before it), so nobody compares until the old windows are the same too. The node then reads its
//! whole log (`Action::ReadLog`), keeps what it holds for the old windows in memory for
//! [`super::DEEP_TICKS`], asks its peers for the summaries and reports the claims they published
//! show it lacks, and goes back to the start of the comparison lane (the snapshot taken before
//! the first window) to adopt every window again, in the same way as a revision. A node reads its
//! log at most once in [`super::DEEP_TICKS`] plus [`super::DEEP_COOLDOWN`] ticks, whoever asks.
//!
//! A member whose checkpoints or questions made the node read for nothing waits twice as long as
//! it did before it can cause another read, from those 80 ticks up to
//! [`super::DEEP_BACKOFF_MAX`]. A read brought something when the node went back to the start of
//! the lane in the time of the read, which it does only for what the read brought; the members
//! it was for are then forgiven. A member that is honest and was cut off pays nothing, because
//! nothing is held against a member until a read it caused has come to nothing. A member's wait
//! is forgotten once `DEEP_BACKOFF_MAX` ticks have passed since it ended, so a member that is
//! down for a stretch, and again hours later, is waited for at the first speed each time.
//!
//! A gap longer than the log is not bridged here: that node is rebuilt from a peer's snapshot,
//! as a node is today.

use super::*;

impl<E: Engine> Machine<E> {
    /// The members each window is missing that the claims of each member show: those whose
    /// summaries its checkpoint covers and the node's own windows do not, and those it says are
    /// void and the node's do not. One map for each member, from window to members.
    fn cover_wants_by(&self) -> Vec<BTreeMap<u64, u64>> {
        let mut wants: Vec<BTreeMap<u64, u64>> = vec![BTreeMap::new(); self.cfg.members];
        for ((member, lane, _), claim) in &self.direct {
            if *lane != LaneKind::Compare || *member == self.cfg.id {
                continue;
            }
            let Some(mine) = wants.get_mut(*member) else {
                continue;
            };
            for (start, count, members) in claim.cover.above(&self.cells) {
                let end = start.saturating_add(u64::from(count)).min(self.cells.len());
                for i in start..end {
                    let window = self.cfg.first_window.saturating_add(i);
                    let extra = members & self.needed_mask(window);
                    if extra != 0 {
                        *mine.entry(window).or_insert(0) |= extra;
                    }
                }
            }
        }
        wants
    }

    /// The same for every member's claims together.
    pub(super) fn cover_wants(&self) -> BTreeMap<u64, u64> {
        let mut wants: BTreeMap<u64, u64> = BTreeMap::new();
        for (window, members) in self.cover_wants_by().into_iter().flatten() {
            *wants.entry(window).or_insert(0) |= members;
        }
        wants
    }

    /// The members whose claims want windows older than memory holds, one bit each.
    pub(super) fn deep_askers(&self) -> u64 {
        let floor = self.normal_horizon();
        self.cover_wants_by()
            .iter()
            .enumerate()
            .filter(|(_, wants)| wants.keys().any(|w| *w < floor))
            .fold(0, |mask, (member, _)| mask | 1 << member)
    }

    /// Reads the log when it is wanted and drops it again when its time is up.
    pub(super) fn deep_step(&mut self) {
        if self.deep.is_some_and(|until| self.ticks >= until) {
            self.deep = None;
            self.deep_ready = self.ticks.saturating_add(DEEP_COOLDOWN);
            self.settle_blame();
            // Windows a proof made void that the read did not get the node to go back over (the
            // reports of a window were not all held, say): they are tried again once, not for ever.
            if self.deep_gain > self.deep_gain_at_read {
                self.owed_futile = 0;
            } else if !self.owed.is_empty() {
                self.owed_futile += 1;
                if self.owed_futile >= 2 {
                    self.owed.clear();
                    self.owed_futile = 0;
                }
            }
            self.prune();
        }
        if self.deep.is_some() || self.deep_reading || self.ticks < self.deep_ready {
            return;
        }
        // A member's wait is forgotten once `DEEP_BACKOFF_MAX` ticks have passed since it ended:
        // a member that was down for a stretch and needs this node's old windows is not held to
        // the level of the outages before, for as long as the node runs.
        let now = self.ticks;
        self.deep_backoff
            .retain(|_, (_, until)| now < until.saturating_add(DEEP_BACKOFF_MAX));
        // Whoever made the node read its log for nothing waits longer each time before it can
        // cause another read.
        let free = |p: usize| {
            self.deep_backoff
                .get(&p)
                .is_none_or(|(_, until)| self.ticks >= *until)
        };
        let askers = self.deep_askers();
        let covers = (0..self.cfg.members)
            .filter(|p| askers >> p & 1 == 1 && free(*p))
            .fold(0u64, |mask, p| mask | 1 << p);
        let asked_by = self
            .deep_wanted_by
            .iter()
            .filter(|p| free(**p))
            .fold(covers, |mask, p| mask | 1 << p);
        // The peer of a search that wants the headers of windows older than memory.
        let asked_by = self
            .search_wants_log()
            .filter(|p| free(*p))
            .map_or(asked_by, |p| asked_by | 1 << p);
        self.deep_wanted_by.clear();
        // A proof against a member in a window older than memory asks for the read by itself: it
        // is the node's own, not a peer's, and it is paid for by the proof.
        if asked_by != 0 || !self.owed.is_empty() {
            self.deep_blame = asked_by;
            self.deep_gain_at_read = self.deep_gain;
            self.deep_reading = true;
            self.out.push(Action::ReadLog);
        }
    }

    /// At the end of a read: if the node went back to the start of the lane meanwhile (a revision
    /// older than its snapshots, which only what the read brought makes), the members it was for
    /// are forgiven; otherwise each waits twice as long as it did before it can cause a read
    /// again.
    fn settle_blame(&mut self) {
        let gained = self.deep_gain > self.deep_gain_at_read;
        for p in 0..self.cfg.members {
            if self.deep_blame >> p & 1 == 0 {
                continue;
            }
            if gained {
                self.deep_backoff.remove(&p);
            } else {
                let wait = self
                    .deep_backoff
                    .get(&p)
                    .map_or(DEEP_TICKS + DEEP_COOLDOWN, |(wait, _)| {
                        wait.saturating_mul(2)
                    })
                    .min(DEEP_BACKOFF_MAX);
                self.deep_backoff
                    .insert(p, (wait, self.ticks.saturating_add(wait)));
            }
        }
        self.deep_blame = 0;
    }

    /// Keeps what the log holds for the windows older than memory, for a while.
    pub(super) fn load_log(&mut self, log: &[u8]) {
        if !self.deep_reading {
            return;
        }
        self.deep_reading = false;
        let (log_frames, _, _) = frames(log);
        let mut sets: BTreeMap<u64, BTreeSet<Hash>> = BTreeMap::new();
        for payload in log_frames {
            let mut r = Reader::new(payload);
            match r.u8() {
                Some(TAG_SUMMARY) => {
                    if let (Some(summary), Some(tag)) = (get_summary(&mut r), get_tag(&mut r)) {
                        self.summaries
                            .entry((summary.window, self.cfg.id))
                            .or_insert(Signed { summary, tag });
                    }
                }
                Some(TAG_PEER_SUMMARY) => {
                    let read = (|| {
                        let member = usize::from(r.u8()?);
                        Some((member, get_signed(&mut r)?))
                    })();
                    if let Some((member, signed)) = read {
                        self.summaries
                            .entry((signed.summary.window, member))
                            .or_insert(signed);
                    }
                }
                Some(TAG_VOID) => {
                    if let Some((member, window, proof)) = get_proof::<E>(&mut r) {
                        if self.proof_holds(member, window, &proof) {
                            self.voids.entry((window, member)).or_insert(proof);
                        }
                    }
                }
                Some(TAG_ADOPT | TAG_REVISE) => {
                    let read = (|| {
                        let window = r.u64()?;
                        let _present = r.u64()?;
                        let _void = r.u64()?;
                        let count = r.u32()? as usize;
                        let mut set = Vec::new();
                        for _ in 0..count {
                            set.push(E::decode_item(r.bytes()?)?);
                        }
                        Some((window, set))
                    })();
                    if let Some((window, set)) = read {
                        sets.insert(window, set.iter().map(E::leaf).collect());
                        for item in set {
                            // A copy in memory that a flipped bit spoiled is not kept over the
                            // one the log holds: this node would pass it on to a peer for good.
                            let slot = self
                                .items
                                .entry((window, E::leaf(&item)))
                                .or_insert_with(|| item.clone());
                            if !E::intact(slot) && E::intact(&item) {
                                *slot = item;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        for (window, leaves) in sets {
            self.unions.entry(window).or_insert(leaves);
        }
        self.deep = Some(self.ticks.saturating_add(DEEP_TICKS));
        self.deep_sessions += 1;
        self.out.push(Action::Publish(Notice::Deep {
            from: self.cfg.first_window,
            asked_by: self.deep_blame,
        }));
        for window in self.cfg.first_window..self.next {
            let have = self.have(window);
            if self.held_mask(window) & !have.present != 0
                || self.void_mask(window) & !have.void != 0
            {
                self.stale.insert(window);
                self.stale_since.entry(window).or_insert(self.ticks);
            }
        }
    }
}
