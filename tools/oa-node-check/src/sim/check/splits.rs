//! The even splits check (b) asks a node to say (shell).

use super::*;

/// Whether `member` had given `node` two claims of a comparison window that contradict by `t`, neither
/// a revision of the other. The node holds the proof then and counts the member no more (OA-NOD-030).
fn contradicted(record: &Record, node: usize, member: usize, window: u64, t: u64) -> bool {
    let got: Vec<&Received> = record
        .received
        .get(&(member, LaneKind::Compare, window))
        .into_iter()
        .flatten()
        .filter(|(to, _, _, at)| *to == node && *at <= t)
        .collect();
    got.iter().enumerate().any(|(i, (_, a, cover, _))| {
        got.iter()
            .skip(i + 1)
            .any(|(_, b, other, _)| match cover.relation(other) {
                Relation::Equal => a != b,
                Relation::Cross => true,
                Relation::Under | Relation::Over => false,
            })
    })
}

/// The healthy nodes, each with a comparison window, that held two claims of their own inputs with
/// two nodes behind each and neither with more than half: a split, which that node is to say.
/// Counted from what the node had, as the namings are: its own claim and those that reached it
/// while the window was in its memory, of the members it had no proof against when it had them. Two
/// wrong claims against two right ones are no split to say when the second right one reached no
/// healthy node in time.
pub(super) fn even_splits(
    (first_window, keep): (u64, u64),
    f: &Facts,
    record: &Record,
    windows: &[u64],
) -> Vec<(usize, u64)> {
    let list = list_least(f);
    let mut out = Vec::new();
    for w in windows {
        // A member a healthy node proved void for the window is no part of its count (the
        // naming rule), so its claim is no holder of a split here either.
        let counted: Vec<usize> = (0..f.members)
            .filter(|m| {
                !record.notices.iter().any(|(_, n, notice)| {
                    f.healthy.contains(n)
                        && matches!(notice, Notice::Voided { member, window } if member == m && window == w)
                })
            })
            .collect();
        let pubs = final_pubs(record, LaneKind::Compare, *w, &counted);
        let kept_until = kept_until_ms(first_window, keep, *w);
        for (h, own) in pubs.iter().filter(|(n, _)| f.healthy.contains(n)) {
            // The claims it had, each with its member and the time it came; its own from the start.
            let had: Vec<(usize, u64, &CheckpointBody)> = pubs
                .iter()
                .filter_map(|(n, p)| {
                    if n == h {
                        return Some((*n, 0, &p.body));
                    }
                    let got = record.received.get(&(*n, LaneKind::Compare, *w))?;
                    let came = got
                        .iter()
                        .filter(|(to, b, _, at)| to == h && *b == p.body && *at <= kept_until)
                        .map(|(_, _, _, at)| *at)
                        .min()?;
                    same_inputs_as(&p.body, &own.body).then_some((*n, came, &p.body))
                })
                .collect();
            let split = |of: &dyn Fn(usize, u64) -> bool| {
                let held: Vec<CheckpointBody> = had
                    .iter()
                    .filter(|(n, came, _)| of(*n, *came))
                    .map(|(_, _, body)| (*body).clone())
                    .collect();
                majority_checkpoint(&held, list) == Majority::Split
            };
            let at = |t: u64| {
                split(&|n, came| came <= t && (n == *h || !contradicted(record, *h, n, *w, t)))
            };
            if split(&|_, _| true) && had.iter().any(|(_, t, _)| at(*t)) {
                out.push((*h, *w));
            }
        }
    }
    out
}

/// Until when a claim of the window counts for a node: the window is in its memory so long.
pub(super) fn kept_until_ms(first_window: u64, keep: u64, window: u64) -> u64 {
    (window - first_window + 1 + keep) * (WINDOW_NS as u64 / 1_000_000)
}
