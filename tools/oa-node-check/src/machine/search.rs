//! Finding where two records differ, at any age (shell).
//!
//! Two nodes that hold the same members in every window can still hold different reports in a
//! window: a member signed two summaries of it, and each node took one. The record of a node
//! carries every window before the latest (its root is over all of them), so after one such
//! window the two nodes hold different records for good, and compare nothing of any window
//! after it. While the window is in memory the nodes find out as the summaries cross; after it
//! left memory (a cut-off longer than the memory, a member that hoards) nothing asks again,
//! because their covers are equal and nobody wants what the other holds. This is the one way
//! the node finds such a window, at any age.
//!
//! A node whose claim (the checkpoint of a peer, with the same members in every window) shows a
//! record that differs from its own for [`SEARCH_AFTER_TICKS`] starts a search with that peer, and
//! only one at a time:
//!
//! 1. **Narrow.** The root of a record says the whole prefix is the same, so the first window
//!    that differs is found by asking the peer for its size and root at up to [`PROBE_WINDOWS`]
//!    windows spread between the last window known to agree and the first known to differ, and
//!    taking the first that differs. A window in 17,280 (a day) takes three questions. The node
//!    keeps what its own record held at every window it adopted (a [`Point`], 72 bytes a window,
//!    1,244,160 bytes a day), so it needs no log for this.
//! 2. **Scan.** From that window on, the two exchange the hash of the inputs of each window,
//!    [`PROBE_WINDOWS`] at a time, up to [`SEARCH_SCAN_WINDOWS`] windows, and the windows whose
//!    inputs differ (at most [`SEARCH_HEADS_WINDOWS`]) are the ones to look into.
//! 3. **Headers.** For those windows, [`PROBE_WINDOWS`] at a time and all of one block of the log
//!    (so a peer that reads its log for them reads one block for each ask), the peer sends the
//!    signed headers it holds of each member. Two different headers of one member for one window with
//!    the member's tag on both are the proof that it signed two summaries (`Proof::Two`): the
//!    member is made void for the window (`make_void`), the proof is logged and passed on, and
//!    the node goes back over the window by the deep path. A window older than memory has its
//!    summaries only in the log, so each of the two reads its log, once, as for any question about
//!    a window older than memory (`LogAsks`). A node that does not read its log for the other (a
//!    read for it brought nothing, and it waits) compares the signed headers it kept of the last
//!    [`HEADS_KEPT_WINDOWS`] windows that left memory instead, and the other answers from those
//!    it kept: the two headers are the proof, and only the proof has a node read its log, for
//!    itself. So the wait of one peer does not hold a difference between two honest nodes.
//! 4. **Nothing found.** If the headers are all the same the record of one of them is not what its
//!    summaries make (a corrupted record, or a peer that lies about its own): that is a
//!    [`Notice::Record`], and the peer waits from [`SEARCH_WAIT_TICKS`] doubling up to an hour
//!    before the node searches with it again. So does a peer that answers nonsense, or does not
//!    answer in [`SEARCH_TIMEOUT_TICKS`], and no other peer is slowed by it.
//!
//! What a peer can make a node send in a day is bounded by a bucket of answered bytes for each
//! peer ([`ANSWER_BURST_BYTES`], filled [`ANSWER_REFILL_BYTES`] a tick), and what it can make the
//! node ask in a day by the waits above. A whole search sends at most 18,432 bytes (3 narrowing
//! probes, 16 of the scan, 17 asks for headers, one for each block the 1,024 windows scanned can
//! touch, 512 bytes each) and receives at most 1,014,784 (the points, 15,360 and 81,920, and the
//! headers of 64 members of 256 windows, 917,504); one
//! that finds nothing ends after the scan, at 9,728 and 97,280. A search that finds a proof is
//! paid for by what the proof is worth (the member is void in a window). See OA-NOD-032.

use super::*;

