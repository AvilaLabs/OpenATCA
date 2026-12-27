//! What a sector would see at a handoff (OA-MEAS-007): of the offers and completed handoffs the
//! session's center published for a flight with a track in the area, whether the run had drawn the
//! flight's full block with its data on a track at that time, a block without them, or none. The
//! record's own handoff figures say what the flight table held; these say what was on the scope.

use crate::feeds::{AdsbTimes, Eram};
use crate::judges::Drawn;
use crate::shadow::{unit_sector, Table};
use crate::shadow_lost::{again, is_offer};
use std::collections::HashMap;
use std::fmt::Write;

/// An aircraft report this close to the time gives its flight a track in the area.
const TRACK_WITHIN_MS: i64 = 10_000;
/// A block drawn from this long after the message counts: the scope is drawn once a second.
const SHOWN_WITHIN_MS: i64 = 2_000;

/// The lines of `judged.txt`: for offers and for completed handoffs, those of a flight with a
/// track at the time, and of those how many had the full block, a limited one or none, from the
/// blocks as the frames made them. `window` is the run's, ms.
pub fn handoffs_on_scope(
    drawn: &[Drawn],
    rows: &[Eram],
    table: &Table,
    adsb: &AdsbTimes,
    (own, window): ([u8; 4], (i64, i64)),
) -> String {
    // The times of each flight's full blocks, then of its limited ones.
    let mut spans: [HashMap<u128, Vec<(i64, i64)>>; 2] = Default::default();
    for d in drawn {
        let of = match d.kind.as_str() {
            "own-full" | "rest-full" => &mut spans[0],
            "own-limited" | "rest-limited" => &mut spans[1],
            _ => continue,
        };
        of.entry(d.gufi).or_default().push((d.first_ms, d.last_ms));
    }
    // Offers, then completions: of each, those with a track, and of those the full, the limited
    // and the rest.
    let mut counts = [[0u64; 4]; 2];
    let mut seen: HashMap<(u128, usize), Vec<(String, i64)>> = HashMap::new();
    for m in rows {
        let completes = matches!(
            m.handoff_event,
            oa_fixm::HANDOFF_ACCEPTANCE | oa_fixm::HANDOFF_TAKE_CONTROL
        );
        let (kind, unit) = if is_offer(m, own) {
            (0, m.receiving)
        } else if completes && m.centre == own {
            (1, m.accepting)
        } else {
            continue;
        };
        let Some(unit) = unit.map(|u| unit_sector(&u)) else {
            continue;
        };
        let t = m.recv_ms;
        if !(window.0..=window.1).contains(&t)
            || again(seen.entry((m.gufi, kind)).or_default(), &unit, t)
        {
            continue;
        }
        let reports = table
            .at(m.gufi, t)
            .and_then(|l| l.addr)
            .and_then(|addr| adsb.all.get(&addr));
        let tracked =
            reports.is_some_and(|times| times.iter().any(|at| (at - t).abs() <= TRACK_WITHIN_MS));
        if !tracked {
            continue;
        }
        let at_t = |spans: &HashMap<u128, Vec<(i64, i64)>>| {
            spans.get(&m.gufi).is_some_and(|of| {
                of.iter()
                    .any(|&(first, last)| first <= t + SHOWN_WITHIN_MS && last >= t)
            })
        };
        let shown = spans.iter().position(at_t).unwrap_or(2);
        if let Some(count) = counts.get_mut(kind) {
            count[0] += 1;
            if let Some(of) = count.get_mut(shown + 1) {
                *of += 1;
            }
        }
    }
    let mut out = String::new();
    for (name, [tracked, full, limited, none]) in ["offer", "completion"].iter().zip(counts) {
        let _ = writeln!(
            out,
            "handoff {name}\twith a track in the area\t{tracked}\tfull block with its data\t{full}\
             \tlimited block\t{limited}\tno block of the flight\t{none}"
        );
    }
    out
}

#[cfg(test)]
#[path = "shadow_scope_tests.rs"]
mod tests;
