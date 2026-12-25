//! Going back further than memory holds (shell): from the node's own log, by blocks.
//!
//! Snapshots, summaries and reports are kept in memory for the last [`super::KEEP_WINDOWS`]
//! windows. After a partition longer than that, both sides hold different sets for windows older
//! than that, and a checkpoint of today covers all of them (it is a function of every window
//! before it), so nobody compares until the old windows are the same too. The node then reads the
//! blocks of its log (`Action::ReadLog`, one read for each byte range of a block that its index
//! gives, `super::index`) that hold the windows asked about: those the claims of its peers show it
//! lacks members of, those peers ask about, those a search needs and those a proof made void. It
//! holds at most [`super::SESSION_BLOCKS`] blocks at once, those wanted most first, a block read
//! longest ago making room for one wanted once it has been held [`super::SESSION_STAY`] ticks (so
//! at most [`super::SESSION_READS`] blocks in a session), keeps what they hold in memory while it
//! holds them, for at most [`super::DEEP_TICKS`], asks its peers for the summaries and reports it lacks in them, and goes
//! back (`revise.rs`) to the snapshot before the first window that changes, in the same way as a
//! revision from memory. That replay reads the blocks it is about to adopt and drops those it has
//! passed (two at a time, [`super::REPLAY_BLOCKS`]), so what a node holds of its log at once is
//! at most `SESSION_BLOCKS + REPLAY_BLOCKS` blocks, whatever the length of the log. A node reads
//! at most once in [`super::DEEP_TICKS`] plus [`super::DEEP_COOLDOWN`] ticks, whoever asks.
//!
//! A member that waits (below) causes no read, but a session that another caused serves it too, from
//! the places the others leave: a block is read for it only when none is wanted for them and a
//! place is free, and gives way to the next one that is.
//!
//! A range that the disk does not give whole, or whose frames fail their check or do not read, is
//! a damaged disk, as at the start of a node: the node says so and goes quiet, and the next start
//! finds it again. Nothing is skipped in silence.
//!
//! A member whose checkpoints or questions made the node read for nothing waits twice as long as
//! it did before it can cause another read, from those 80 ticks up to
//! [`super::DEEP_BACKOFF_MAX`]. A read brought something when the node went back to a window older
//! than its memory in the time of the read, and replayed from a window as old whose reports
//! changed, which it does only for what the read brought; the members it was for are then
//! forgiven. A read that brought a member and no report (nothing to replay, or only for a window
//! in memory that changed in the same tick) forgives nobody, for a member could keep back its summaries and
//! give one a read; the first such wait of a member is counted and not waited out, because an
//! honest member's reads begin so too. A member that is honest and was cut off pays nothing,
//! because nothing is held against a member until a read it caused has come to nothing. A
//! member's wait is forgotten once [`super::DEEP_FORGET_TICKS`] ticks have passed since it ended, so
//! a member that is down for a stretch, and again half a day later, is waited for at the first speed
//! each time.
//!
//! A gap longer than the log is not bridged here: that node is rebuilt from a peer's snapshot,
//! as a node is today.

use super::audit::AUDIT_HOLD_TICKS;
use super::*;

/// The windows a node asks about in a tick for summaries that made it read its log.
const GIVEN_ASKS: usize = 2;

/// How often a node with its log shut tells a peer again that it does not read for it.
const WAIT_AGAIN_TICKS: u64 = 10;

/// How much later than its own a told end of a wait may be and leave the own end as it is: a tick on
/// the way, and one by which the ticks of two nodes lie apart. Each is told the end the other took from
/// it, so without this the two would put it off for one another for good.
const TOLD_SLACK_TICKS: u64 = 2;

/// What peers asked of the log.
#[derive(Default)]
// A7.2: cold struct, size guard waived: one per node
pub(super) struct LogAsks {
    /// The windows each peer asked about since the node last looked.
    wanted: BTreeMap<usize, BTreeSet<u64>>,
    /// The block on its way for a member that waits.
    spare: Option<u64>,
    /// The signed headers of the summaries of windows that left memory (`keep_heads`), by window
    /// and member: what a search compares when the log is not read for its peer.
    pub(super) kept: BTreeMap<(u64, usize), SignedHeader>,
    /// The members whose summary of a window came while the node did not hold the window and read
    /// its log for it: each is asked for its summary while the block is held (`ask_given`).
    given: BTreeMap<u64, u64>,
}