/// Windows one probe, or one ask for headers, is about, at most.
pub const PROBE_WINDOWS: usize = 64;
/// Ticks a difference of records with a peer must have lasted before the node searches for it:
/// a revision that is on its way settles most of them.
pub const SEARCH_AFTER_TICKS: u64 = 3;
/// The most windows a search scans for differing inputs.
pub const SEARCH_SCAN_WINDOWS: u64 = 1_024;
/// The most windows a search asks the headers of.
pub const SEARCH_HEADS_WINDOWS: usize = 256;
/// Ticks after which a question that is not answered is asked again.
pub(super) const SEARCH_RESEND_TICKS: u64 = 3;
/// Ticks a question about the record (a probe) may go without an answer: a peer answers it from
/// memory, at once.
pub const SEARCH_STEP_TICKS: u64 = 10;
/// Ticks a question about headers may go without an answer: a peer reads its log for the
/// headers of a window older than memory (a session, the wait before one, and a margin).
pub const SEARCH_TIMEOUT_TICKS: u64 = DEEP_TICKS + DEEP_COOLDOWN + 20;
/// Ticks a peer whose search found nothing waits before the node searches with it again, at first;
/// the wait doubles up to [`DEEP_BACKOFF_MAX`] (the same as for a read of the log for nothing).
pub const SEARCH_WAIT_TICKS: u64 = DEEP_TICKS + DEEP_COOLDOWN;
/// Bytes of answers to probes and asks for headers a peer may make a node send: a bucket that
/// [`ANSWER_REFILL_BYTES`] fills each tick. A search with nothing to find takes 97,280 bytes of
/// them, and 64 windows of headers of 64 members 229,376.
pub const ANSWER_BURST_BYTES: usize = 1 << 20;
pub const ANSWER_REFILL_BYTES: usize = 2 * 1024;
/// Bytes a point takes on the wire (window, size, root, inputs) and a header (member, window,
/// count, inputs, tag).
pub(super) const POINT_BYTES: usize = 80;
pub(super) const HEADER_ENTRY_BYTES: usize = 56;
/// Ticks after the last answer of headers that the node waits for proofs a peer sent beside them,
/// before it says whether the search found anything.
const SETTLE_TICKS: u64 = 3;
/// Windows back from the newest whose signed headers a node keeps once the windows have left its
/// memory, 56 bytes for each member and window: as many as a search scans, and more than the
/// longest wait of a search (`DEEP_BACKOFF_MAX` ticks, 720 windows) lets pass, so what a search
/// was put off behind is still kept when it is taken up again.
pub(super) const HEADS_KEPT_WINDOWS: u64 = SEARCH_SCAN_WINDOWS;

/// What a search is at.
// A7.2: cold enum, size guard waived: one per search
#[derive(Clone, Debug)]
enum Step {
    /// Every window before `low` is known to agree and `high` to differ.
    Narrow { low: u64, high: u64 },
    /// Windows from `from` on are scanned for inputs that differ, from `next`.
    Scan {
        from: u64,
        next: u64,
        found: Vec<u64>,
    },
    /// The windows whose headers are asked for, `at` the first of those not yet answered.
    Heads { found: Vec<u64>, at: usize },
    /// Everything is asked and answered: the verdict comes after `until`.
    Settle { until: u64, first: u64 },
}

/// A search with one peer.
// A7.2: cold struct, size guard waived: one per node at most
#[derive(Clone, Debug)]
pub(super) struct Search {
    peer: usize,
    /// The tick of the last answer that moved the search.
    moved: u64,
    /// Revisions and proofs the node had made when the search began.
    revisions: u64,
    proofs: u64,
    /// The window the peer's claim showed a difference in.
    window: u64,
    /// Times the search began again after answers that did not fit one another (the peer was
    /// revising between two questions).
    tries: u8,
    step: Step,
    /// The windows of the question in flight.
    asked: Vec<u64>,
    /// Whether a revision changed one of the windows whose headers are asked for.
    revised: bool,
}

impl<E: Engine> Machine<E> {
    /// Keeps what the record holds at a window the comparison lane adopted (again).
    pub(super) fn note_point(&mut self, body: &CheckpointBody) {
        let Ok(at) = usize::try_from(self.index_of(body.window.number)) else {
            return;
        };
        let point = Point {
            size: body.size,
            root: body.root,
            inputs: body.inputs,
        };
        if let Some(held) = self.points.get_mut(at) {
            *held = point;
            self.refresh_inputs_digest(body.window.number);
        } else if at == self.points.len() {
            self.points.push(point);
        }
    }

    /// What the node's record holds at a window it adopted.
    pub(super) fn point_at(&self, window: u64) -> Option<Point> {
        if window < self.cfg.first_window {
            return None;
        }
        self.points
            .get(usize::try_from(self.index_of(window)).ok()?)
            .copied()
    }

    /// What the node's record holds at each window it adopted, from the first.
    pub fn points(&self) -> &[Point] {
        &self.points
    }

    /// Whether a search is going on with a peer.
    pub fn searching(&self) -> Option<usize> {
        self.search.as_ref().map(|s| s.peer)
    }

    /// The peer a search is going on with that needs the node's log read, and the windows of the
    /// next headers it asks that the node does not hold, if there are any.
    pub(super) fn search_wants_log(&self) -> Option<(usize, Vec<u64>)> {
        let Some(search) = self.search.as_ref() else {
            return self.audit_wants_log();
        };
        match &search.step {
            Step::Heads { found, at } => {
                let batch = self.search_batch(search.peer, found, *at);
                let missing: Vec<u64> = batch
                    .iter()
                    .copied()
                    .filter(|w| *w < self.normal_horizon() && !self.holds(*w))
                    .collect();
                let read = !missing.is_empty() && !self.heads_ready(search.peer, &batch);
                read.then_some((search.peer, missing))
            }
            _ => None,
        }
    }

