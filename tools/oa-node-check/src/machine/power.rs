//! A node on battery runs standalone (shell, row w5-13 part 2, OA-NOD-048 to OA-NOD-060,
//! `docs/design/POWER_SHED.md`): the comparison lane and the link to the peers are non-safety work
//! and are shed first, and the live lane, the controller's picture, is not touched.
//!
//! - **Standalone** is the state the host's power gives (`Event::Power`). The live lane takes
//!   every feed batch as it does on mains, writes it to the log and derives its checkpoints. The
//!   comparison lane takes no step (nothing is frozen, adopted or revised), the node asks and
//!   answers nobody, a message that comes is dropped and counted, and every send is left out: a
//!   peer sees a silent member, which the network already handles. Of the windows that close
//!   meanwhile the lane holds the reports of 64 (`MAX_OPEN_WINDOWS`), as it does on mains; those of
//!   the others are in the log and are read back from it when their turn comes (`refill.rs`).
//! - **What is owed.** A checkpoint or summary that would have gone out is noted. When mains
//!   returns the link opens, the summaries and then the checkpoints owed are sent in the order of
//!   their windows, and the comparison lane adopts the windows it skipped at the replay rate of
//!   its engine (`Engine::REPLAY_WINDOWS_PER_TICK`, shared with a revision, OA-NOD-023): the path
//!   of a window that comes late, and no faster one.
//! - **A late live frame** holds the comparison lane's step back for a tick (`Event::LateFrame`).
//!   It is the first thing the session sheds (rank NODE, `frame_work.rs`). The windows that were
//!   held are adopted afterwards at the replay rate too: a burst after an overload could make
//!   frames late again.
//! - **A silent member** is waited for once after a return: one not heard since, for `ABSENT_NS`,
//!   is absent for every window that waits, until it is heard. A skipped window older than a
//!   peer keeps (`keep_windows` before the last ready one at the return) is waited for from the
//!   return and not from when its summary was frozen: the peers may have nothing to give for it,
//!   and those windows share one wait. The audits after the catch-up compare them.
//! - **What is owed an audit** is not decided here: a window skipped on battery or held back by late
//!   frames is owed one with a peer if it leaves memory not compared with it, as any other window is
//!   (`unaudited.rs`, OA-NOD-059). The audits wait until the last skipped window is adopted.
//! - **A log that does not give a window back** ends the comparison and nothing else: the node
//!   is standalone for that reason until it is started again, on mains or not (`log_failed`,
//!   OA-NOD-056).
//!
//! The power change is a record of the log (`TAG_POWER`), so a node started from its log knows
//! it skipped windows. The log alone does not say what the power is now, since mains may have
//! returned while the node was down: `Event::Start` says it, and a node that finds it differs
//! from its log acts on it as on a change. Of late frames only the first is logged (`TAG_LATE`):
//! a step held back is only done later, but a node started from its log says it is catching up.

use super::*;

/// What the node holds of the host's power and of what it shed.
// A7.2: cold struct, size guard waived: one per node
#[derive(Default)]
pub(super) struct State {
    /// The node runs standalone: the host is on battery.
    pub(super) standalone: bool,
    /// The log did not give back reports the comparison needs: the node runs standalone until it
    /// is started again.
    pub(super) log_failed: bool,
    /// Windows were skipped, and not all of them are adopted yet.
    skipping: bool,
    /// The node has been on battery or had a late frame since it started (or its log says it
    /// was on battery).
    has_shed: bool,
    /// The node has said it is catching up and not yet how the comparison stands after it.
    stated: bool,
    /// The node has said that late frames stopped its comparison.
    stopped: bool,
    /// The runtime left the host last said, in seconds, 0 when it did not say.
    left_s: u32,
    /// Messages dropped while standalone.
    pub(super) dropped: u64,
    /// What the node would have sent: the window first, so that it goes in the order of the windows.
    pub(super) owed_checkpoints: BTreeSet<(u64, LaneKind)>,
    pub(super) owed_summaries: BTreeSet<u64>,
    pub(super) owed_voids: BTreeSet<(u64, usize)>,
    /// The windows below this one were skipped on battery and are adopted at the replay rate.
    catch_up_to: u64,
    /// The windows below this one were held back by late frames and are adopted at that rate.
    held_to: u64,
    /// The members not heard since mains returned, a bit each, and the tick it returned.
    unheard: u64,
    returned_at: u64,
    /// The tick through which a late live frame holds the comparison lane's step back, if one did.
    late_through: Option<u64>,
    /// Windows adopted after mains returned, and times a step was held back for a late frame.
    caught_up: u64,
    pub(super) held_steps: u64,
    /// The windows a revision of few windows adopted at once, and the tick it did: they are of the
    /// replay budget of the tick, which the windows adopted after battery share.
    revised: (u64, u64),
}

