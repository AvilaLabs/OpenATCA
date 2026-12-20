//! The lies of one member (shell): what the world does to the messages of a node the plan makes
//! a liar, and what it makes it send besides. The machine of the liar is an honest one; the
//! world bends what leaves it and answers for it, so that the honest nodes meet what a hostile
//! member could do with a key of its own and nothing else.

use super::*;
use crate::lane::Summary;
use crate::machine::{claim_bytes, summary_bytes, summary_of, Cell};

/// How often a liar that floods or forges does it, and how much (per peer, per period).
pub(super) const LIE_PERIOD_MS: u64 = 1_000;
const FLOOD_CLAIMS: u64 = 8;
const FLOOD_LEAVES: u64 = 5_000;
/// Windows inside the bounds a flooder sends a summary of each period. Each is the one valid
/// summary the flooder signs for the window (it signs nothing else for it, unlike the liars that
/// sign two): the same to every peer, or, in half the windows, one report longer to the peers of
/// odd number (two summaries, A to some and B to others). Its leaves are reports the flooder
/// serves when asked, from half of the most a window holds (`Engine::MAX_ITEMS`) to one less,
/// so that a second one report longer is valid too: far above any honest toy window, and what
/// the budget is for.
const FLOOD_WINDOWS: u64 = 8;
/// The reports of a flooder are numbered from here, clear of those the other lies make up.
const FLOOD_K0: u64 = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per question about a plan
pub(super) enum Lie {
    Two,
    Forged,
    Wrong,
    Partial,
    Withhold,
    Flood,
    Inflate,
    Drip,
    Hoard,
}

