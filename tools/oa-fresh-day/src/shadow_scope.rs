//! What a sector would see at a handoff (OA-MEAS-007): of the offers and completed handoffs the
//! session's center published for a flight with a track in the area, whether the run had drawn the
//! flight's block on a track, with its data, at that time. The record's own handoff figures say
//! what the flight table held; these say what was on the scope.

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
/// track at the time, and of those the ones with the block drawn. `window` is the run's, ms.
pub fn handoffs_on_scope(
    drawn: &[Drawn],
    rows: &[Eram],
    table: &Table,
    adsb: &AdsbTimes,
    (own, window): ([u8; 4], (i64, i64)),
) -> String {
    let mut spans: HashMap<u128, Vec<(i64, i64)>> = HashMap::new();
    for d in drawn.iter().filter(|d| d.kind == "drawn") {
        spans
            .entry(d.gufi)
            .or_default()
            .push((d.first_ms, d.last_ms));
    }
    // Offers, then completions: of each, those with a track and those drawn.
    let mut counts = [(0u64, 0u64); 2];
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
        let shown = spans.get(&m.gufi).is_some_and(|of| {
            of.iter()
                .any(|&(first, last)| first <= t + SHOWN_WITHIN_MS && last >= t)
        });
        if let Some(count) = counts.get_mut(kind) {
            count.0 += 1;
            count.1 += u64::from(shown);
        }
    }
    let mut out = String::new();
    for (name, (tracked, shown)) in ["offer", "completion"].iter().zip(counts) {
        let _ = writeln!(
            out,
            "handoff {name}\twith a track in the area\t{tracked}\tblock drawn with its data\t{shown}"
        );
    }
    out
}

#[cfg(test)]
#[path = "shadow_scope_tests.rs"]
mod tests;
