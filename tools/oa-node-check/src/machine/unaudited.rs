//! What is owed an audit (shell, OA-NOD-059): one standing rule, whatever the cause.
//!
//! A window is compared with a peer when the node held the peer's own comparison checkpoint of it,
//! heard from the peer itself, before the window left memory. A window that leaves memory
//! without it, of a peer that was a member for it, is owed: a loss of power, a second one, a
//! silence, a link that lost messages, late frames and a restart are all this one case, and nothing
//! else decides it. It is decided in one place, where windows leave memory
//! (`Machine::feed_digests` calls [`Machine::window_left`] for each, once and in order).
//!
//! For each peer the node keeps the first window owed, and only an audit that covered the windows
//! from there on moves it (`audit.rs`). A block the audit could not cover (the peer never answers
//! for it, or either of the two no longer keeps its digests) is passed over, so that the blocks
//! after it are audited, and stays owed: the first window owed is then of that block, until the
//! node is started again and asks once more, or until it is too old.
//!
//! What can never be paid has an end ([`Never`]): a member that was removed owes nothing for the
//! windows after that and is asked for none before, once the last window it was needed for has left
//! memory; and nobody can audit a block whose digests are let go of (`DIGEST_KEEP_BLOCKS`, seven
//! days). Such a debt is closed: a frame of the log of its own (`TAG_NEVER`) and one notice say from
//! when to when the two were never compared, and it is owed no more. One that goes on, with a peer
//! that is gone for weeks, is closed a day at a time.
//!
//! The record is at most one window for each peer. Each change is a frame of the log
//! (`TAG_UNAUDITED`) with the window up to which all of them were decided. A start takes the last
//! frame and decides the windows after it again, from the checkpoints its log holds: one that was
//! compared from memory and never logged (its member's bucket was empty) is audited for nothing.
//!
//! What a person is told is worked out here too, from the same record (`Notice::CaughtUp`,
//! `Notice::Owed`).

use super::audit::{AUDIT_BLOCKS, AUDIT_SLACK_WINDOWS, DIGEST_KEEP_BLOCKS};
use super::power::LATE_WINDOWS;
use super::*;
use std::collections::btree_map::Entry;

/// What the node owes one peer.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per peer at most
pub(super) struct Owed {
    /// The first window owed: what the log holds.
    first: u64,
    /// The window after the last one that left memory not compared.
    to: u64,
    /// The next window to audit. Those from `first` to it were covered, but for those passed over.
    next: u64,
    /// The first window owed of each block passed over: of the blocks digests are kept of, so
    /// `DIGEST_KEEP_BLOCKS` and a day at most.
    passed: BTreeSet<u64>,
}

impl Owed {
    /// The windows an audit is still to be made of, from the first to one past the last, if any
    /// is: those passed over are not asked about again.
    pub(super) fn due(&self) -> Option<(u64, u64)> {
        (self.next < self.to).then_some((self.next, self.to))
    }

    /// The first window neither covered nor passed over by an audit, or passed over: `None` when
    /// nothing is owed any more.
    fn first_left(&self) -> Option<u64> {
        let next = self.due().map(|(next, _)| next);
        self.passed.first().copied().into_iter().chain(next).min()
    }

    /// Nothing before `end` is owed any more. Returns the first window that was, and the one after
    /// the last, if one was; `block_end` gives the end of the block of a window.
    fn close(&mut self, end: u64, block_end: impl Fn(u64) -> u64) -> Option<(u64, u64)> {
        let first = self.first_left().filter(|first| *first < end)?;
        let rest = self.passed.split_off(&end);
        let passed = std::mem::replace(&mut self.passed, rest);
        let passed = passed.last().map(|window| block_end(*window));
        let due = self.due().filter(|(next, _)| *next < end).map(|(_, to)| to);
        let last = passed.into_iter().chain(due).max()?;
        self.next = self.next.max(end);
        self.first = self.first_left().unwrap_or(self.first);
        Some((first, last.min(self.to).min(end)))
    }
}

/// What was last said of the comparison: the members not heard, those an audit is owed with, each
/// with whether windows were passed over, and those the node does not hold one record with.
type Said = (Vec<usize>, Vec<(usize, bool)>, Vec<usize>);

// A7.2: cold struct, size guard waived: one per node
#[derive(Default)]
pub(super) struct State {
    peers: BTreeMap<usize, Owed>,
    /// The windows below this one were decided.
    decided: u64,
    /// The window up to which the audits with each peer have covered what was owed.
    covered: BTreeMap<usize, u64>,
    /// The record differs from the last frame of the log.
    changed: bool,
    said: Said,
    /// The tick from which on nothing but a difference of the records kept the node from saying it
    /// has caught up.
    apart_since: Option<u64>,
    /// The tick the records were last looked at in: once a tick is enough.
    looked: u64,
}