    /// Keeps the signed headers of the summaries in memory of windows older than memory, for the
    /// last [`HEADS_KEPT_WINDOWS`] windows: at every [`Self::prune`], before the summaries go.
    pub(super) fn keep_heads(&mut self) {
        let from = self.next.saturating_sub(HEADS_KEPT_WINDOWS);
        self.log_asks.kept.retain(|(w, _), _| *w >= from);
        if from >= self.kept_from {
            return;
        }
        let old = self.summaries.range((from, 0)..(self.kept_from, 0));
        let heads: Vec<_> = old.map(|(k, s)| (*k, signed_header(s))).collect();
        self.log_asks.kept.extend(heads);
    }

    /// Whether the node has the signed headers of a window without a read of its log: it holds
    /// the window, or the window is one of the last [`HEADS_KEPT_WINDOWS`]. Those are the headers
    /// of every summary its log holds of the window: a summary comes into memory when it is taken
    /// and when the log is read at a start, and leaves it only in [`Self::prune`].
    fn has_heads(&self, window: u64) -> bool {
        let kept = !self.cfg.bugs.has(Bug::NoKept)
            && window.saturating_add(HEADS_KEPT_WINDOWS) >= self.next;
        self.holds(window) || kept
    }

    /// The signed header the node has of a member for a window: of the summary in memory, or the
    /// one kept when the window left it.
    fn head_of(&self, window: u64, member: usize) -> Option<SignedHeader> {
        let held = self.summaries.get(&(window, member)).map(signed_header);
        held.or_else(|| self.log_asks.kept.get(&(window, member)).copied())
    }

    /// The signed headers kept of a window that left memory, of a member that is void in it too:
    /// its proof is in the log, and a peer that holds another header of it makes the proof itself.
    fn kept_heads(&self, window: u64) -> Vec<(usize, SignedHeader)> {
        (0..self.cfg.members)
            .filter(|m| self.may_give(*m, window))
            .filter_map(|m| self.head_of(window, m).map(|head| (m, head)))
            .collect()
    }

    /// The tick until which the node does not read its log for `peer` (`deep_backoff`, which the
    /// peer's own wait is part of), while that is so.
    pub(super) fn log_shut(&self, peer: usize) -> Option<u64> {
        let until = self.deep_backoff.get(&peer).map(|(_, until)| *until);
        until.filter(|until| *until > self.ticks)
    }

    /// Whether the node can compare the headers of `windows` with `peer` now: it holds them all,
    /// or it does not read its log for that peer and has kept the headers of them all.
    fn heads_ready(&self, peer: usize, windows: &[u64]) -> bool {
        windows.iter().all(|w| self.holds(*w))
            || self.log_shut(peer).is_some() && windows.iter().all(|w| self.has_heads(*w))
    }

    /// The checkpoint of a peer shows a record that differs from the node's own in `window` while
    /// the members of every window are the same: a difference to search for.
    pub(super) fn note_mismatch(&mut self, peer: usize, window: u64) {
        let ticks = self.ticks;
        let entry = self.mismatch.entry(peer).or_insert((window, ticks));
        entry.0 = entry.0.max(window);
    }

    /// Whether the claim a peer holds for `window` has the node's members and another record. Asked
    /// of a window in memory only: a claim of an older one is not renewed by a revision, the
    /// node's or the peer's, so the two that stay until the next [`Self::prune`] may both be of
    /// records that are gone, and an honest peer would be blamed for them. A difference that is
    /// still there shows in every window after it, and so in a claim of one in memory.
    fn still_apart(&self, peer: usize, window: u64) -> bool {
        if window < self.normal_horizon() {
            return false;
        }
        let own = self
            .own
            .get(&(LaneKind::Compare, window))
            .filter(|o| !o.diverged);
        let claim = self.direct.get(&(peer, LaneKind::Compare, window));
        match (own, claim) {
            (Some(o), Some(c)) => {
                c.cover.relation(&o.cover) == Relation::Equal && !self.same_inputs(&c.body, &o.body)
            }
            _ => false,
        }
    }

    /// The claim of a peer shows no difference at `window`: its record is the node's through it,
    /// so no difference is left in this window or before it.
    pub(super) fn clear_mismatch(&mut self, peer: usize, window: u64) {
        if self
            .mismatch
            .get(&peer)
            .is_some_and(|(newest, _)| *newest <= window)
        {
            self.mismatch.remove(&peer);
        }
    }