impl State {
    /// The members not heard since mains returned.
    pub(super) fn unheard_mask(&self) -> u64 {
        self.unheard
    }

    /// Whether the checkpoint of `key`, or one of its lane before it, waits its turn to be sent:
    /// it goes to nobody before, not even to one who asks.
    pub(super) fn waits_its_turn(&self, key: (LaneKind, u64)) -> bool {
        self.owed_checkpoints
            .iter()
            .any(|(w, l)| *l == key.0 && *w <= key.1)
    }

    /// The log says late frames held the comparison lane's step: the node has shed work.
    pub(super) fn replayed_late(&mut self) {
        self.has_shed = true;
    }

    /// Whether checkpoints of the lane are still owed.
    pub(super) fn owes(&self, lane: LaneKind) -> bool {
        self.owed_checkpoints.iter().any(|(_, l)| *l == lane)
    }

    /// Whether the comparison lane takes no step and the link is quiet, whatever the reason.
    pub(super) fn alone(&self) -> bool {
        self.standalone || self.log_failed
    }

    /// Whether windows were skipped and not all of them are adopted yet.
    pub(super) fn skipping(&self) -> bool {
        self.skipping
    }

    /// The log says whether windows were being skipped (`unaudited.rs`).
    pub(super) fn skipping_replayed(&mut self, skipping: bool) {
        self.skipping = skipping;
    }

    /// Whether the node has said it is catching up and nothing since.
    pub(super) fn stated(&self) -> bool {
        self.stated
    }

    /// How the comparison stands after the catch-up is said now.
    pub(super) fn say_caught_up(&mut self) {
        self.stated = false;
    }

    /// Whether the lane, at window `next`, still has windows to adopt that were skipped or held
    /// back, or is held back now.
    pub(super) fn backlog(&self, next: u64) -> bool {
        next < self.catch_up_to.max(self.held_to) || self.late_through.is_some()
    }

    /// Takes a record of the log as it was applied the first time: no notice, no send.
    pub(super) fn replayed(&mut self, on_mains: bool, left_s: u32) {
        self.standalone = !on_mains;
        self.has_shed |= !on_mains;
        self.left_s = if on_mains { 0 } else { left_s };
    }
}

impl<E: Engine> Machine<E> {
    /// Whether the node runs standalone.
    pub fn standalone(&self) -> bool {
        self.power.alone()
    }

    /// Windows from the one the node is at on are skipped, or may be: it adopts them later. What of
    /// them is compared with whom is decided as they leave memory (`unaudited.rs`).
    fn skip_from_here(&mut self) {
        self.power.skipping = true;
        self.log_skipping();
    }

    /// Every skipped window is adopted: the audits owed may begin, and the log says so.
    fn skipping_ended(&mut self) {
        self.power.skipping = false;
        self.log_skipping();
    }

    /// Messages dropped while standalone (all of them, since none is acted on).
    pub fn link_dropped(&self) -> u64 {
        self.power.dropped
    }

    /// Windows the comparison lane adopted after mains returned, from those it skipped.
    pub fn caught_up(&self) -> u64 {
        self.power.caught_up
    }

    /// Times a late live frame held the comparison lane's step back (one for each event it
    /// held back).
    pub fn held_steps(&self) -> u64 {
        self.power.held_steps
    }

    /// At the end of a start: the log says what the node last knew of the power, `Start` what it
    /// is now. A node still on battery is standalone from the window it replayed to and says so;
    /// one whose mains returned while it was down rejoins, and one that lost mains goes
    /// standalone.
    pub(super) fn power_at_start(&mut self, on_mains: bool, runtime_left_s: u32) {
        if self.power.standalone && !on_mains {
            self.say_on_battery(runtime_left_s);
        }
        self.power_event(on_mains, runtime_left_s);
        if !on_mains {
            return;
        }
        // A node that has shed work and is far behind has skipped windows, whatever the log says of
        // its power.
        if !self.power.skipping && self.power.has_shed && self.far_behind(self.next) {
            self.skip_from_here();
        }
        // Started partway through catching up: it is a return for the members too, and the backlog
        // ends where it ends now.
        if self.power.skipping {
            self.power.catch_up_to = self.ready_end(self.next);
            if self.catching_up(self.next) {
                self.await_peers();
                self.state_catch_up(self.power.catch_up_to);
            } else {
                self.skipping_ended();
            }
        }
        if self.power.has_shed {
            self.send_skipped_again();
        }
    }