impl State {
    /// Takes a frame of the log. None if it does not read; else whether windows were being
    /// skipped, or adopted after they were.
    pub(super) fn replayed(&mut self, r: &mut Reader<'_>) -> Option<bool> {
        let skipping = r.u8()? != 0;
        let decided = r.u64()?;
        let mut peers = BTreeMap::new();
        for _ in 0..r.u8()? {
            let peer = usize::from(r.u8()?);
            let first = r.u64()?;
            let owed = Owed {
                first,
                to: decided,
                next: first,
                passed: BTreeSet::new(),
            };
            peers.insert(peer, owed);
        }
        self.peers = peers;
        self.decided = decided;
        Some(skipping)
    }

    pub(super) fn with(&self, peer: usize) -> Option<&Owed> {
        self.peers.get(&peer)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (usize, &Owed)> {
        self.peers.iter().map(|(peer, owed)| (*peer, owed))
    }
}

impl<E: Engine> Machine<E> {
    /// The first window that left memory not compared with a peer and that no audit has covered,
    /// while there is one.
    pub fn unaudited_from(&self) -> Option<u64> {
        self.unaudited.peers.values().map(|owed| owed.first).min()
    }

    /// The first window owed an audit with each peer it is owed with.
    pub fn unaudited(&self) -> BTreeMap<usize, u64> {
        self.unaudited.iter().map(|(p, o)| (p, o.first)).collect()
    }

    /// What is owed `peer`: the first window, the one after the last, and the block the next audit
    /// begins at.
    pub fn unaudited_with(&self, peer: usize) -> Option<(u64, u64, u64)> {
        let owed = self.unaudited.with(peer)?;
        Some((owed.first, owed.to, self.block_of(owed.next)))
    }

    /// The blocks owed an audit with `peer`: those passed over and those still to be asked about.
    pub fn unaudited_blocks(&self, peer: usize) -> BTreeSet<u64> {
        let Some(owed) = self.unaudited.with(peer) else {
            return BTreeSet::new();
        };
        let due = owed.due().into_iter().flat_map(|(next, to)| next..to);
        let passed = owed.passed.iter().copied();
        passed.chain(due).map(|w| self.block_of(w)).collect()
    }

    /// `window` leaves memory: it is owed an audit with each peer that was a member for it and whose
    /// checkpoint of it the node did not hold. The [`AUDIT_SLACK_WINDOWS`] before it go with it:
    /// what the peer had to pass on of the others' checkpoints of them may not have come.
    pub(super) fn window_left(&mut self, window: u64) {
        if window < self.unaudited.decided {
            return;
        }
        self.unaudited.decided = window.saturating_add(1);
        for peer in self.peers() {
            if self.needs(peer, window) && !self.compared_with(peer, window) {
                self.owe_audit(peer, window);
            }
        }
    }

    /// Whether the node holds the checkpoint of `window` that `peer` itself gave it.
    fn compared_with(&self, peer: usize, window: u64) -> bool {
        self.direct.contains_key(&(peer, LaneKind::Compare, window))
    }

    fn owe_audit(&mut self, peer: usize, window: u64) {
        let covered = self.unaudited.covered.get(&peer).copied().unwrap_or(0);
        let from = window
            .saturating_sub(AUDIT_SLACK_WINDOWS)
            .max(self.cfg.first_window)
            .max(covered.min(window));
        let to = window.saturating_add(1);
        match self.unaudited.peers.get_mut(&peer) {
            Some(owed) => {
                if owed.next >= owed.to {
                    // Only windows passed over were left: those since were compared.
                    owed.next = owed.next.max(from);
                }
                owed.to = to;
            }
            None => {
                let owed = Owed {
                    first: from,
                    to,
                    next: from,
                    passed: BTreeSet::new(),
                };
                self.unaudited.peers.insert(peer, owed);
                self.unaudited.changed = true;
            }
        }
    }

    /// Whether `window` was not compared with `peer`: owed an audit, or in memory without the
    /// peer's checkpoint.
    pub(super) fn not_compared(&self, peer: usize, window: u64) -> bool {
        if window < self.unaudited.decided {
            return self
                .unaudited
                .with(peer)
                .is_some_and(|owed| window >= owed.first && window < owed.to);
        }
        !self.compared_with(peer, window)
    }

    /// Whether the block, or what the node has adopted of it, holds a window not compared with `peer`.
    pub(super) fn block_not_compared(&self, peer: usize, block: u64) -> bool {
        let (first, end) = self.block_windows(block);
        (first..end.min(self.next)).any(|w| self.needs(peer, w) && self.not_compared(peer, w))
    }

