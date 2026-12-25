//! What a sector would miss (OA-MEAS-007): the handoffs the session's center completed that our
//! record never showed completed, and the offers it published that our record never showed. SFDPS is
//! an input of the session, so these figures show that the feed's handoffs are carried, and are no
//! independent agreement.

use crate::feeds::Eram;
use crate::shadow::{
    callsign, unit_sector, Basis, Class, Difference, Figure, Ours, Report, Table, CENTRE,
};
use std::collections::BTreeMap;

/// The record has this long after a message to show what it says.
const SHOWN_WITHIN_MS: i64 = 30_000;
/// A handoff told again inside this is the one already counted.
const AGAIN_MS: i64 = 60_000;
/// An offer this long before a completion is the offer of it.
const OFFERED_BEFORE_MS: i64 = 600_000;

fn is_offer(m: &Eram) -> bool {
    m.centre == CENTRE
        && matches!(
            m.handoff_event,
            oa_fixm::HANDOFF_INITIATION | oa_fixm::HANDOFF_UPDATE
        )
}

fn shows_offer(l: &Ours, unit: &str) -> bool {
    (l.handoff_state == oa_flight::HO_OFFERED && l.handoff_to == unit)
        || (l.handoff_state == oa_flight::HO_ACCEPTED && l.handoff_accepted == unit)
}

/// What the record held at `t_ms` and every line until [`SHOWN_WITHIN_MS`] later.
fn span(lines: &[Ours], t_ms: i64) -> &[Ours] {
    let from = lines.partition_point(|l| l.time_ms <= t_ms);
    let to = lines.partition_point(|l| l.time_ms <= t_ms + SHOWN_WITHIN_MS);
    lines.get(from.saturating_sub(1)..to).unwrap_or(&[])
}

/// Whether `unit` was counted less than [`AGAIN_MS`] before `t_ms`; counts it if not.
fn again(seen: &mut Vec<(String, i64)>, unit: &str, t_ms: i64) -> bool {
    let again = seen.iter().any(|(u, t)| u == unit && t_ms - *t < AGAIN_MS);
    if !again {
        seen.push((unit.to_string(), t_ms));
    }
    again
}

fn miss(report: &mut Report, fig: &mut Figure, m: &Eram, unit: &str) {
    fig.differ(Class::Unexplained);
    report.list(Difference {
        output: fig.output,
        class: Class::Unexplained,
        time_ms: m.recv_ms,
        key: format!("{:032x} {}", m.gufi, callsign(&m.callsign)),
        detail: format!("event {} unit {unit}", m.handoff_event),
    });
}

/// The two figures, over the messages of each flight in the order received.
pub(crate) fn lost_handoffs(
    flights: &BTreeMap<u128, Vec<&Eram>>,
    ours: &Table,
    report: &mut Report,
) {
    let mut done = Figure::new(
        "handoffs the center completed, in our record within 30 s",
        Basis::Consistency,
    );
    let mut offers = Figure::new(
        "handoff offers the center published, shown by our record within 30 s",
        Basis::Consistency,
    );
    let mut unseen_offer = 0u64;
    for (gufi, msgs) in flights {
        let lines = ours.lines_of(*gufi);
        let (mut completed, mut offered) = (Vec::new(), Vec::new());
        for (i, m) in msgs.iter().enumerate() {
            if is_offer(m) {
                let Some(unit) = m.receiving.map(|u| unit_sector(&u)) else {
                    continue;
                };
                if again(&mut offered, &unit, m.recv_ms) {
                    continue;
                }
                offers.compared += 1;
                if span(lines, m.recv_ms)
                    .iter()
                    .any(|l| shows_offer(l, &unit) || l.owner == unit)
                {
                    offers.agree += 1;
                } else {
                    miss(report, &mut offers, m, &unit);
                }
                continue;
            }
            let completes = matches!(
                m.handoff_event,
                oa_fixm::HANDOFF_ACCEPTANCE | oa_fixm::HANDOFF_TAKE_CONTROL
            );
            let Some(unit) = m.accepting.map(|u| unit_sector(&u)) else {
                continue;
            };
            if !completes || m.centre != CENTRE || again(&mut completed, &unit, m.recv_ms) {
                continue;
            }
            done.compared += 1;
            if span(lines, m.recv_ms).iter().any(|l| {
                l.owner == unit
                    || (l.handoff_state == oa_flight::HO_ACCEPTED && l.handoff_accepted == unit)
            }) {
                done.agree += 1;
            } else {
                miss(report, &mut done, m, &unit);
            }
            let published = msgs.iter().take(i).any(|p| {
                is_offer(p)
                    && p.receiving.map(|u| unit_sector(&u)).as_ref() == Some(&unit)
                    && m.recv_ms - p.recv_ms < OFFERED_BEFORE_MS
            });
            let shown = lines.iter().any(|l| {
                l.time_ms > m.recv_ms - OFFERED_BEFORE_MS
                    && l.time_ms <= m.recv_ms + SHOWN_WITHIN_MS
                    && shows_offer(l, &unit)
            });
            unseen_offer += u64::from(published && !shown);
        }
    }
    done.other.push((
        "completed handoffs whose published offer our record never showed",
        unseen_offer,
    ));
    report.figures.extend([done, offers]);
}