    fn say_on_battery(&mut self, runtime_left_s: u32) {
        self.out.push(Action::Publish(Notice::Standalone {
            why: Alone::Battery { runtime_left_s },
        }));
    }

    /// What the node owes its peers goes out in the order of the windows, [`PULL_BATCH`] of each
    /// kind at the return and in each tick after it, so that a long stretch is not one burst. Before
    /// the first sync of a start nothing is sent, and it all stays owed.
    pub(super) fn send_owed(&mut self) {
        if self.start_sync.is_some() {
            return;
        }
        for _ in 0..PULL_BATCH {
            if let Some(window) = self.power.owed_summaries.pop_first() {
                self.broadcast_summary(window);
            }
            if let Some((window, member)) = self.power.owed_voids.pop_first() {
                self.broadcast_void(member, window);
            }
            if let Some((window, lane)) = self.power.owed_checkpoints.pop_first() {
                // One that is not on disk yet is sent when its sync is done.
                if self
                    .own
                    .get(&(lane, window))
                    .is_some_and(|own| own.sendable)
                {
                    self.send_checkpoint((lane, window));
                }
            }
        }
    }

    /// The node's checkpoints of the windows in memory go out again, in the order of the windows: one marked before a stop may not have been sent, and would else go only when a
    /// peer asks, after those of later windows.
    fn send_skipped_again(&mut self) {
        let keys: Vec<(LaneKind, u64)> = self
            .own
            .iter()
            .filter(|((lane, _), own)| *lane == LaneKind::Compare && own.sendable)
            .map(|(key, _)| *key)
            .collect();
        for (lane, window) in keys {
            self.power.owed_checkpoints.insert((window, lane));
        }
        self.send_owed();
    }

    /// The window after the last ready one from `from` on.
    fn ready_end(&self, from: u64) -> u64 {
        let mut end = from;
        while self.engine.is_ready(end) {
            end += 1;
        }
        end
    }

    /// The members are waited for anew from now.
    fn await_peers(&mut self) {
        self.power.returned_at = self.ticks;
        self.power.unheard = self.peers().into_iter().fold(0, |mask, m| mask | (1 << m));
    }

    /// A message of `member` came.
    pub(super) fn power_heard(&mut self, member: usize) {
        self.power.unheard &= !(1 << member);
    }

    /// Whether `window` was skipped on battery, is older than a peer keeps, and has waited since
    /// the return as long as a member is waited for.
    pub(super) fn waited_since_return(&self, window: u64) -> bool {
        self.catching_up(window)
            && window.saturating_add(self.cfg.keep_windows) < self.power.catch_up_to
            && self.ticks.saturating_sub(self.power.returned_at) >= self.absent_ticks()
    }