    /// The first window that is not decided: in memory, or out of it since the node last dropped
    /// what left ([`Self::prune`], every 16 ticks).
    fn undecided_from(&self) -> u64 {
        self.unaudited.decided.max(self.cfg.first_window)
    }

    /// The first window that was not compared with every peer: owed an audit, in memory without the
    /// checkpoint of one, or the one the node is to adopt next.
    pub(super) fn first_not_compared(&self) -> u64 {
        let in_memory = (self.undecided_from()..self.next).find(|w| {
            self.peers()
                .into_iter()
                .any(|p| self.needs(p, *w) && !self.compared_with(p, *w))
        });
        self.unaudited_from()
            .into_iter()
            .chain(in_memory)
            .min()
            .unwrap_or(self.next)
    }

    /// An audit with `peer` begins at `window`: what was passed over from there on is asked again.
    pub(super) fn audit_begins(&mut self, peer: usize, window: u64) {
        if let Some(owed) = self.unaudited.peers.get_mut(&peer) {
            owed.passed.split_off(&window);
        }
    }

    /// The audit with `peer` goes on past a block it cannot cover: its windows stay owed.
    pub(super) fn audit_passes(&mut self, peer: usize, block: u64) {
        let (window, end) = self.block_windows(block);
        let owed = self.unaudited.peers.get_mut(&peer);
        // An audit asks about the blocks in memory too, and what those owe is not decided yet.
        if let Some(owed) = owed.filter(|owed| end > owed.first && window < owed.to) {
            owed.passed.insert(window.max(owed.first));
        }
    }

    /// An audit with `peer` ended: of what is owed it covered the windows before `end`, less those
    /// passed over. This alone moves the first window owed.
    pub(super) fn audit_covered(&mut self, peer: usize, end: u64) {
        let Some(owed) = self.unaudited.peers.get_mut(&peer) else {
            return;
        };
        owed.next = owed.next.max(end);
        self.unaudited.covered.insert(peer, owed.next);
        match owed.first_left() {
            Some(first) => owed.first = first,
            None => {
                self.unaudited.peers.remove(&peer);
            }
        }
        self.unaudited.changed = true;
        self.log_unaudited();
    }

    /// Ends what can never be paid: said once, written to the log with the reason, and owed no more.
    pub(super) fn close_never_paid(&mut self) {
        let kept = self.digested_blocks().saturating_sub(DIGEST_KEEP_BLOCKS);
        let oldest = self.block_windows(kept).0;
        let day = AUDIT_BLOCKS.saturating_mul(self.cfg.keep_windows.max(1));
        let decided = self.unaudited.decided;
        let (start, size) = (self.cfg.first_window, self.cfg.keep_windows.max(1));
        let block_end = |window: u64| start + ((window - start) / size + 1) * size;
        let mut closed = Vec::new();
        for (peer, owed) in &mut self.unaudited.peers {
            let removed = self.revoked.get(peer).filter(|from| decided >= **from);
            // A debt that goes on is closed a day at a time, not a block at a time.
            let old = owed.to <= oldest || owed.first.saturating_add(day) <= oldest;
            let (end, why) = match removed {
                Some(_) => (decided, Never::Removed),
                None if old => (oldest, Never::Old),
                None => continue,
            };
            if let Some((from, to)) = owed.close(end, block_end) {
                closed.push((*peer, from, to, why));
            }
        }
        for (peer, from, to, why) in closed {
            if let Entry::Occupied(owed) = self.unaudited.peers.entry(peer) {
                if owed.get().first_left().is_none() {
                    owed.remove();
                }
            }
            let mut w = Writer::default();
            w.u8(TAG_NEVER)
                .u8(u8::try_from(peer).unwrap_or(u8::MAX))
                .u8(why as u8)
                .u64(from)
                .u64(to);
            self.write(File::Log, &w.0);
            self.unaudited.changed = true;
            self.out.push(Action::Publish(Notice::NeverCompared {
                peer,
                from,
                to: to.saturating_sub(1),
                why,
            }));
        }
    }

    /// Writes the record to the log if it changed.
    pub(super) fn log_unaudited(&mut self) {
        if !std::mem::take(&mut self.unaudited.changed) {
            return;
        }
        let owed = &self.unaudited.peers;
        let mut w = Writer::default();
        w.u8(TAG_UNAUDITED)
            .u8(u8::from(self.power.skipping()))
            .u64(self.unaudited.decided)
            .u8(u8::try_from(owed.len()).unwrap_or(u8::MAX));
        for (peer, owed) in owed {
            w.u8(u8::try_from(*peer).unwrap_or(u8::MAX)).u64(owed.first);
        }
        self.write(File::Log, &w.0);
    }