    /// The part of a tick that belongs to the search: time it out, ask again what is not answered
    /// yet, or begin one.
    pub(super) fn search_tick(&mut self) {
        let ticks = self.ticks;
        let now = ticks;
        self.search_wait
            .retain(|_, (_, until)| now < until.saturating_add(DEEP_BACKOFF_MAX));
        for budget in &mut self.answer_budget {
            *budget = (*budget + ANSWER_REFILL_BYTES).min(ANSWER_BURST_BYTES);
        }
        if let Some(search) = self.search.clone() {
            let patience = if matches!(search.step, Step::Heads { .. }) {
                SEARCH_TIMEOUT_TICKS
            } else {
                SEARCH_STEP_TICKS
            };
            if ticks.saturating_sub(search.moved) >= patience {
                if matches!(search.step, Step::Heads { .. })
                    && self.heard_within(search.peer, patience)
                {
                    self.end_search(search.peer, false, None);
                } else {
                    // The peer went quiet (it is down or cut off), or a question about the record
                    // and its answer were lost each time it was asked, which a link that drops
                    // half of what it carries does to an honest peer: nothing is held against
                    // it, and the node asks again for the next claim that shows the difference.
                    // A peer that never answers costs `SEARCH_STEP_TICKS` a time, and the others
                    // are searched with before it is again (`search_begin`). Headers are asked
                    // for long enough that a link is not the reason.
                    self.search = None;
                    self.mismatch.remove(&search.peer);
                }
                return;
            }
            if let Some(until) = self.search_closed(&search) {
                if !self.search_first_ready() {
                    self.search_put_off(&search, until);
                }
                return;
            }
            if search.revisions != self.revisions && !matches!(search.step, Step::Heads { .. }) {
                // The record the questions were about changed under them: begin again.
                self.search = None;
                self.mismatch.remove(&search.peer);
                return;
            }
            if let Step::Settle { until, first } = search.step {
                if ticks >= until {
                    if self.proofs_made > search.proofs {
                        self.end_search(search.peer, true, None);
                    } else {
                        self.search_inconclusive(search.peer, Some(first));
                    }
                }
                return;
            }
            // A question not answered is asked again every `SEARCH_RESEND_TICKS`.
            if ticks.saturating_sub(search.moved) % SEARCH_RESEND_TICKS == 0 {
                if search.asked.is_empty() && !self.still_apart(search.peer, search.window) {
                    // About to begin again, and what came meanwhile settled the difference.
                    self.search = None;
                    self.mismatch.remove(&search.peer);
                    return;
                }
                self.search_send();
            }
            return;
        }
        self.search_begin();
    }

    /// The tick before which the headers a search is to ask for cannot be compared: they are older
    /// than memory, the node holds them no more and has not kept them, and it reads its log for
    /// that peer only then (`log_shut`).
    fn search_closed(&self, search: &Search) -> Option<u64> {
        let Step::Heads { found, at } = &search.step else {
            return None;
        };
        let batch = self.search_batch(search.peer, found, *at);
        let shut = self.log_shut(search.peer);
        shut.filter(|_| !self.heads_ready(search.peer, &batch))
    }

    /// The same of the headers of `found` from `at` on for an audit with `peer`, which compares
    /// only what it holds.
    pub(super) fn heads_closed(&self, peer: usize, found: &[u64], at: usize) -> Option<u64> {
        let held = self.heads_batch(found, at).iter().all(|w| self.holds(*w));
        self.log_shut(peer).filter(|_| !held)
    }

    /// With the log shut for the peer and the next headers in it only: puts the windows whose
    /// headers the node can compare now, those in memory and those it kept, before the others,
    /// and asks about them. A window in memory that waited behind an older one left memory too,
    /// and then the next. False if there is none.
    fn search_first_ready(&mut self) -> bool {
        let Some(mut search) = self.search.take() else {
            return false;
        };
        let mut ready = false;
        if let Step::Heads { found, at } = &mut search.step {
            let rest = found.split_off((*at).min(found.len()));
            let (now, later): (Vec<u64>, Vec<u64>) =
                rest.into_iter().partition(|w| self.has_heads(*w));
            ready = !now.is_empty();
            found.extend(now);
            found.extend(later);
        }
        if ready {
            search.asked.clear();
        }
        self.search = Some(search);
        if ready {
            self.search_send();
        }
        ready
    }

    /// One of the two does not read its log for the other before `until`: the search is put off to
    /// then, nothing is said of the peer, and others may be searched with. The search cost what it
    /// asked, so the wait is one of [`SEARCH_WAIT_TICKS`] at least, and counts as that of a search
    /// that found nothing, or a peer could answer and put off for as long as it liked: its own
    /// answers showed other reports in the windows found. Only a revision of one of those windows
    /// says the answers may be out of date; one of any other window, which live traffic makes all the
    /// time, says nothing of them. A search that made a proof with the windows it could compare
    /// before it came to these found something: it ends so, and the next one is for what is left.
    fn search_put_off(&mut self, search: &Search, until: u64) {
        if self.proofs_made > search.proofs {
            self.end_search(search.peer, true, None);
            return;
        }
        self.search = None;
        self.mismatch.remove(&search.peer);
        let level = self
            .search_wait
            .get(&search.peer)
            .map_or(0, |(wait, _)| *wait);
        let level = if !search.revised {
            level
                .saturating_mul(2)
                .clamp(SEARCH_WAIT_TICKS, DEEP_BACKOFF_MAX)
        } else {
            level
        };
        let wait = level.max(SEARCH_WAIT_TICKS);
        let until = until.max(self.ticks.saturating_add(wait));
        self.search_wait.insert(search.peer, (level, until));
    }