impl<S: Scenario> World<'_, S> {
    /// Whether `node` is lying in this way now.
    pub(super) fn lying(&self, node: usize, lie: Lie) -> bool {
        let now = self.now;
        self.plan.faults.iter().any(|f| match (*f, lie) {
            (Fault::TwoSummaries { node: n, from, to }, Lie::Two)
            | (Fault::ForgedRelay { node: n, from, to }, Lie::Forged)
            | (Fault::WrongWindowReport { node: n, from, to }, Lie::Wrong)
            | (Fault::PartialReports { node: n, from, to }, Lie::Partial)
            | (Fault::WithholdClaim { node: n, from, to }, Lie::Withhold)
            | (Fault::Flood { node: n, from, to }, Lie::Flood)
            | (Fault::InflatedCover { node: n, from, to }, Lie::Inflate)
            | (Fault::DripSummaries { node: n, from, to }, Lie::Drip)
            | (
                Fault::Hoard {
                    node: n, from, to, ..
                },
                Lie::Hoard,
            ) => n == node && active(now, from, to),
            _ => false,
        })
    }

    /// The lies a window is told with, as bits (1 two summaries, 2 partial reports, 4 another
    /// window, 8 a report of its own that is dripped, 16 a flooder's summary instead of its
    /// own, 32 kept back until the lie ends, and then a flooder's), fixed when the window is first sent.
    fn lie_kinds(&mut self, liar: usize, window: u64) -> u8 {
        if let Some(kinds) = self.lie_windows.get(&window) {
            return *kinds;
        }
        let kinds = u8::from(self.lying(liar, Lie::Two))
            | u8::from(self.lying(liar, Lie::Partial)) << 1
            | u8::from(self.lying(liar, Lie::Wrong)) << 2
            | u8::from(self.lying(liar, Lie::Drip)) << 3
            | u8::from(self.lying(liar, Lie::Flood)) << 4
            | u8::from(self.lying(liar, Lie::Hoard)) << 4
            | u8::from(self.lying(liar, Lie::Hoard)) << 5;
        self.lie_windows.insert(window, kinds);
        kinds
    }

    /// The honest node a forger speaks for, and the one a partial liar favours: the lowest
    /// node that is not the liar.
    fn other_than(&self, liar: usize) -> usize {
        usize::from(liar == 0)
    }

    fn fabricated_leaf(&self, window: u64, k: u64, stray: bool) -> Option<Hash> {
        self.scenario
            .fabricated(window, k, stray)
            .map(|item| <S::E as Engine>::leaf(&item))
    }

    /// What the world sends in place of a message the liar's machine made, or nothing.
    pub(super) fn bend(
        &mut self,
        from: usize,
        to: usize,
        message: Message<It<S>>,
    ) -> Option<Message<It<S>>> {
        if self.liar != Some(from) || self.in_lie {
            return Some(message);
        }
        match message {
            Message::Summary {
                member,
                summary,
                tag,
                reply,
            } if member == from => {
                let window = summary.window;
                let mut leaves = summary.leaves.clone();
                // A window is lied about the same way each time it is sent: the way the liar
                // lied when it first sent it (what changes mid-window is the plan's, not a
                // second summary of an honest one).
                let kinds = self.lie_kinds(from, window);
                if kinds & 32 != 0 && self.hoarded(from, window) {
                    return None;
                }
                if kinds & 16 != 0 {
                    let summary = self.flood_summary(window, to);
                    let tag = self.auth.sign(from, &summary_bytes(&summary));
                    return Some(Message::Summary {
                        member,
                        summary,
                        tag,
                        reply,
                    });
                }
                if kinds & 1 != 0 && to % 2 == 1 {
                    leaves.extend(self.fabricated_leaf(window, 2, false));
                }
                if kinds & 2 != 0 {
                    leaves.extend(self.fabricated_leaf(window, 0, false));
                }
                if kinds & 4 != 0 {
                    leaves.extend(self.fabricated_leaf(window, 0, true));
                }
                if kinds & 8 != 0 {
                    // A report only the liar has, so that each summary it releases changes
                    // the window for whoever takes it.
                    leaves.extend(self.fabricated_leaf(window, 4, false));
                }
                let (summary, tag) = if leaves.len() == summary.leaves.len() {
                    (summary, tag)
                } else {
                    // The liar signs what it sends: the tag is its own, over the summary it made up.
                    let summary = summary_of(window, leaves);
                    let tag = self.auth.sign(from, &summary_bytes(&summary));
                    (summary, tag)
                };
                let message = Message::Summary {
                    member,
                    summary,
                    tag,
                    reply,
                };
                if kinds & 8 != 0 && self.lying(from, Lie::Drip) {
                    // A second summary of the window, kept back and not given however it is
                    // asked for: released one a second after the lie ends, it makes the liar
                    // void for the window, and the window is then adopted again without it.
                    if let Message::Summary { summary, .. } = &message {
                        let mut more = summary.leaves.clone();
                        more.extend(self.fabricated_leaf(window, 5, false));
                        let second = summary_of(window, more);
                        let tag = self.auth.sign(from, &summary_bytes(&second));
                        self.dripped
                            .entry((to, window))
                            .or_insert(Message::Summary {
                                member,
                                summary: second,
                                tag,
                                reply: false,
                            });
                    }
                }
                Some(message)
            }
            Message::Heads { entries } => {
                // Its own header of a window is the one it gave this peer, and none where it
                // gave none.
                let entries = entries
                    .into_iter()
                    .filter_map(|(member, signed)| {
                        if member != from {
                            return Some((member, signed));
                        }
                        self.told
                            .get(&(to, signed.header.window))
                            .map(|told| (member, *told))
                    })
                    .collect();
                Some(Message::Heads { entries })
            }
            Message::Checkpoint {
                lane: LaneKind::Compare,
                ..
            }
            | Message::Relay {
                lane: LaneKind::Compare,
                ..
            } if self.lying(from, Lie::Withhold) => None,
            Message::Checkpoint {
                lane: LaneKind::Compare,
                body,
                cover,
                tag,
                reply,
            } if self.lying(from, Lie::Inflate) => {
                // A member is void for the first window, says the liar, and nobody can show it:
                // the same member to every peer, so that the claims agree.
                let victim = Some(self.other_than(from));
                let cell = cover.get(0);
                match (victim, cell) {
                    (Some(victim), Some(cell)) => {
                        let bit = 1u64 << victim;
                        let mut cover = cover;
                        cover.set(
                            0,
                            Cell {
                                present: cell.present & !bit,
                                void: cell.void | bit,
                            },
                        );
                        let tag = self
                            .auth
                            .sign(from, &claim_bytes(LaneKind::Compare, &body, &cover));
                        Some(Message::Checkpoint {
                            lane: LaneKind::Compare,
                            body,
                            cover,
                            tag,
                            reply,
                        })
                    }
                    _ => Some(Message::Checkpoint {
                        lane: LaneKind::Compare,
                        body,
                        cover,
                        tag,
                        reply,
                    }),
                }
            }
            other => Some(other),
        }
    }

    /// A request to the liar for the reports only it lists, answered in its name: those a
    /// two-faced liar made up for odd peers, those of another window for every peer, and those a
    /// partial liar keeps to the lowest peer that is not itself.
    pub(super) fn answer_for_liar(&mut self, liar: usize, from: usize, message: &Message<It<S>>) {
        let Message::Request { window, leaves } = message else {
            return;
        };
        let favoured = from == self.other_than(liar);
        let kinds = self.lie_kinds(liar, *window);
        let serves = [
            (0, false, kinds & 2 != 0 && favoured),
            (2, false, kinds & 1 != 0 && from % 2 == 1),
            (0, true, kinds & 4 != 0),
            (4, false, kinds & 8 != 0),
        ];
        let mut items = Vec::new();
        if kinds & 16 != 0 {
            items.extend(
                self.flood_items(*window)
                    .into_iter()
                    .filter(|item| leaves.contains(&<S::E as Engine>::leaf(item))),
            );
        }
        for (k, stray, yes) in serves {
            if !yes {
                continue;
            }
            if let Some(item) = self.scenario.fabricated(*window, k, stray) {
                if leaves.contains(&<S::E as Engine>::leaf(&item)) {
                    items.push(item);
                }
            }
        }
        if !items.is_empty() {
            self.in_lie = true;
            self.send(
                liar,
                from,
                Message::Report {
                    window: *window,
                    items,
                },
            );
            self.in_lie = false;
        }
    }

    /// The leaves a flooder lists for a window: half the most a window holds, and up to one less.
    fn flood_leaves(&self, window: u64) -> u64 {
        let max = <S::E as Engine>::MAX_ITEMS as u64;
        max / 2 + mix_all(&[self.plan.seed, window, 11]) % (max / 2)
    }

    /// The reports a flooder lists for a window, with the one more of the second summary.
    fn flood_items(&self, window: u64) -> Vec<It<S>> {
        let n = self.flood_leaves(window) + 1;
        (0..n)
            .filter_map(|k| self.scenario.fabricated(window, FLOOD_K0 + k, false))
            .collect()
    }

    /// The summary a flooder signs for a window, for the peer `to`: in half the windows the
    /// peers of odd number are given one report more (a second summary).
    fn flood_summary(&self, window: u64, to: usize) -> Summary {
        let n = self.flood_leaves(window);
        // A hoarder signs one summary of a window, the same to every peer, unless the plan says
        // it signs two.
        let hoarded = self.lie_windows.get(&window).is_some_and(|k| k & 32 != 0);
        let two_hoard = self
            .plan
            .faults
            .iter()
            .any(|f| matches!(f, Fault::Hoard { two: true, .. }));
        let two = (!hoarded || two_hoard)
            && mix_all(&[self.plan.seed, window, 12]) % 2 == 1
            && to % 2 == 1;
        let count = n + u64::from(two);
        let leaves: Vec<Hash> = (0..count)
            .filter_map(|k| self.fabricated_leaf(window, FLOOD_K0 + k, false))
            .collect();
        summary_of(window, leaves)
    }

    /// Once a period: what a forger and a flooder send.
    pub(super) fn lie_tick(&mut self, node: usize) {
        let forged = self.lying(node, Lie::Forged);
        let flood = self.lying(node, Lie::Flood);
        if !self.lying(node, Lie::Drip) {
            self.release_dripped(node);
        }
        self.release_hoards(node);
        if (forged || flood) && self.nodes.get(node).is_some_and(|n| n.machine.is_some()) {
            self.in_lie = true;
            if forged {
                self.forge(node);
            }
            if flood {
                self.flood(node);
            }
            self.in_lie = false;
        }
        if self.now + LIE_PERIOD_MS < self.plan.end_ms().0 {
            self.schedule(self.now + LIE_PERIOD_MS, Ev::Lie { node });
        }
    }

    /// The windows a hoarder told nothing of, in order, and the first of the newer half.
    fn hoarded_windows(&self) -> (Vec<u64>, u64) {
        let windows: Vec<u64> = self
            .lie_windows
            .iter()
            .filter(|(_, kinds)| **kinds & 32 != 0)
            .map(|(w, _)| *w)
            .collect();
        let mid = windows.get(windows.len() / 2).copied().unwrap_or(u64::MAX);
        (windows, mid)
    }

    /// Whether `node` still keeps back its summary of `window`: while the lie lasts, and, for the
    /// newer half of a hoard that is given in two, until the second release.
    fn hoarded(&self, node: usize, window: u64) -> bool {
        if self.lying(node, Lie::Hoard) {
            return true;
        }
        let (_, mid) = self.hoarded_windows();
        self.plan.faults.iter().any(|f| match *f {
            Fault::Hoard {
                node: n,
                to,
                split_ms,
                ..
            } if n == node => {
                let at = if split_ms > 0 && window >= mid {
                    to + split_ms
                } else {
                    to
                };
                self.now < at
            }
            _ => false,
        })
    }

    /// The releases of a hoarder's kept-back summaries that are due: at the end of the lie the
    /// windows (the older half only, when the hoard is given in two), and the newer half after.
    fn release_hoards(&mut self, node: usize) {
        let due: Vec<(u64, u64)> = self
            .plan
            .faults
            .iter()
            .filter_map(|f| match *f {
                Fault::Hoard {
                    node: n,
                    to,
                    split_ms,
                    ..
                } if n == node => Some((to, split_ms)),
                _ => None,
            })
            .collect();
        for (to, split_ms) in due {
            if self.now >= to && self.hoard_stage == 0 {
                self.hoard_stage = 1;
                self.release_hoard(node, if split_ms > 0 { Some(false) } else { None });
            }
            if split_ms > 0 && self.now >= to + split_ms && self.hoard_stage == 1 {
                self.hoard_stage = 2;
                self.release_hoard(node, Some(true));
            }
        }
    }

    /// What a member that kept its summaries back gives: for every window it told nothing of
    /// a valid first summary, all at once, the windows in an order of
    /// its own to each peer (from a different window, and the odd peers backwards). `half`
    /// says which half of the windows, when it gives them in two.
    fn release_hoard(&mut self, liar: usize, half: Option<bool>) {
        let (all, mid) = self.hoarded_windows();
        self.in_lie = true;
        for to in 0..self.plan.members {
            if to == liar {
                continue;
            }
            let mut windows: Vec<u64> = all
                .iter()
                .copied()
                .filter(|w| half.is_none_or(|newer| (*w >= mid) == newer))
                .collect();
            if to % 2 == 1 {
                windows.reverse();
            }
            let turn = to * windows.len() / self.plan.members;
            windows.rotate_left(turn);
            for window in windows {
                let summary = self.flood_summary(window, to);
                let tag = self.auth.sign(liar, &summary_bytes(&summary));
                self.send(
                    liar,
                    to,
                    Message::Summary {
                        member: liar,
                        summary,
                        tag,
                        reply: false,
                    },
                );
            }
        }
        self.in_lie = false;
    }

    /// One kept-back summary to each peer: the oldest the peer still accepts, the ones older
    /// than that dropped (the peer would drop them too).
    fn release_dripped(&mut self, liar: usize) {
        let keep = self.plan.keep_windows(self.scenario.keep_windows());
        self.in_lie = true;
        for to in 0..self.plan.members {
            let oldest = self
                .nodes
                .get(to)
                .and_then(|n| n.machine.as_ref())
                .map_or(0, |m| m.next_window().saturating_sub(keep));
            self.dripped
                .retain(|(peer, window), _| *peer != to || *window >= oldest);
            let next = self
                .dripped
                .range((to, 0)..=(to, u64::MAX))
                .next()
                .map(|(k, _)| *k);
            if let Some(key) = next {
                if let Some(message) = self.dripped.remove(&key) {
                    self.send(liar, to, message);
                }
            }
        }
        self.in_lie = false;
    }

    fn latest_published(&self, member: usize) -> Option<(u64, Pub)> {
        self.record
            .published
            .range((member, LaneKind::Compare, 0)..=(member, LaneKind::Compare, u64::MAX))
            .next_back()
            .and_then(|((_, _, w), v)| v.first().map(|p| (*w, p.clone())))
    }

    /// A summary and a relayed checkpoint that say they are another member's.
    fn forge(&mut self, liar: usize) {
        let victim = self.other_than(liar);
        let first = self.scenario.first_window();
        let window = self
            .nodes
            .get(liar)
            .and_then(|n| n.machine.as_ref())
            .map_or(first, |m| m.next_window().saturating_sub(1).max(first));
        let leaves: Vec<Hash> = self.fabricated_leaf(window, 1, false).into_iter().collect();
        let relay = self.latest_published(victim);
        for to in 0..self.plan.members {
            if to == liar {
                continue;
            }
            // A summary in the victim's name, tagged by the liar: not the victim's tag.
            let summary = summary_of(window, leaves.clone());
            let tag = self.auth.sign(liar, &summary_bytes(&summary));
            self.send(
                liar,
                to,
                Message::Summary {
                    member: victim,
                    summary,
                    tag,
                    reply: false,
                },
            );
            if let Some((_, p)) = &relay {
                // The victim's own checkpoint with its state changed, under the victim's tag for
                // the one it really published.
                let real = claim_bytes(LaneKind::Compare, &p.body, &p.cover);
                let tag = self.auth.sign(victim, &real);
                let mut body = p.body.clone();
                if let Some(byte) = body.state.get_mut(1) {
                    *byte ^= 0x40;
                }
                self.send(
                    liar,
                    to,
                    Message::Relay {
                        lane: LaneKind::Compare,
                        body,
                        cover: p.cover.clone(),
                        tag,
                        reply: false,
                    },
                );
            }
        }
    }

    /// Far windows, summaries with too many leaves, many different checkpoints.
    fn flood(&mut self, liar: usize) {
        let first = self.scenario.first_window();
        let seed = self.plan.seed;
        let near = self
            .nodes
            .get(liar)
            .and_then(|n| n.machine.as_ref())
            .map_or(first, |m| m.next_window().max(first));
        let own = self.latest_published(liar);
        // Large summaries of many different windows, all inside the bounds: each looks like a
        // member that has more to say than any honest one.
        let keep = self.plan.keep_windows(self.scenario.keep_windows());
        let low = near.saturating_sub(keep).max(first);
        let span = keep * 3 + 1;
        let turn = self.now / LIE_PERIOD_MS;
        for i in 0..FLOOD_WINDOWS {
            let window = low + (turn * FLOOD_WINDOWS + i) % span;
            // A window the liar has told honestly is left alone (a second summary of it would
            // make it void, which is another lie); one it has not is told the flood's way, now
            // and when its own machine comes to it.
            if self.lie_kinds(liar, window) & 16 == 0 {
                continue;
            }
            // Each window starts with a different peer: the peers do not get them in one order.
            let start = usize::try_from(window.wrapping_add(turn)).unwrap_or(0);
            let members = self.plan.members;
            for j in 0..members {
                let to = start.wrapping_add(j) % members;
                if to == liar {
                    continue;
                }
                let summary = self.flood_summary(window, to);
                let tag = self.auth.sign(liar, &summary_bytes(&summary));
                self.send(
                    liar,
                    to,
                    Message::Summary {
                        member: liar,
                        summary,
                        tag,
                        reply: false,
                    },
                );
            }
        }
        for to in 0..self.plan.members {
            if to == liar {
                continue;
            }
            let t = self.now;
            let far: Vec<Hash> = (0..20).map(|k| mix_hash(&[seed, t, k])).collect();
            let summary = summary_of(first + 1_000_000_000_000 + t, far);
            let tag = self.auth.sign(liar, &summary_bytes(&summary));
            self.send(
                liar,
                to,
                Message::Summary {
                    member: liar,
                    summary,
                    tag,
                    reply: false,
                },
            );
            let many: Vec<Hash> = (0..FLOOD_LEAVES)
                .map(|k| mix_hash(&[seed, t, k, 1]))
                .collect();
            let summary = summary_of(near + 1, many);
            let tag = self.auth.sign(liar, &summary_bytes(&summary));
            self.send(
                liar,
                to,
                Message::Summary {
                    member: liar,
                    summary,
                    tag,
                    reply: false,
                },
            );
            if let Some((_, p)) = &own {
                for k in 0..FLOOD_CLAIMS {
                    let mut body = p.body.clone();
                    body.state = mix_hash(&[seed, t, k, 2]);
                    let tag = self
                        .auth
                        .sign(liar, &claim_bytes(LaneKind::Compare, &body, &p.cover));
                    self.send(
                        liar,
                        to,
                        Message::Checkpoint {
                            lane: LaneKind::Compare,
                            body,
                            cover: p.cover.clone(),
                            tag,
                            reply: false,
                        },
                    );
                }
            }
        }
    }
}

/// A hash made of numbers, for what a liar makes up.
fn mix_hash(parts: &[u64]) -> Hash {
    let mut out = [0u8; 32];
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        chunk.copy_from_slice(
            &mix_all(&[parts.iter().fold(i as u64, |a, b| mix(a ^ b)), 9]).to_le_bytes(),
        );
    }
    out
}