    /// While catching up, the skipped windows after the next one whose summaries are frozen: their
    /// reports are asked for now, so that the replay rate and not a round trip for each window
    /// sets the pace, and while the peers still keep them.
    pub(super) fn skipped_ahead(&self) -> impl Iterator<Item = u64> + '_ {
        let end = self
            .power
            .catch_up_to
            .min(self.next.saturating_add(self.cfg.keep_windows));
        (self.next.saturating_add(1)..end)
            .filter(|w| self.summaries.contains_key(&(*w, self.cfg.id)))
            .take(PULL_BATCH)
    }

    /// The members silent since mains returned for as long as a member is waited for: absent for
    /// every window, until heard.
    pub(super) fn silent_since_return(&self) -> u64 {
        if self.ticks.saturating_sub(self.power.returned_at) >= self.absent_ticks() {
            self.power.unheard
        } else {
            0
        }
    }

    /// The host's power changed. A change of mains is a record of the log, written before it is
    /// acted on; a new figure of the runtime left on battery changes nothing the node acts on
    /// and is kept for the notice only.
    pub(super) fn power_event(&mut self, on_mains: bool, runtime_left_s: u32) {
        if on_mains != self.power.standalone {
            if self.power.standalone {
                self.power.left_s = runtime_left_s;
            }
            return;
        }
        // That windows are skipped is written first: a log cut between the two still says it.
        if !on_mains {
            self.skip_from_here();
        }
        let mut w = Writer::default();
        w.u8(TAG_POWER).u8(u8::from(on_mains)).u32(runtime_left_s);
        self.write(File::Log, &w.0);
        if on_mains {
            self.power.standalone = false;
            self.power.left_s = 0;
            // Without its log the node compares nothing, on mains or not.
            if !self.power.log_failed {
                self.rejoin();
            }
        } else {
            self.power.standalone = true;
            self.power.has_shed = true;
            self.power.left_s = runtime_left_s;
            if !self.power.log_failed {
                self.say_on_battery(runtime_left_s);
            }
        }
    }

    /// Mains is back: the link opens, what was owed goes out in the order of the windows, and
    /// the windows the comparison lane skipped are waited for again from now (a summary a peer
    /// holds is asked for before the window is adopted without it) and adopted at the replay
    /// rate.
    fn rejoin(&mut self) {
        self.out.push(Action::Publish(Notice::Rejoined));
        self.send_owed();
        // The catch-up begins at the next tick: the return takes nothing of this one's budget,
        // and a timer that fires with it cannot make two shares at once.
        self.replayed_tick = self.replayed_tick.max(E::REPLAY_WINDOWS_PER_TICK.max(1));
        self.power.catch_up_to = self.ready_end(self.next);
        if !self.catching_up(self.next) {
            // No window became ready meanwhile: nothing was skipped.
            self.skipping_ended();
        }
        self.await_peers();
        self.state_catch_up(self.power.catch_up_to);
        let now = self.ticks;
        for frozen in self.frozen_at.values_mut() {
            *frozen = now;
        }
        // The peers could not be heard meanwhile: they are not silent for that.
        for heard in &mut self.last_heard {
            *heard = now;
        }
    }

    /// Whether `window` is one of those skipped on battery, to be adopted at the replay rate.
    pub(super) fn catching_up(&self, window: u64) -> bool {
        window < self.power.catch_up_to
    }

    /// Whether `window` is one that is adopted at the replay rate: skipped on battery, or held
    /// back by late frames.
    pub(super) fn paced(&self, window: u64) -> bool {
        self.catching_up(window) || self.held_back_by_late_frames(window) || self.far_behind(window)
    }

    pub(super) fn held_back_by_late_frames(&self, window: u64) -> bool {
        window < self.power.held_to
    }

    /// Whether the backlog from `window` on is more than normal operation has in flight, whatever
    /// made it so.
    pub(super) fn far_behind(&self, window: u64) -> bool {
        self.engine.is_ready(window.saturating_add(LATE_WINDOWS))
    }

    /// Whether the comparison lane may adopt one more window now. For one event it never adopts
    /// more than the replay rate, the newest among them. Those it is late with share that rate, a
    /// tick, with a revision; and at a node that has shed work every window counts to the tick's.
    pub(super) fn may_adopt(&self, paced: bool) -> bool {
        let rate = E::REPLAY_WINDOWS_PER_TICK.max(1);
        self.adopted_event < rate
            && !(self.power.has_shed && self.adopted_tick >= rate)
            && !(paced && self.replayed_now() >= rate)
    }

    /// The log did not give back the reports of a window: nothing from the one the node is at on is
    /// compared any more, and nothing skipped before it is audited. The live lane, the feed log
    /// and the live checkpoints go on; the comparison lane and the link stop until the node is
    /// started again. A catch-up the node said it began is closed by the range not compared.
    pub(super) fn comparison_lost(&mut self) {
        let from = self.first_not_compared();
        let to = self.ready_end(self.next).saturating_sub(1).max(from);
        self.out
            .push(Action::Publish(Notice::NotCompared { from, to }));
        self.out
            .push(Action::Publish(Notice::Standalone { why: Alone::Log }));
        self.power.stated = false;
        self.owed_unsaid();
        // Started again, the node has them to adopt.
        if !self.power.skipping {
            self.skip_from_here();
        }
        self.power.log_failed = true;
        self.power.owed_checkpoints.clear();
        self.power.owed_summaries.clear();
        self.power.owed_voids.clear();
        self.refill = refill::State::default();
        self.search = None;
        self.audit_yield();
        self.replay = None;
        self.replay_blocks.clear();
        self.replay_wait.clear();
        self.session.clear();
        self.session_wait.clear();
        self.reading.clear();
        self.loading.clear();
    }

    /// Without its log the node holds of its live checkpoints those of its memory: the others are
    /// owed to nobody any more.
    pub(super) fn prune_live(&mut self) {
        self.dirty.clear();
        let newest = self
            .own
            .range(..(LaneKind::Compare, 0))
            .next_back()
            .map_or(0, |((_, w), _)| *w);
        let floor = newest.saturating_sub(self.cfg.keep_windows);
        self.own
            .retain(|(lane, w), _| *lane != LaneKind::Live || *w >= floor);
    }

    /// A revision adopted `windows` again at once in this tick, outside the count `replayed_tick`
    /// keeps for the slices of a replay.
    pub(super) fn note_revised(&mut self, windows: u64) {
        let (tick, held) = self.power.revised;
        let held = if tick == self.ticks { held } else { 0 };
        self.power.revised = (self.ticks, held.saturating_add(windows));
    }

    /// The windows adopted again so far in this tick, of the one budget of the replay rate.
    pub(super) fn replayed_now(&self) -> u64 {
        let (tick, held) = self.power.revised;
        self.replayed_tick
            .saturating_add(if tick == self.ticks { held } else { 0 })
    }

    /// Says that the node is catching up with the windows before `end`, once until it says it
    /// caught up.
    fn state_catch_up(&mut self, end: u64) {
        let windows = end.saturating_sub(self.next);
        if windows > 0 && !self.power.stated {
            self.power.stated = true;
            self.owed_unsaid();
            self.out
                .push(Action::Publish(Notice::CatchingUp { windows }));
        }
    }

    /// A skipped window was adopted: said, and counted. When the last is, the audits owed may
    /// begin.
    pub(super) fn note_caught_up(&mut self, window: u64) {
        self.note_paced();
        self.power.caught_up += 1;
        // Windows that became due meanwhile are of the backlog too: it ends where it really ends.
        let next = window.saturating_add(1);
        if next >= self.power.catch_up_to && self.far_behind(next) {
            self.power.catch_up_to = self.ready_end(next);
        }
        if next >= self.power.catch_up_to {
            self.skipping_ended();
        }
    }

    /// A window was adopted at the replay rate: of the tick's budget, and said.
    pub(super) fn note_paced(&mut self) {
        self.replayed_tick += 1;
        self.out.push(Action::Publish(Notice::CatchUp {
            tick: self.ticks,
            windows: 1,
        }));
    }

    /// A live frame was late: the comparison lane takes no step through the next tick. The first
    /// time is a record of the log, so that a node started from it knows it has shed work, says
    /// that it is catching up and audits what it was behind with.
    pub(super) fn late_frame(&mut self) {
        if !self.power.has_shed {
            self.power.has_shed = true;
            self.write(File::Log, &[TAG_LATE]);
        }
        self.power.late_through = Some(self.ticks.saturating_add(1));
    }

    /// Late frames have held the lane back for so long that what the peers say of the newest
    /// windows is refused (`window_ceiling`): the comparison is stopped, not late, and that is
    /// said once, with the window it stopped at.
    fn say_stopped(&mut self) {
        let ceiling = self.window_ceiling();
        if !self.power.stopped && self.engine.is_ready(ceiling.saturating_add(1)) {
            self.power.stopped = true;
            self.power.stated = false;
            let since = self.next;
            self.out.push(Action::Publish(Notice::Stopped { since }));
        }
    }

    /// Whether the comparison lane's step is held back now by a late frame.
    pub(super) fn step_held(&mut self) -> bool {
        match self.power.late_through {
            Some(through) if self.ticks <= through => {
                self.power.held_steps += 1;
                self.say_stopped();
                true
            }
            Some(_) => {
                self.power.late_through = None;
                self.power.stopped = false;
                self.power.held_to = self.ready_end(self.next);
                if self.power.held_to >= self.next.saturating_add(LATE_WINDOWS) {
                    self.state_catch_up(self.power.held_to);
                }
                false
            }
            None => false,
        }
    }
}

/// A window with so many ready after it is adopted late, whatever made it late: longer than any
/// wait for a member on mains (`ABSENT_NS`, two windows).
pub(super) const LATE_WINDOWS: u64 = ABSENT_NS / WINDOW_NS as u64 + 1;