    /// A revision changed the members of `changed`: notes it if the search asks for the headers of
    /// one of them (`search_put_off`).
    pub(super) fn search_revised(&mut self, mut changed: impl Iterator<Item = u64>) {
        if let Some(search) = self.search.as_mut() {
            if let Step::Heads { found, .. } = &search.step {
                search.revised |= changed.any(|w| found.contains(&w));
            }
        }
    }

    /// Whether the peer sent anything in the last `ticks` ticks.
    pub(super) fn heard_within(&self, peer: usize, ticks: u64) -> bool {
        self.ticks
            .saturating_sub(self.last_heard.get(peer).copied().unwrap_or(0))
            <= ticks
    }

    /// Whether the node holds a proof against a member for a window in memory that it adopted and
    /// has not gone back over. Its record there holds reports it knows to be void, so a search with
    /// that record finds its own proof again, makes none, and would blame an honest peer. The
    /// revision follows in the same tick unless late frames hold the lane's step (`step_held`); a
    /// window older than memory is in `owed` until the node has read its log for it.
    fn proof_waits(&self) -> bool {
        let waits = |w: &u64| self.void_mask(*w) & !self.have(*w).void != 0;
        self.stale.range(..self.next).any(waits)
    }

    fn search_settled(&self) -> bool {
        self.owed.is_empty()
            && !self.proof_waits()
            && !self.audit_goes_on()
            && !self.deep_reading
            && self.ticks >= self.replay_ready
            && self.replay.is_none()
            && !self.halted()
    }

    /// Begins a search if the node is settled (no revision is on its way, and no proof waits for
    /// one), with the peer it
    /// searched with longest ago of those whose records differ from its own and that are not
    /// waiting, so that peers that never answer keep the node from an honest one for at most
    /// one search each.
    fn search_begin(&mut self) {
        if !self.search_settled() {
            return;
        }
        let ticks = self.ticks;
        // What a claim showed may have been settled since: only a difference that is still there.
        let gone: Vec<usize> = self
            .mismatch
            .iter()
            .filter(|(peer, (window, _))| !self.still_apart(**peer, *window))
            .map(|(peer, _)| *peer)
            .collect();
        for peer in gone {
            self.mismatch.remove(&peer);
        }
        let candidate = self
            .mismatch
            .iter()
            .filter(|(peer, (window, since))| {
                ticks.saturating_sub(*since) >= SEARCH_AFTER_TICKS
                    && self.heard_within(**peer, SEARCH_STEP_TICKS)
                    && *window < self.next
                    && !self.audit_covers(**peer)
                    && self
                        .search_wait
                        .get(peer)
                        .is_none_or(|(_, until)| ticks >= *until)
            })
            .map(|(peer, (window, _))| (*peer, *window))
            .min_by_key(|(peer, _)| (self.searched.get(*peer).copied().unwrap_or(0), *peer));
        let Some((peer, high)) = candidate else {
            return;
        };
        if let Some(at) = self.searched.get_mut(peer) {
            *at = ticks;
        }
        // An audit that waits for its peer stands still until the search is over (`audit_tick`).
        self.search = Some(Search {
            peer,
            moved: ticks,
            revisions: self.revisions,
            proofs: self.proofs_made,
            window: high,
            tries: 0,
            step: Step::Narrow {
                low: self.cfg.first_window,
                high,
            },
            asked: Vec::new(),
            revised: false,
        });
        self.search_send();
    }

    /// The windows to ask for next in a narrowing between `low` (agreeing before it) and `high`
    /// (said to differ, and asked too): all of them if there are few, otherwise spread evenly,
    /// the last of them `high`.
    fn narrow_windows(low: u64, high: u64) -> Vec<u64> {
        let span = high.saturating_sub(low).saturating_add(1);
        if span <= PROBE_WINDOWS as u64 {
            return (low..=high).collect();
        }
        let parts = PROBE_WINDOWS as u64;
        (1..=parts)
            .map(|k| {
                low.saturating_add(k.saturating_mul(span) / parts)
                    .saturating_sub(1)
            })
            .collect()
    }

    /// The windows of the next ask for headers: those from `at` on that are in one block of the
    /// log, [`PROBE_WINDOWS`] at most. Each of the two nodes needs all of them in memory at once,
    /// and what a session holds is a few blocks: windows spread over more would never be.
    pub(super) fn heads_batch(&self, found: &[u64], at: usize) -> Vec<u64> {
        let rest = found.get(at..).unwrap_or(&[]);
        let block = rest.first().map(|w| self.block_of(*w));
        rest.iter()
            .take(PROBE_WINDOWS)
            .take_while(|w| Some(self.block_of(**w)) == block)
            .copied()
            .collect()
    }

