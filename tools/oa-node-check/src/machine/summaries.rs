//! The question for the summaries of a window that a node lacks, and its answer (shell).
//!
//! A member may sign a summary of 1 MiB whose reports it never gives, and its window then lacks it for
//! good and is asked about each second. So a question says what the asker holds, and the answer has only
//! what it does not: the same summary is not sent again and again between two nodes that both hold it. Where
//! the two hold different summaries of one member the answer has the other one, which is the proof that
//! the member signed two.

use super::{Engine, Hash, Machine, Message, DEEP_MARGIN, PULL_BATCH};

/// The most windows a peer is answered about in a tick: what an honest one asks in one (`pull_summaries`).
/// One that says it holds nothing, over and over, gets no more.
const ANSWER_WINDOWS: usize = 2 * PULL_BATCH + 2;

impl<E: Engine> Machine<E> {
    /// Asks every peer for what it holds of the window and this node does not.
    pub(super) fn ask_for_summaries(&mut self, window: u64) {
        self.ask_summaries_of(window, u64::MAX);
    }

    /// Asks the peers of `members` (a bit each) the same.
    pub(super) fn ask_summaries_of(&mut self, window: u64, members: u64) {
        if !self.may_give(self.cfg.id, window) {
            return;
        }
        let of_member = |member| {
            if self.voids.contains_key(&(window, member)) {
                return Some((member, None));
            }
            let signed = self.summaries.get(&(window, member))?;
            Some((member, Some(signed.summary.inputs)))
        };
        let held: Vec<_> = (0..self.cfg.members).filter_map(of_member).collect();
        for to in self.peers().into_iter().filter(|p| members >> p & 1 == 1) {
            let held = held.clone();
            self.send(to, Message::SummariesAsk { window, held });
        }
    }

    /// Sends a peer what the node holds of each member for a window and the peer does not say it has: the
    /// proof against one that is void, though the node holds no summary of it (the proof came first),
    /// or its summary. A window older than memory is read from the log, and the peer asks again.
    pub(super) fn on_summaries_ask(
        &mut self,
        from: usize,
        window: u64,
        held: &[(usize, Option<Hash>)],
    ) {
        if !self.window_in_bounds(window) {
            self.refused_bounds += 1;
            return;
        }
        let answered = self.answered.entry(from).or_default();
        if answered.len() >= ANSWER_WINDOWS || !answered.insert(window) {
            return;
        }
        if !self.holds(window) {
            // As for a summary that old (`on_summary`).
            if window.saturating_add(DEEP_MARGIN) < self.normal_horizon() {
                self.log_asks.want_of(from, from, window);
            }
            return;
        }
        for member in 0..self.cfg.members {
            let has = held.iter().find(|(m, _)| *m == member).map(|(_, h)| *h);
            let message = if let Some(proof) = self.voids.get(&(window, member)) {
                (has != Some(None)).then(|| Message::Void {
                    member,
                    window,
                    proof: proof.clone(),
                })
            } else {
                let signed = self.summaries.get(&(window, member));
                let lacks = |inputs| has != Some(Some(inputs));
                signed
                    .filter(|s| member != from && lacks(s.summary.inputs))
                    .filter(|_| self.may_give(member, window))
                    .map(|signed| Message::Summary {
                        member,
                        summary: signed.summary.clone(),
                        tag: signed.tag,
                    })
            };
            if let Some(message) = message {
                self.send(from, message);
            }
        }
    }
}