    /// Whether windows are being skipped changed: a part of the record.
    pub(super) fn log_skipping(&mut self) {
        self.unaudited.changed = true;
        self.log_unaudited();
    }

    // ---- what is said ----

    /// The node begins to catch up, or its comparison ends: what is owed is said again after.
    pub(super) fn owed_unsaid(&mut self) {
        self.unaudited.said = Said::default();
    }

    /// Says how the comparison stands once the lane has no backlog: caught up only when every
    /// member is heard, no audit is owed and the node holds one record with each member, every
    /// window of it but the newest compared; else who is not heard, what is owed, and with whom the
    /// record is not one if that has lasted for `SILENT_TICKS`; once each time that changes.
    pub(super) fn say_comparison(&mut self) {
        let nothing_open = !self.power.stated()
            && self.unaudited.said == Said::default()
            && self.unaudited.peers.is_empty();
        if self.power.backlog(self.next) || nothing_open {
            self.unaudited.apart_since = None;
            return;
        }
        let audits: Vec<OwedAudit> = self
            .unaudited
            .iter()
            .map(|(peer, owed)| OwedAudit {
                peer,
                from: owed.first,
                // Said when the audit has ended, with the window it left owed.
                passed: owed.passed.first() == Some(&owed.first),
            })
            .collect();
        let unheard = self.silent_since_return();
        let missing: Vec<usize> = self
            .peers()
            .into_iter()
            .filter(|p| self.needs(*p, self.next))
            .filter(|p| self.silent(*p) || unheard >> p & 1 == 1)
            .collect();
        let mut apart = Vec::new();
        if missing.is_empty() && audits.is_empty() {
            if self.power.unheard_mask() != 0 || self.unaudited.looked == self.ticks {
                return;
            }
            self.unaudited.looked = self.ticks;
            apart = self.apart();
            let settled = self.stale.is_empty()
                && self.owed.is_empty()
                && self.replay.is_none()
                && self.cover_wants().is_empty();
            if settled && apart.is_empty() {
                self.power.say_caught_up();
                self.owed_unsaid();
                self.out.push(Action::Publish(Notice::CaughtUp));
                return;
            }
            let since = *self.unaudited.apart_since.get_or_insert(self.ticks);
            if self.ticks.saturating_sub(since) < SILENT_TICKS || apart.is_empty() {
                return;
            }
        } else {
            self.unaudited.apart_since = None;
        }
        let said: Said = (
            missing.clone(),
            audits.iter().map(|a| (a.peer, a.passed)).collect(),
            apart.iter().map(|(peer, _)| *peer).collect(),
        );
        if said != self.unaudited.said {
            self.unaudited.said = said;
            self.power.say_caught_up();
            self.out.push(Action::Publish(Notice::Owed {
                missing,
                audits,
                apart,
            }));
        }
    }

    /// The members the node does not hold one record with, each with the first window that shows
    /// it: a window in memory adopted without the member's reports, or with the member's checkpoint of
    /// it not held or made of other reports than the node's; a window of any age that lacks reports
    /// of the member that are here or that a peer has; a proof against the member not taken in yet.
    /// The newest windows are left out, whose checkpoints are on their way.
    fn apart(&self) -> Vec<(usize, u64)> {
        let mut out: BTreeMap<usize, u64> = BTreeMap::new();
        let mut note = |members: u64, window: u64| {
            let peers = self.peers().into_iter();
            for m in peers.filter(|m| members >> m & 1 == 1) {
                let from = out.entry(m).or_insert(window);
                *from = (*from).min(window);
            }
        };
        for (window, members) in self.cover_wants().into_iter().chain(self.owed.clone()) {
            note(members, window);
        }
        for window in self.stale.iter().copied() {
            note(self.held_mask(window) & !self.have(window).present, window);
        }
        for window in self.undecided_from()..self.next.saturating_sub(LATE_WINDOWS) {
            let have = self.have(window);
            note(
                self.needed_mask(window) & !have.present & !have.void,
                window,
            );
            let cover = self.cover_through(window);
            for peer in self.peers() {
                if self.needs(peer, window) && !self.same_record(peer, window, &cover) {
                    note(1 << peer, window);
                }
            }
        }
        out.into_iter().collect()
    }

    /// Whether the checkpoint of `window` that `peer` itself gave the node is made of the reports the
    /// node's own is made of, in this window and every one before it, so that the two were compared.
    fn same_record(&self, peer: usize, window: u64, cover: &Cover) -> bool {
        let key = (LaneKind::Compare, window);
        let theirs = self.direct.get(&(peer, key.0, key.1));
        let own = self.own.get(&key);
        theirs.zip(own).is_some_and(|(theirs, own)| {
            theirs.cover == *cover && self.same_inputs(&theirs.body, &own.body)
        })
    }
}
