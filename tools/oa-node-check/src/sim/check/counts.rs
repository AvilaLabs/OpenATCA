//! Which claims of a comparison window a node may count, and when (shell): the one rule by which check (b)
//! says who held what, for the splits, the wrong claims and those they differ from.

use super::*;
use crate::machine::{Cover, DEEP_MARGIN};

/// What a failure of check (b) says of the time it gives, so that the node's own trace at that time tells
/// a claim the node dropped, which is a fault of this rule, from one it held and did not judge.
pub(super) const RULE: &str = "sim/check/counts.rs: in, kept, and not lost in a crash";

/// What became of a claim at a node.
pub(super) enum Counted {
    /// It never reached the node, or a crash took it off the node's disk before it was synced.
    NotCome,
    /// It reached the node only when the node keeps no claim of the window.
    NotKept,
    /// The node counts it from the first of these times, in ms, until it is the second.
    From(u64, u64),
}

/// The claims that reached the nodes of a run in the comparison lane.
pub(super) struct Claims<'a> {
    pub(super) record: &'a Record,
    pub(super) f: &'a Facts,
    /// The first window, and how many a node keeps.
    pub(super) first: u64,
    pub(super) keep: u64,
}

impl Claims<'_> {
    /// When `node` counts the claims of `member` for `window` that are as asked (`is`): from when one
    /// first came while the node keeps claims of the window, until the member had given it two that
    /// contradict (the node holds the proof then, OA-NOD-030).
    pub(super) fn counted(
        &self,
        node: usize,
        member: usize,
        window: u64,
        is: impl Fn(&CheckpointBody, &Cover) -> bool,
    ) -> Counted {
        let key = (member, LaneKind::Compare, window);
        let got: Vec<&Received> = self
            .record
            .received
            .get(&key)
            .into_iter()
            .flatten()
            .filter(|(to, body, _, at)| {
                *to == node
                    && !lost_in_crash(self.record, node, *at, (member, LaneKind::Compare, body))
            })
            .collect();
        let came: Vec<u64> = got
            .iter()
            .filter(|(_, body, cover, _)| is(body, cover))
            .map(|(_, _, _, at)| *at)
            .collect();
        if came.is_empty() {
            return Counted::NotCome;
        }
        let kept = came.into_iter().filter(|at| self.keeps(node, window, *at));
        kept.min().map_or(Counted::NotKept, |from| {
            Counted::From(from, contradicted_at(&got).unwrap_or(u64::MAX))
        })
    }

    /// When the wrong claim `p` of `member` counts at `node` beside the node's own claim of the window:
    /// never, as if it had not come, when the member had given two that contradict before the node
    /// adopted the window. The node then holds the proof, leaves the member out of the count and names
    /// it for that and not for a compute fault (OA-NOD-030).
    pub(super) fn held_against(&self, node: usize, member: usize, window: u64, p: &Pub) -> Counted {
        let adopted = self.record.adopts.get(&(node, window)).copied();
        match self.counted(node, member, window, |b, c| *b == p.body && *c == p.cover) {
            Counted::From(_, until) if adopted.is_some_and(|own| until <= own) => Counted::NotCome,
            counted => counted,
        }
    }

    /// Whether `node` keeps a claim of `window` that comes at `at`: the window has not left its memory,
    /// and is no more than twice the windows it keeps, and `DEEP_MARGIN`, ahead of the one it
    /// adopts next, which only that of a node held back is (`Machine::window_ceiling`).
    fn keeps(&self, node: usize, window: u64, at: u64) -> bool {
        let size = WINDOW_NS as u64 / 1_000_000;
        let left_ms = (window - self.first + 1 + self.keep) * size;
        let adopted = self.record.adopts.range((node, 0)..=(node, u64::MAX));
        let last = adopted.filter(|(_, t)| **t <= at).map(|((_, w), _)| *w);
        let next = last.max().map_or(self.first, |w| w + 1);
        at <= left_ms && window <= next + 2 * self.keep + DEEP_MARGIN
    }

    /// Whether a healthy node proved `member` void for the window: it is no part of any count there (the
    /// naming rule).
    fn void(&self, member: usize, window: u64) -> bool {
        self.record.notices.iter().any(|(_, n, notice)| {
            self.f.healthy.contains(n)
                && matches!(notice, Notice::Voided { member: m, window: w } if *m == member && *w == window)
        })
    }
}

/// When two of these claims of one member for one window were in that contradict, neither a revision of
/// the other.
fn contradicted_at(got: &[&Received]) -> Option<u64> {
    let pairs = got.iter().enumerate().flat_map(|(i, a)| {
        let later = got.iter().skip(i + 1);
        later.map(move |b| (*a, *b))
    });
    pairs
        .filter(
            |((_, a, cover, _), (_, b, other, _))| match cover.relation(other) {
                Relation::Equal => a != b,
                Relation::Cross => true,
                Relation::Under | Relation::Over => false,
            },
        )
        .map(|((_, _, _, x), (_, _, _, y))| *x.max(y))
        .min()
}

/// The healthy nodes, each with a comparison window and the time in ms it was so, that held two claims
/// of their own inputs with two nodes behind each and neither with more than half: a split, which that
/// node is to say.
/// Counted from what the node had, as the namings are: its own claim and those it counted
/// (`Claims::counted`). Two wrong claims against two right ones are no split to say when the second
/// right one reached no healthy node in time.
pub(super) fn even_splits(claims: &Claims, windows: &[u64]) -> Vec<(usize, u64, u64)> {
    let (record, f) = (claims.record, claims.f);
    let list = list_least(f);
    let mut out = Vec::new();
    for w in windows {
        let members: Vec<usize> = (0..f.members).filter(|m| !claims.void(*m, *w)).collect();
        let pubs = final_pubs(record, LaneKind::Compare, *w, &members);
        for (h, own) in pubs.iter().filter(|(n, _)| f.healthy.contains(n)) {
            // The claims it had, each with the times from and until which it counts; its own always.
            let had: Vec<(u64, u64, &CheckpointBody)> = pubs
                .iter()
                .filter_map(|(n, p)| {
                    if n == h {
                        return Some((0, u64::MAX, &p.body));
                    }
                    let counted = claims.counted(*h, *n, *w, |body, _| *body == p.body);
                    let Counted::From(from, until) = counted else {
                        return None;
                    };
                    same_inputs_as(&p.body, &own.body).then_some((from, until, &p.body))
                })
                .collect();
            let split = |of: &dyn Fn(u64, u64) -> bool| {
                let held: Vec<CheckpointBody> = had
                    .iter()
                    .filter(|(from, until, _)| of(*from, *until))
                    .map(|(_, _, body)| (*body).clone())
                    .collect();
                majority_checkpoint(&held, list) == Majority::Split
            };
            let at = |t: u64| split(&|from, until| from <= t && t < until);
            let since = had
                .iter()
                .map(|(from, _, _)| *from)
                .filter(|t| at(*t))
                .min();
            if let Some(since) = since.filter(|_| split(&|_, _| true)) {
                out.push((*h, *w, since));
            }
        }
    }
    out
}
