//! The reports a node lacks, and whom it asks for them (shell).
//!
//! A member that lists a report must hold it, so it is asked first. A peer whose checkpoint covers
//! that member may hold it: it adopted a summary of the member, and it is not known which, since a
//! member can give two. So it is asked when the member that listed the report did not answer, and
//! each peer that may hold it is asked once before any is asked again: a member that lists a report
//! and does not give it costs a tick, and not every second one.

use super::*;

/// The peer to ask next, of those that may hold a report in the order they are asked, and the peers
/// asked in this turn with it, a bit each: the first not asked, or the first of all when each was.
fn next_of(order: &[usize], asked: u64) -> Option<(usize, u64)> {
    let fresh = order.iter().find(|m| asked >> **m & 1 == 0);
    match fresh {
        Some(peer) => Some((*peer, asked | (1 << peer))),
        None => order.first().map(|peer| (*peer, 1 << peer)),
    }
}

/// The reports to ask each peer for in this tick, of those `lacking` for `window`: at most
/// [`REQUEST_LEAVES`] of a peer. `asked` has the peers each report was asked of in this turn; one left
/// over by the limit is not counted as asked for.
fn share_out(
    window: u64,
    lacking: Vec<(Hash, Vec<usize>)>,
    asked: &mut BTreeMap<(u64, Hash), u64>,
) -> BTreeMap<usize, Vec<Hash>> {
    let mut asks: BTreeMap<usize, Vec<Hash>> = BTreeMap::new();
    for (leaf, order) in lacking {
        let before = asked.get(&(window, leaf)).copied().unwrap_or(0);
        let Some((peer, now)) = next_of(&order, before) else {
            continue;
        };
        let leaves = asks.entry(peer).or_default();
        if leaves.len() < REQUEST_LEAVES {
            leaves.push(leaf);
            asked.insert((window, leaf), now);
        }
    }
    asks
}

impl<E: Engine> Machine<E> {
    /// Whether a peer's own checkpoint, for this window or a later one, covers `member`'s summary
    /// of the window: the peer adopted a summary of the member, so it holds the reports of that one.
    fn backs(&self, peer: usize, member: usize, window: u64) -> bool {
        self.direct
            .range((peer, LaneKind::Compare, window)..=(peer, LaneKind::Compare, u64::MAX))
            .next_back()
            .and_then(|(_, claim)| claim.cover.get(self.index_of(window)))
            .is_some_and(|cell| cell.present >> member & 1 == 1)
    }

    /// The leaf hashes of the set of `window` the node lacks a report for, each with the peers that
    /// may hold it in the order they are asked: the members that listed it, then the peers whose
    /// checkpoint covers one of them (only those for a report of the node's own, which it lacks only
    /// if a bit of it flipped). Which of the members is first goes by the report, so that members that
    /// list the same reports share the asks.
    fn lacking(&self, window: u64) -> Vec<(Hash, Vec<usize>)> {
        let mut holders: BTreeMap<Hash, (Vec<usize>, Vec<usize>)> = BTreeMap::new();
        let void = self.void_mask(window);
        for m in 0..self.cfg.members {
            if !self.needs(m, window) || void >> m & 1 == 1 {
                continue;
            }
            let Some(signed) = self.summaries.get(&(window, m)) else {
                continue;
            };
            let backers: Vec<usize> = if self.cfg.bugs.has(Bug::AskListersOnly) {
                Vec::new()
            } else {
                self.peers()
                    .into_iter()
                    .filter(|q| *q != m && self.backs(*q, m, window))
                    .collect()
            };
            for leaf in &signed.summary.leaves {
                let have = self
                    .items
                    .get(&(window, *leaf))
                    .is_some_and(|item| E::verify(item, window));
                if !have {
                    let (listers, others) = holders.entry(*leaf).or_default();
                    // A report of the node's own is held until a bit of it flips in memory; then
                    // it is asked of the peers that hold it, as any other, or the window could not
                    // be adopted again until it left memory and came back from the log.
                    if m != self.cfg.id {
                        listers.push(m);
                    }
                    others.extend(backers.iter().copied());
                }
            }
        }
        holders
            .into_iter()
            .map(|(leaf, (mut order, mut others))| {
                let spread = usize::from(leaf[0]);
                for peers in [&mut order, &mut others] {
                    let first = spread % peers.len().max(1);
                    peers.rotate_left(first);
                }
                order.append(&mut others);
                (leaf, order)
            })
            .collect()
    }

    /// Asks for the reports the node lacks of the window it adopts next, once its own summary of it
    /// is made, of the skipped windows after it, and of a few of the windows that wait for one.
    pub(super) fn pull_reports(&mut self) {
        let me = self.cfg.id;
        let mut windows: Vec<u64> = Vec::new();
        if self.summaries.contains_key(&(self.next, me)) {
            windows.push(self.next);
        }
        windows.extend(self.skipped_ahead());
        let stale: Vec<u64> = self.stale.iter().copied().collect();
        windows.extend(rotate(&stale, self.ticks, PULL_BATCH));
        let blocked: Vec<u64> = self.blocked.iter().copied().collect();
        windows.extend(rotate(&blocked, self.ticks, PULL_BATCH));
        for window in windows {
            let lacking = self.lacking(window);
            let asks = share_out(window, lacking, &mut self.asked);
            for (peer, leaves) in asks {
                self.send(peer, Message::Request { window, leaves });
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // REQ: OA-NOD-029
    #[test]
    fn a_member_that_listed_a_report_is_asked_first_and_again_only_after_each_other_peer() {
        // Derivation: member 3 listed the report and peers 0 and 2 may hold it. Asked once a tick,
        // the order is 3, 0, 2 and then 3 again. Peer 4, which comes to cover the member after the
        // second ask, has its turn before 3 is asked again. With no one to ask, nobody is.
        let mut asked = 0;
        let mut ask = |order: &[usize]| {
            let (peer, now) = next_of(order, asked).unwrap();
            asked = now;
            peer
        };
        let same: Vec<usize> = (0..4).map(|_| ask(&[3, 0, 2])).collect();
        assert_eq!(same, [3, 0, 2, 3]);
        let grown: Vec<usize> = (0..4).map(|_| ask(&[3, 0, 4, 2])).collect();
        assert_eq!(grown, [0, 4, 2, 3]);
        assert_eq!(next_of(&[], 0), None);
    }

    // REQ: OA-NOD-029
    #[test]
    fn a_report_over_the_limit_of_a_tick_is_asked_of_the_member_that_listed_it_in_the_next() {
        // Derivation: member 1 lists 300 reports and peer 2 may hold them. The first tick asks member 1
        // for 256. Unanswered, the second asks peer 2 for those and member 1 for the 44 left over.
        let lacking: Vec<(Hash, Vec<usize>)> = (0..300u32)
            .map(|n| {
                let mut leaf = [0u8; 32];
                leaf[..4].copy_from_slice(&n.to_be_bytes());
                (leaf, vec![1, 2])
            })
            .collect();
        let mut asked = BTreeMap::new();
        let mut tick = || -> Vec<(usize, usize)> {
            let asks = share_out(7, lacking.clone(), &mut asked);
            asks.iter().map(|(peer, l)| (*peer, l.len())).collect()
        };
        assert_eq!(tick(), [(1, 256)]);
        assert_eq!(tick(), [(1, 44), (2, 256)]);
    }
}