impl LogAsks {
    /// `from` asked about windows older than memory that the node does not hold.
    pub(super) fn want(&mut self, from: usize, windows: impl IntoIterator<Item = u64>) {
        self.wanted.entry(from).or_default().extend(windows);
    }

    /// The same for a window that a summary of `member` came for.
    pub(super) fn want_of(&mut self, from: usize, member: usize, window: u64) {
        self.want(from, [window]);
        *self.given.entry(window).or_insert(0) |= 1 << member;
    }
}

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

    /// The members whose claims want windows older than memory holds, one bit each. A window
    /// past the horizon that memory still holds (a late one, `data_floor`) is revised from
    /// memory: a member that wants only such a window has not asked for a read, and is not made
    /// to wait if the read brings nothing.
    pub(super) fn deep_askers(&self) -> u64 {
        let floor = self.data_floor();
        self.cover_wants_by()
            .iter()
            .enumerate()
            .filter(|(_, wants)| wants.keys().any(|w| *w < floor))
            .fold(0, |mask, (member, _)| mask | 1 << member)
    }

    /// Asks each member whose summary of an old window made the node read its log for that
    /// summary, while the block is held: the summary that came was not kept, and the node asks
    /// otherwise only for what a claim shows (`pull_summaries`), which a node whose lane is held
    /// does not make. A member that then gives nothing has made the node read for nothing.
    /// [`GIVEN_ASKS`] windows a tick, in turn and apart from the windows asked about for a claim,
    /// which a member that gives many such summaries would else hold back.
    fn ask_given(&mut self) {
        let me = self.cfg.id;
        let open = |(window, members): (&u64, &u64)| {
            let lacked = members & self.needed_mask(*window) & !self.held_mask(*window);
            let asks = lacked & !self.void_mask(*window) != 0
                && self.block_held(self.block_of(*window))
                && self.summaries.contains_key(&(*window, me));
            asks.then_some(*window)
        };
        let windows: Vec<u64> = self.log_asks.given.iter().filter_map(open).collect();
        for window in rotate(&windows, self.ticks, GIVEN_ASKS) {
            let members = self.log_asks.given.get(&window).copied().unwrap_or(0);
            self.ask_summaries_of(window, members);
        }
    }

    /// Reads the blocks of the log that are wanted, and drops them again when their time is up.
    pub(super) fn deep_step(&mut self) {
        self.repeat_waits();
        self.ask_given();
        self.owed_from = (!self.owed.is_empty()).then(|| self.owed_from.unwrap_or(self.ticks));
        if self.deep.is_some_and(|until| self.ticks >= until) {
            self.deep = None;
            self.session.clear();
            self.deep_ready = self.ticks.saturating_add(DEEP_COOLDOWN);
            self.settle_blame();
            // Windows a proof made void that the read did not get the node to go back over (the
            // reports of a window were not all held, say): they are tried again once, not for ever.
            // One whose proof the read brought is owed again as the block is let go (`prune`).
            if self.deep_gain > self.deep_gain_at_read.0 {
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
        if self.deep.is_some() {
            self.extend_session();
            return;
        }
        if self.deep_reading || self.ticks < self.deep_ready {
            return;
        }
        let (asked_by, waiting) = self.log_askers();
        // A proof against a member in a window older than memory asks for the read by itself: it
        // is the node's own, not a peer's, and it is paid for by the proof.
        let blocks = self.blocks_wanted(asked_by, true);
        let room = !blocks.is_empty() && (blocks.len() as u64) < SESSION_BLOCKS;
        self.tell_waits(waiting, room, &blocks);
        self.log_asks.wanted.clear();
        let given = std::mem::take(&mut self.log_asks.given);
        let read = |(w, _): &(u64, u64)| blocks.contains(&self.block_of(*w));
        self.log_asks.given = given.into_iter().filter(read).collect();
        if blocks.is_empty() {
            return;
        }
        self.log_asks.spare = None;
        self.deep_blame = asked_by;
        self.deep_gain_at_read = (self.deep_gain, self.deep_replays);
        self.deep_reading = true;
        self.session_wait = blocks.iter().copied().collect();
        for block in blocks {
            self.request_block(block);
        }
        self.session_ready();
    }

    /// The members whose claims, questions and search want the log read, one bit each: those that
    /// may cause a read, and those that wait out a wait of their own.
    fn log_askers(&mut self) -> (u64, u64) {
        // A member's wait is forgotten once `DEEP_FORGET_TICKS` ticks have passed since it ended:
        // a member that was down for a stretch and needs this node's old windows is not held to
        // the level of the outages before, for as long as the node runs.
        let now = self.ticks;
        self.deep_backoff
            .retain(|_, (_, until)| now < until.saturating_add(DEEP_FORGET_TICKS));
        let search = self.search_wants_log().map(|(peer, _)| peer);
        let asking = self
            .log_asks
            .wanted
            .keys()
            .copied()
            .chain(search)
            .fold(self.deep_askers(), |mask, p| mask | 1 << p);
        // Whoever made the node read its log for nothing waits longer each time before it can
        // cause another read.
        let waiting = self
            .deep_backoff
            .iter()
            .filter(|(p, (_, until))| asking >> **p & 1 == 1 && now < *until)
            .fold(0u64, |mask, (p, _)| mask | 1 << p);
        (asking & !waiting, waiting)
    }

    /// Tells each member of `waiting` that asked about a window when it can cause a read
    /// (`on_log_wait`), unless the window is served: its block is held or one of `blocks`, or the
    /// session has `room` for it.
    fn tell_waits(&mut self, waiting: u64, room: bool, blocks: &[u64]) {
        let told: Vec<(usize, u64)> = self
            .log_asks
            .wanted
            .iter()
            .filter(|(p, _)| !room && waiting >> **p & 1 == 1)
            .filter(|(_, windows)| {
                windows.iter().any(|w| {
                    let block = self.block_of(*w);
                    !blocks.contains(&block) && !self.block_held(block)
                })
            })
            .filter_map(|(p, _)| self.deep_backoff.get(p).map(|(_, until)| (*p, *until)))
            .collect();
        for (peer, until) in told {
            let ticks = until.saturating_sub(self.ticks);
            self.send(peer, Message::LogWait { ticks });
        }
    }

    /// While the log is shut, tells each peer whose wait runs how long it runs still, every
    /// `WAIT_AGAIN_TICKS`: the message said once may be lost, and the peer then reads alone. With the
    /// log open, or a read on its way, the peer may be served and is not told to stay away.
    fn repeat_waits(&mut self) {
        let now = self.ticks;
        if self.deep.is_some() || self.deep_reading || !now.is_multiple_of(WAIT_AGAIN_TICKS) {
            return;
        }
        let running = |(p, (wait, until)): (&usize, &(u64, u64))| {
            (*wait != 0 && *until > now).then(|| (*p, until - now))
        };
        let waits: Vec<(usize, u64)> = self.deep_backoff.iter().filter_map(running).collect();
        for (peer, ticks) in waits {
            self.send(peer, Message::LogWait { ticks });
        }
    }

    /// A peer does not read its log for this node for `ticks` more: this node does not read its
    /// own for that peer before then either. What two nodes lack of each other in windows older
    /// than memory is settled only while both hold them, for [`super::DEEP_TICKS`] after a read
    /// of each. A read of one with the log of the other shut brings nothing and doubles the wait of
    /// the one that made it, so two honest nodes whose reads once fell apart (a link that lost
    /// messages, a restart) would wait for one another in turn, for good. Told of each other's
    /// waits, both wait for the later of the two and read together, within `TOLD_SLACK_TICKS`. A
    /// peer can only put off the reads that would be made for it, by an hour at most.
    pub(super) fn on_log_wait(&mut self, from: usize, ticks: u64) {
        let until = self.ticks.saturating_add(ticks.min(DEEP_BACKOFF_MAX));
        let entry = self.deep_backoff.entry(from).or_insert((0, until));
        if until > entry.1.saturating_add(TOLD_SLACK_TICKS) {
            entry.1 = until;
        }
    }

    /// While a session holds blocks, one more block that is wanted is read into it: the session
    /// was paid for already, and its end does not move. With [`SESSION_BLOCKS`] held, the one read
    /// longest ago makes room, whichever way in time the new one lies, once it was held for long
    /// enough to be of use (`session_stay`). So a question, a search or a proof about any window
    /// is served while a session is open, and a session reads at most [`SESSION_READS`] blocks.
    /// One of a member that waits is served when no other wants a block and a place is free; its
    /// block counts as read longest ago, so the next one wanted takes its place at once.
    fn extend_session(&mut self) {
        if self.deep_reading || !self.session_wait.is_empty() || !self.loading.is_empty() {
            return;
        }
        let (asked_by, waiting) = self.log_askers();
        let room = (self.session.len() as u64) < SESSION_BLOCKS;
        let next = |of: u64, owed: bool| {
            let blocks = self.blocks_wanted(of, owed);
            blocks.into_iter().find(|b| !self.block_held(*b))
        };
        let first = next(asked_by, true);
        let spare = if first.is_none() && room {
            next(waiting, false)
        } else {
            None
        };
        self.tell_waits(waiting, room, &[]);
        self.log_asks.wanted.clear();
        let Some(block) = first.or(spare) else {
            return;
        };
        self.log_asks.spare = spare;
        if !room {
            let oldest = self
                .session
                .iter()
                .filter(|(b, since)| self.ticks.saturating_sub(**since) >= self.session_stay(**b))
                .min_by_key(|(b, since)| (**since, **b))
                .map(|(b, _)| *b);
            let Some(oldest) = oldest else {
                return;
            };
            self.session.remove(&oldest);
            self.prune();
        }
        self.session_wait.insert(block);
        self.request_block(block);
    }

    /// The ticks a session holds a block before it may let it go for another: two times the wait
    /// before a question is asked again, and for a block with a window that is late, as long as
    /// the node waits for the reports of a late member (`target_for`) and the ticks of the
    /// revision that follows.
    fn session_stay(&self, block: u64) -> u64 {
        let (from, to) = self.block_windows(block);
        if self.stale.range(from..to).next().is_some() {
            self.absent_ticks().saturating_add(SESSION_STAY / 2)
        } else {
            SESSION_STAY
        }
    }

    /// The blocks a session reads for the members in `asked_by`, those wanted most first: with
    /// `owed` of the windows a proof made void, then of those the node's own search with one of the
    /// members needs, of those their claims want and of those they asked about. At most as many as a
    /// session holds. A replay does not go back, so a window to adopt again that is behind one waits
    /// for the next, and is not read for; a question about it is answered from the log as it is.
    fn blocks_wanted(&self, asked_by: u64, owed: bool) -> Vec<u64> {
        let floor = self.normal_horizon();
        if self.cfg.bugs.has(Bug::WholeLogRead) && (asked_by != 0 || owed && !self.owed.is_empty())
        {
            // The planted bug: the whole log, a block after another.
            let last = self.block_of(floor.saturating_sub(1).max(self.cfg.first_window));
            return (0..=last).collect();
        }
        let behind = self.replay.as_ref().map_or(0, |rp| rp.at);
        let mut windows: Vec<u64> = Vec::new();
        // While an audit has blocks to ask, what it needs of the log comes first and the windows
        // owed wait: they are read for the one replay that follows. They wait as long as a replay does.
        let waited = |at: u64| self.ticks.saturating_sub(at) >= AUDIT_HOLD_TICKS;
        if owed && (!self.audit_holds() || self.owed_from.is_some_and(waited)) {
            windows.extend(self.owed.keys().filter(|w| **w >= behind));
        }
        let of = |p: usize| asked_by >> p & 1 == 1;
        if let Some((_, search)) = self.search_wants_log().filter(|(p, _)| of(*p)) {
            windows.extend(search);
        }
        let covers = self.cover_wants_by();
        let claims: BTreeSet<u64> = covers
            .iter()
            .enumerate()
            .filter(|(p, _)| of(*p))
            .flat_map(|(_, wants)| wants.keys().copied())
            .collect();
        windows.extend(claims.into_iter().filter(|w| *w >= behind));
        let asked = self.log_asks.wanted.iter().filter(|(p, _)| of(**p));
        windows.extend(asked.flat_map(|(_, w)| w).collect::<BTreeSet<_>>());
        let limit = usize::try_from(SESSION_BLOCKS).unwrap_or(usize::MAX);
        let mut blocks: Vec<u64> = Vec::new();
        for window in windows {
            if window < self.cfg.first_window
                || window >= floor.min(self.next)
                || self.holds(window)
            {
                continue;
            }
            let block = self.block_of(window);
            if !blocks.contains(&block) {
                blocks.push(block);
            }
            if blocks.len() >= limit {
                break;
            }
        }
        blocks
    }

    /// Asks for the ranges of a block that the index gives; the block is loaded when the last
    /// one has come. A block a session or a replay holds already is not read again.
    pub(super) fn request_block(&mut self, block: u64) {
        if self.loading.contains_key(&block) {
            return;
        }
        if self.block_held(block) || self.index.ranges(block).is_empty() {
            self.block_done(block);
            return;
        }
        self.load_block(block);
    }

    /// Asks for the ranges of a block, whether or not the node holds it.
    fn load_block(&mut self, block: u64) {
        let ranges: Vec<(u64, u64)> = self.index.ranges(block).to_vec();
        self.loading.insert(block, ranges.len());
        for (start, end) in ranges {
            self.reading.insert(start, (block, end - start));
            self.out.push(Action::ReadLog {
                offset: start,
                len: end - start,
            });
        }
    }

    /// A report of a window the node adopted is not in memory any more, or a bit of it flipped
    /// there: it is read from the log, which has every report the node adopted. A peer is asked for
    /// it too (`lacking`), but a report of the node's own that no peer took in is held by nobody else, and
    /// a replay that stood at its window stood there for good, with every revision after it
    /// (seed 29307895). A block is not read for this again for [`super::DEEP_COOLDOWN`] ticks.
    pub(super) fn read_lost(&mut self, window: u64) {
        let block = self.block_of(window);
        let again = self.lost_read.get(&block);
        if self.loading.contains_key(&block)
            || again.is_some_and(|at| self.ticks.saturating_sub(*at) < DEEP_COOLDOWN)
            || self.index.ranges(block).is_empty()
        {
            return;
        }
        let now = self.ticks;
        self.lost_read
            .retain(|_, at| now.saturating_sub(*at) < DEEP_COOLDOWN);
        self.lost_read.insert(block, now);
        self.load_block(block);
    }

    /// A frame of the log from `start` on was written for a window of `block`. A read of the block
    /// that is on its way was asked for before it, and brings the set the window had at most: the
    /// frame is read with it. A node that kept the older set took the next change of the window for
    /// no change to its record, and its record differed from every other's for good.
    pub(super) fn read_too(&mut self, block: u64, start: u64) {
        let Some(left) = self.loading.get_mut(&block) else {
            return;
        };
        *left += 1;
        let len = self.log_len.saturating_sub(start);
        self.reading.insert(start, (block, len));
        self.out.push(Action::ReadLog { offset: start, len });
    }

    /// A block is in memory: a session or a replay holds it, and the windows of it that lack
    /// what the node holds of their members are late.
    fn block_done(&mut self, block: u64) {
        if self.session_wait.remove(&block) {
            let spare = self.log_asks.spare == Some(block);
            self.session
                .insert(block, if spare { 0 } else { self.ticks });
        }
        if self.replay_wait.remove(&block) {
            self.replay_blocks.insert(block);
        }
        if !self.block_held(block) {
            // Read for a replay that began again elsewhere meanwhile.
            self.prune();
            return;
        }
        let (from, to) = self.block_windows(block);
        for window in from..to.min(self.next) {
            let have = self.have(window);
            if self.held_mask(window) & !have.present != 0
                || self.void_mask(window) & !have.void != 0
            {
                self.stale.insert(window);
                self.stale_since.entry(window).or_insert(self.ticks);
            }
        }
    }

    /// The session's blocks are all in: the node holds them for [`DEEP_TICKS`].
    fn session_ready(&mut self) {
        if !self.deep_reading || !self.session_wait.is_empty() {
            return;
        }
        self.deep_reading = false;
        self.deep = Some(self.ticks.saturating_add(DEEP_TICKS));
        self.deep_sessions += 1;
        let from = self
            .session
            .keys()
            .next()
            .map_or(self.cfg.first_window, |b| self.block_windows(*b).0);
        self.out.push(Action::Publish(Notice::Deep {
            from,
            asked_by: self.deep_blame,
        }));
    }

    /// At the end of a read: if the node went back to a window older than memory meanwhile and
    /// replayed from there (which only what the read brought makes it do), the members it was for
    /// are forgiven; otherwise each waits twice as long as it did before it can cause a read
    /// again. If it went back and had nothing to replay, a member that had no wait yet is given
    /// the first one and does not wait it out.
    fn settle_blame(&mut self) {
        let (gained, replayed) = self.deep_gain_at_read;
        for p in 0..self.cfg.members {
            if self.deep_blame >> p & 1 == 0 {
                continue;
            }
            let (wait, told) = self.deep_backoff.get(&p).copied().unwrap_or((0, 0));
            if self.deep_replays > replayed {
                self.deep_backoff.remove(&p);
            } else if self.deep_gain > gained && wait == 0 {
                let until = told.max(self.ticks);
                let level = DEEP_TICKS + DEEP_COOLDOWN;
                self.deep_backoff.insert(p, (level, until));
            } else {
                let wait = wait
                    .saturating_mul(2)
                    .clamp(DEEP_TICKS + DEEP_COOLDOWN, DEEP_BACKOFF_MAX);
                let until = self.ticks.saturating_add(wait).max(told);
                self.deep_backoff.insert(p, (wait, until));
                let ticks = until - self.ticks;
                self.send(p, Message::LogWait { ticks });
            }
        }
        self.deep_blame = 0;
    }

    /// A range of the log came: its frames are what the node holds of the windows of its block.
    /// A range that is not whole, or whose frames do not read, is a damaged disk.
    pub(super) fn on_log_read(&mut self, offset: u64, bytes: &[u8]) {
        if self.audit.reading_offset(offset) {
            self.on_claim_range(offset, bytes);
            return;
        }
        if self.on_refill_read(offset, bytes) {
            return;
        }
        let Some((block, len)) = self.reading.remove(&offset) else {
            return;
        };
        let (log_frames, used, tail) = frames(bytes);
        let whole = u64::try_from(bytes.len()).is_ok_and(|n| n == len)
            && tail == Tail::Clean
            && used == bytes.len();
        if !whole || !self.take_frames(offset, &log_frames) {
            self.reading.clear();
            self.loading.clear();
            self.deep_reading = false;
            self.set_phase(Phase::Damaged);
            return;
        }
        let left = self
            .loading
            .get(&block)
            .copied()
            .unwrap_or(1)
            .saturating_sub(1);
        if left > 0 {
            self.loading.insert(block, left);
            return;
        }
        self.loading.remove(&block);
        self.block_done(block);
        self.session_ready();
    }

    /// Keeps the frames of a range: what they hold of summaries, proofs and sets. False if one
    /// does not read.
    fn take_frames(&mut self, offset: u64, log_frames: &[&[u8]]) -> bool {
        let mut sets: BTreeMap<u64, (u64, BTreeSet<Hash>)> = BTreeMap::new();
        let mut at = offset;
        for payload in log_frames {
            let pos = at;
            at += (payload.len() + store::FRAME_OVERHEAD) as u64;
            let mut r = Reader::new(payload);
            match r.u8() {
                Some(TAG_SUMMARY) => {
                    let (Some(summary), Some(tag)) = (get_summary(&mut r), get_tag(&mut r)) else {
                        return false;
                    };
                    self.summaries
                        .entry((summary.window, self.cfg.id))
                        .or_insert(Signed { summary, tag });
                }
                Some(TAG_PEER_SUMMARY) => {
                    let read = (|| {
                        let member = usize::from(r.u8()?);
                        Some((member, get_signed(&mut r)?))
                    })();
                    let Some((member, signed)) = read else {
                        return false;
                    };
                    self.summaries
                        .entry((signed.summary.window, member))
                        .or_insert(signed);
                }
                Some(TAG_VOID) => {
                    let Some((member, window, proof)) = get_proof::<E>(&mut r) else {
                        return false;
                    };
                    if self.proof_holds(member, window, &proof) {
                        self.voids.entry((window, member)).or_insert(proof);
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
                    let Some((window, set)) = read else {
                        return false;
                    };
                    sets.insert(window, (pos, set.iter().map(E::leaf).collect()));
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
                _ => return false,
            }
        }
        // The last frame of the log for a window is its set, whichever range comes first. A window
        // the node holds in memory has its set already, the one of its newest frame.
        for (window, (pos, leaves)) in sets {
            if self.unions.contains_key(&window) && !self.union_at.contains_key(&window) {
                continue;
            }
            if self.union_at.get(&window).is_none_or(|old| pos >= *old) {
                self.union_at.insert(window, pos);
                self.unions.insert(window, leaves);
            }
        }
        true
    }
}