    /// The windows of the next ask of a search with `peer`: `heads_batch`, and with the log shut for
    /// the peer only as far as they are alike in whether the node has their headers without it, so
    /// that those it can compare do not wait for those it cannot.
    fn search_batch(&self, peer: usize, found: &[u64], at: usize) -> Vec<u64> {
        let mut batch = self.heads_batch(found, at);
        if self.log_shut(peer).is_some() {
            let has = batch.first().is_some_and(|w| self.has_heads(*w));
            let alike = batch.iter().take_while(|w| self.has_heads(**w) == has);
            let alike = alike.count();
            batch.truncate(alike);
        }
        batch
    }

    /// Asks the peer the question the search is at.
    fn search_send(&mut self) {
        let Some(mut search) = self.search.take() else {
            return;
        };
        let peer = search.peer;
        let message = match search.step.clone() {
            Step::Narrow { low, high } => {
                search.asked = Self::narrow_windows(low, high);
                Some(Message::Probe {
                    windows: search.asked.clone(),
                })
            }
            Step::Scan { next, .. } => {
                let end = self.next.saturating_sub(1);
                search.asked = (next..=end).take(PROBE_WINDOWS).collect();
                Some(Message::Probe {
                    windows: search.asked.clone(),
                })
            }
            Step::Heads { found, at } => {
                search.asked = self.search_batch(peer, &found, at);
                let ready = self.heads_ready(peer, &search.asked);
                // The headers of a window older than memory are in the log: the node waits for
                // its own read, which `deep_step` makes because the search wants it.
                ready.then(|| Message::HeadsAsk {
                    windows: search.asked.clone(),
                })
            }
            Step::Settle { .. } => None,
        };
        self.search = Some(search);
        if let Some(message) = message {
            self.send(peer, message);
        }
    }

    /// The first window in which the records differ is found: the Narrow step is over.
    fn search_found(&mut self, first: u64) {
        let Some(peer) = self.search.as_ref().map(|s| s.peer) else {
            return;
        };
        if self.cfg.bugs.has(Bug::NoOldSearch) && first < self.normal_horizon() {
            // The planted bug: a difference older than memory is not searched for.
            self.end_search(peer, false, None);
            return;
        }
        let ticks = self.ticks;
        if let Some(search) = self.search.as_mut() {
            search.moved = ticks;
            search.step = Step::Scan {
                from: first,
                next: first,
                found: Vec::new(),
            };
        }
        self.search_send();
    }

    /// Ends the search with `peer`: a peer whose search found nothing waits (and, when its
    /// records differ with the same headers, the node says so), one that found a proof is
    /// forgiven.
    fn end_search(&mut self, peer: usize, found: bool, record: Option<u64>) {
        self.search = None;
        self.mismatch.remove(&peer);
        if found {
            self.search_wait.remove(&peer);
            return;
        }
        if let Some(window) = record {
            self.out
                .push(Action::Publish(Notice::Record { peer, window }));
        }
        let wait = self
            .search_wait
            .get(&peer)
            .map_or(0, |(wait, _)| wait.saturating_mul(2))
            .clamp(SEARCH_WAIT_TICKS, DEEP_BACKOFF_MAX);
        self.search_wait
            .insert(peer, (wait, self.ticks.saturating_add(wait)));
    }

    /// A search whose answers found no proof and did not fit the claim of the peer: its record
    /// may have moved between two questions (it revises too), so the search begins again, twice
    /// at most, and then ends as one that found nothing (`end_unproven`).
    fn search_inconclusive(&mut self, peer: usize, record: Option<u64>) {
        let ticks = self.ticks;
        let revisions = self.revisions;
        let first = self.cfg.first_window;
        let newest = self.mismatch.get(&peer).map(|(w, _)| *w);
        // The verdict on headers comes `SETTLE_TICKS` after them: what was on its way has come.
        let waited = self
            .search
            .as_ref()
            .is_some_and(|s| matches!(s.step, Step::Settle { .. }));
        let again = match self.search.as_mut() {
            Some(search) if search.tries < 2 => {
                search.tries += 1;
                search.moved = ticks;
                search.revisions = revisions;
                search.window = newest.unwrap_or(search.window);
                search.asked.clear();
                search.revised = false;
                search.step = Step::Narrow {
                    low: first,
                    high: search.window,
                };
                true
            }
            _ => false,
        };
        // Without that wait it is asked again by `search_tick`, `SEARCH_RESEND_TICKS` on: a peer that
        // has just found the proof itself has another record at once, and its proof and its
        // claim come after the sync of its disk. Asked again at once, it would give the same
        // answer three times in the milliseconds before them, and be blamed. A peer that
        // misleads the node holds its search for three of either wait at most.
        if again && waited {
            self.search_send();
        }
        if !again {
            self.end_unproven(peer, false, record);
        }
    }

