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
//! A gap longer than the log is not bridged here: that node is rebuilt from a peer's snapshot,
//! as a node is today.

use super::*;

impl<E: Engine> Machine<E> {
    /// The members each window is missing that the claims of one member show: those whose
    /// summaries its checkpoint covers and the node's own windows do not, and those it says are
    /// void and the node's do not.
    fn cover_wants_of(&self, claimant: usize) -> BTreeMap<u64, u64> {
        let mut wants: BTreeMap<u64, u64> = BTreeMap::new();
        for ((member, lane, _), claim) in &self.direct {
            if *lane != LaneKind::Compare || *member != claimant || *member == self.cfg.id {
                continue;
            }
            let mine = &self.cells;
            for (start, count, members) in claim.cover.above(mine) {
                let end = start.saturating_add(u64::from(count)).min(self.cells.len());
                for i in start..end {
                    let window = self.cfg.first_window.saturating_add(i);
                    let extra = members & self.needed_mask(window);
                    if extra != 0 {
                        *wants.entry(window).or_insert(0) |= extra;
                    }
                }
            }
        }
        wants
    }

    /// The same for every member's claims together.
    pub(super) fn cover_wants(&self) -> BTreeMap<u64, u64> {
        let mut wants: BTreeMap<u64, u64> = BTreeMap::new();
        for claimant in 0..self.cfg.members {
            for (window, members) in self.cover_wants_of(claimant) {
                *wants.entry(window).or_insert(0) |= members;
            }
        }
        wants
    }

    /// The same, for the windows older than memory holds, as the members whose claims want them.
    pub(super) fn deep_askers(&self) -> u64 {
        let floor = self.normal_horizon();
        (0..self.cfg.members)
            .filter(|c| self.cover_wants_of(*c).keys().any(|w| *w < floor))
            .fold(0, |mask, c| mask | 1 << c)
    }

    /// Reads the log when it is wanted and drops it again when its time is up.
    pub(super) fn deep_step(&mut self) {
        if self.deep.is_some_and(|until| self.ticks >= until) {
            self.deep = None;
            self.deep_ready = self.ticks.saturating_add(DEEP_COOLDOWN);
            self.prune();
        }
        if self.deep.is_some() || self.deep_reading || self.ticks < self.deep_ready {
            return;
        }
        let asked_by = self
            .deep_wanted_by
            .iter()
            .fold(self.deep_askers(), |mask, p| mask | 1 << p);
        if asked_by != 0 {
            self.deep_wanted_by.clear();
            self.deep_blame = asked_by;
            self.deep_reading = true;
            self.out.push(Action::ReadLog);
        }
    }

    /// Keeps what the log holds for the windows older than memory, for a while.
    pub(super) fn load_log(&mut self, log: &[u8]) {
        if !self.deep_reading {
            return;
        }
        self.deep_reading = false;
        let me = self.cfg.id;
        let (log_frames, _, _) = frames(log);
        let mut sets: BTreeMap<u64, BTreeSet<Hash>> = BTreeMap::new();
        for payload in log_frames {
            let mut r = Reader::new(payload);
            match r.u8() {
                Some(TAG_SUMMARY) => {
                    if let Some(summary) = get_summary(&mut r) {
                        let tag = self.auth.sign(me, &summary_bytes(&summary));
                        self.summaries
                            .entry((summary.window, me))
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
                            self.items.entry((window, E::leaf(&item))).or_insert(item);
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