    /// Ends a search that made no proof of its own: if the claim of the peer no longer shows a
    /// difference (something else settled it meanwhile, a revision or the exchange of summaries)
    /// it is not held against the peer; if it still does, its record is not what its summaries
    /// make, and the peer waits and `record` is said. Both the claim the search was for and the
    /// newest one must show it: the first may be of a record the peer no longer has, and a newer
    /// one may differ for a later window, which the questions of this search were not about.
    fn end_unproven(&mut self, peer: usize, found: bool, record: Option<u64>) {
        let window = self.search.as_ref().map_or(0, |s| s.window);
        let from = (peer, LaneKind::Compare, self.normal_horizon());
        let newest = self
            .direct
            .range(from..(peer, LaneKind::Compare, self.next))
            .next_back()
            .map(|((_, _, window), _)| *window);
        let settled = found
            || !self.still_apart(peer, window)
            || !newest.is_some_and(|window| self.still_apart(peer, window));
        self.end_search(peer, settled, if settled { None } else { record });
    }

    /// Takes `cost` bytes of what a peer may make the node answer. False if it is not there.
    pub(super) fn answer_fits(&mut self, peer: usize, cost: usize) -> bool {
        match self.answer_budget.get_mut(peer) {
            Some(left) if *left >= cost => {
                *left -= cost;
                true
            }
            _ => false,
        }
    }

    /// A peer asks what the node's record holds at some windows.
    pub(super) fn on_probe(&mut self, from: usize, windows: &[u64]) {
        let entries: Vec<(u64, Point)> = windows
            .iter()
            .take(PROBE_WINDOWS)
            .filter_map(|w| self.point_at(*w).map(|p| (*w, p)))
            .collect();
        if self.answer_fits(from, entries.len() * POINT_BYTES) {
            self.send(from, Message::Points { entries });
        }
    }

    /// The peer of the search answers a probe.
    pub(super) fn on_points(&mut self, from: usize, entries: &[(u64, Point)]) {
        if self.search.is_none() && self.audit_points(from, entries) {
            return;
        }
        let Some(mut search) = self.search.take() else {
            return;
        };
        if search.peer != from || search.asked.is_empty() {
            self.search = Some(search);
            return;
        }
        // An answer is for the windows asked, in order, or for the first of them (a peer that has
        // not adopted the rest). Anything else is not taken: it is the answer to a question
        // asked again (a copy that came late, after the node went on to the next one) or
        // nonsense, and a peer that gives only that runs out the step's time like one that
        // gives nothing. An honest peer is not blamed for a copy that was slow.
        let shaped = entries.len() <= search.asked.len()
            && entries.iter().zip(&search.asked).all(|((w, _), a)| w == a)
            && entries.len() <= PROBE_WINDOWS;
        if !shaped {
            self.search = Some(search);
            return;
        }
        let asked = std::mem::take(&mut search.asked);
        search.moved = self.ticks;
        match search.step.clone() {
            Step::Narrow { low, high } => {
                if entries.len() != asked.len() {
                    // A peer that has not adopted all of them is not one to narrow with yet.
                    search.asked = asked;
                    self.search = Some(search);
                    return;
                }
                let differs: Vec<bool> = entries
                    .iter()
                    .map(|(w, theirs)| {
                        self.point_at(*w)
                            .is_none_or(|mine| mine.size != theirs.size || mine.root != theirs.root)
                    })
                    .collect();
                let first = differs.iter().position(|d| *d);
                // Records only diverge: once two differ, they differ in every window after.
                let tail_ok = first.is_none_or(|i| differs.iter().skip(i).all(|d| *d));
                if !tail_ok {
                    self.end_search(from, false, None);
                    return;
                }
                let Some(i) = first else {
                    // Not even the window the peer's claim differs in differs in its answer: its
                    // claim is not what its record holds.
                    self.search = Some(search);
                    self.search_inconclusive(from, Some(high));
                    return;
                };
                let low = i
                    .checked_sub(1)
                    .and_then(|j| asked.get(j))
                    .map_or(low, |w| w + 1);
                let high = asked.get(i).copied().unwrap_or(high);
                if low >= high {
                    // Every window before `high` agrees and `high` differs: the first.
                    self.search = Some(search);
                    self.search_found(high);
                    return;
                }
                search.step = Step::Narrow { low, high };
                self.search = Some(search);
                self.search_send();
            }
            Step::Scan {
                from: start,
                next,
                mut found,
            } => {
                for (w, theirs) in entries {
                    if self
                        .point_at(*w)
                        .is_none_or(|mine| mine.inputs != theirs.inputs)
                    {
                        found.push(*w);
                    }
                }
                let reached = asked.get(entries.len().saturating_sub(1)).copied();
                let more = reached.map(|w| w + 1);
                let done = entries.len() < asked.len()
                    || more.is_none_or(|n| {
                        n >= self.next
                            || n.saturating_sub(start) >= SEARCH_SCAN_WINDOWS
                            || found.len() >= SEARCH_HEADS_WINDOWS
                    });
                if done {
                    found.truncate(SEARCH_HEADS_WINDOWS);
                    if found.first() != Some(&start) {
                        // The inputs of the first window that differs are the same: the records
                        // differ and what they are made of does not.
                        self.search = Some(search);
                        self.search_inconclusive(from, Some(start));
                        return;
                    }
                    search.step = Step::Heads { found, at: 0 };
                } else {
                    search.step = Step::Scan {
                        from: start,
                        next: more.unwrap_or(next),
                        found,
                    };
                }
                self.search = Some(search);
                self.search_send();
            }
            _ => self.search = Some(search),
        }
    }

    /// A peer asks the headers the node holds of some windows.
    pub(super) fn on_heads_ask(&mut self, from: usize, windows: &[u64]) {
        let windows: Vec<u64> = windows
            .iter()
            .take(PROBE_WINDOWS)
            .copied()
            .filter(|w| *w >= self.cfg.first_window && *w < self.next)
            .collect();
        // A peer the node does not read its log for is given the headers kept of the windows that
        // left memory: they need no read, and a difference in them is a proof for both.
        let kept = self.log_shut(from).is_some() && windows.iter().all(|w| self.has_heads(*w));
        if !kept && windows.iter().any(|w| !self.holds(*w)) {
            // The headers of a window older than memory are in the log: the node reads it, once,
            // as for any question about a window older than memory, and the peer asks again.
            let missing: Vec<u64> = windows
                .iter()
                .copied()
                .filter(|w| !self.holds(*w))
                .collect();
            self.log_asks.want(from, missing);
            return;
        }
        let mut entries: Vec<(usize, SignedHeader)> = Vec::new();
        let mut voids: Vec<(usize, u64, Proof<E::Item>)> = Vec::new();
        for window in windows {
            if !self.holds(window) {
                entries.extend(self.kept_heads(window));
                continue;
            }
            for ((_, member), signed) in self.summaries.range((window, 0)..=(window, usize::MAX)) {
                if !self.may_give(*member, window) {
                    continue;
                }
                match self.voids.get(&(window, *member)) {
                    Some(proof) => voids.push((*member, window, proof.clone())),
                    None => entries.push((*member, signed_header(signed))),
                }
            }
        }
        if !self.answer_fits(from, entries.len() * HEADER_ENTRY_BYTES) {
            return;
        }
        for (member, window, proof) in voids {
            self.send(
                from,
                Message::Void {
                    member,
                    window,
                    proof,
                },
            );
        }
        self.send(from, Message::Heads { entries });
    }

    /// Takes the headers a peer gave for the `asked` windows: two different headers of one member
    /// for one window, with the member's tag on both, are the proof that it signed two summaries.
    pub(super) fn heads_proofs(&mut self, entries: &[(usize, SignedHeader)], asked: &[u64]) {
        for (member, signed) in entries.iter().take(PROBE_WINDOWS * MAX_MEMBERS) {
            let window = signed.header.window;
            if *member >= self.cfg.members
                || !asked.contains(&window)
                || !self
                    .auth
                    .verify(*member, &header_bytes(&signed.header), &signed.tag)
            {
                continue;
            }
            let Some(mine) = self.head_of(window, *member) else {
                continue;
            };
            if mine.header != signed.header && !self.cfg.bugs.has(Bug::FirstSummaryWins) {
                self.make_void(
                    *member,
                    window,
                    Proof::Two {
                        a: mine,
                        b: *signed,
                    },
                );
            }
        }
    }

    /// The peer of the search answers the ask for headers: two different headers of one member
    /// for one window are the proof that it signed two summaries.
    pub(super) fn on_heads(&mut self, from: usize, entries: &[(usize, SignedHeader)]) {
        if self.search.is_none() && self.audit_heads(from, entries) {
            return;
        }
        let Some(mut search) = self.search.take() else {
            return;
        };
        let Step::Heads { found, at } = search.step.clone() else {
            self.search = Some(search);
            return;
        };
        // An answer about other windows is to a question before this one, asked twice.
        let stray = entries
            .iter()
            .any(|(_, signed)| !search.asked.contains(&signed.header.window));
        if search.peer != from || search.asked.is_empty() || stray {
            self.search = Some(search);
            return;
        }
        let asked = std::mem::take(&mut search.asked);
        if !self.heads_ready(from, &asked) {
            // The node's own headers are not in memory: it reads its log first (`search_wants_log`).
            search.asked = asked;
            self.search = Some(search);
            return;
        }
        search.moved = self.ticks;
        self.heads_proofs(entries, &asked);
        let at = at + asked.len();
        if at < found.len() {
            search.step = Step::Heads { found, at };
        } else {
            let first = found.first().copied().unwrap_or(0);
            search.step = Step::Settle {
                until: self.ticks + SETTLE_TICKS,
                first,
            };
        }
        self.search = Some(search);
        self.search_send();
    }
}
