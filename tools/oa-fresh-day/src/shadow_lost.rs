//! What a sector would miss (OA-MEAS-007): the handoffs the session's center completed that our
//! record never showed completed, and the offers it published that our record never showed. SFDPS is
//! an input of the session, so these figures show that the feed's handoffs are carried, and are no
//! independent agreement.

use crate::feeds::Eram;
use crate::shadow::{callsign, unit_sector, Basis, Class, Difference, Figure, Ours, Report, Table};
use crate::shadow_unfed::unfed_class;
use std::collections::BTreeMap;

/// The record has this long after a message to show what it says.
const SHOWN_WITHIN_MS: i64 = 30_000;
/// A handoff told again inside this is the one already counted.
const AGAIN_MS: i64 = 60_000;
/// An offer this long before a completion is the offer of it.
const OFFERED_BEFORE_MS: i64 = 600_000;
/// The record is read once a second, so an offer another replaced inside this need not be in it.
const REPLACED_MS: i64 = 1_500;
/// The record is read once a second: what ended an offer inside this may have left no line of it.
const READ_MS: i64 = 1_000;

/// Why the record never showed the offer at place `at` of the flight's messages, when this copy
/// says: it was stamped older than a handoff message already received, or it was retracted, or
/// another unit took the flight, before the record could be read.
fn gone_at_once(msgs: &[&Eram], at: usize, m: &Eram, unit: &str) -> Option<Class> {
    let own = |n: &&&Eram| n.centre == m.centre && n.handoff_event != 0;
    if msgs.iter().take(at).filter(own).any(|p| p.ts_ms > m.ts_ms) {
        return Some(Class::OutOfOrder);
    }
    let next = msgs
        .iter()
        .skip(at + 1)
        .filter(own)
        .take_while(|n| n.recv_ms - m.recv_ms <= READ_MS);
    for n in next {
        match n.handoff_event {
            oa_fixm::HANDOFF_RETRACTION => return Some(Class::OfferWithdrawn),
            oa_fixm::HANDOFF_ACCEPTANCE | oa_fixm::HANDOFF_TAKE_CONTROL
                if n.accepting.is_some_and(|u| unit_sector(&u) != unit) =>
            {
                return Some(Class::OfferTaken)
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn is_offer(m: &Eram, own: [u8; 4]) -> bool {
    m.centre == own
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

/// Whether the offer of `unit` at `m` was replaced within [`REPLACED_MS`] by an offer or update of
/// the same copy naming another unit, which the record then shows.
fn replaced(msgs: &[&Eram], m: &Eram, unit: &str, lines: &[Ours]) -> bool {
    msgs.iter()
        .filter(|n| is_offer(n, m.centre) && (0..=REPLACED_MS).contains(&(n.recv_ms - m.recv_ms)))
        .filter_map(|n| n.receiving.map(|u| unit_sector(&u)))
        .filter(|next| next != unit)
        .any(|next| {
            span(lines, m.recv_ms)
                .iter()
                .any(|l| shows_offer(l, &next) || l.owner == next)
        })
}

/// Whether the record, after `t_ms`, holds a handoff from `unit`: only the unit that has the
/// aircraft offers it on, so this shows that it took it.
fn offered_on(lines: &[Ours], t_ms: i64, unit: &str) -> bool {
    span(lines, t_ms).iter().any(|l| {
        l.time_ms > t_ms && l.handoff_state != oa_flight::HO_NONE && l.handoff_from == unit
    })
}

/// Whether `unit` was counted less than [`AGAIN_MS`] before `t_ms`; counts it if not.
pub(crate) fn again(seen: &mut Vec<(String, i64)>, unit: &str, t_ms: i64) -> bool {
    let again = seen.iter().any(|(u, t)| u == unit && t_ms - *t < AGAIN_MS);
    if !again {
        seen.push((unit.to_string(), t_ms));
    }
    again
}

/// A run's session starts cold in the middle of the traffic: what it misses this long after its
/// first update is counted apart too.
const COLD_MS: i64 = 900_000;

/// Counts and lists one the record never showed, of the flight `msgs` as `lines` holds it.
fn miss(
    report: &mut Report,
    fig: &mut Figure,
    (msgs, ours): (&[&Eram], &Table),
    m: &Eram,
    unit: &str,
    cold: &mut u64,
    otherwise: Class,
) {
    let held = !span(ours.lines_of(m.gufi), m.recv_ms).is_empty();
    let class = unfed_class(msgs, m, held, ours, report).unwrap_or(otherwise);
    fig.differ(class);
    *cold += u64::from(
        report
            .updates_ms
            .is_some_and(|(first, _)| m.recv_ms < first + COLD_MS),
    );
    report.list(Difference {
        output: fig.output,
        class,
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
    let own = report.centre.feed_code();
    let (mut unseen_offer, mut onward) = (0u64, 0u64);
    let (mut cold_done, mut cold_offers) = (0u64, 0u64);
    for (gufi, msgs) in flights {
        let lines = ours.lines_of(*gufi);
        let (mut completed, mut offered) = (Vec::new(), Vec::new());
        for (i, m) in msgs.iter().enumerate() {
            if is_offer(m, own) {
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
                    let class = if replaced(msgs, m, &unit, lines) {
                        Class::OfferReplaced
                    } else {
                        gone_at_once(msgs, i, m, &unit).unwrap_or(Class::Unexplained)
                    };
                    let cold = &mut cold_offers;
                    miss(report, &mut offers, (msgs, ours), m, &unit, cold, class);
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
            if !completes || m.centre != own || again(&mut completed, &unit, m.recv_ms) {
                continue;
            }
            done.compared += 1;
            if span(lines, m.recv_ms).iter().any(|l| {
                l.owner == unit
                    || (l.handoff_state == oa_flight::HO_ACCEPTED && l.handoff_accepted == unit)
            }) {
                done.agree += 1;
            } else if offered_on(lines, m.recv_ms, &unit) {
                done.agree += 1;
                onward += 1;
            } else {
                let (cold, class) = (&mut cold_done, Class::Unexplained);
                miss(report, &mut done, (msgs, ours), m, &unit, cold, class);
            }
            let published = msgs.iter().take(i).any(|p| {
                is_offer(p, own)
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
    let first = "not shown in the first 15 minutes of the run";
    done.other.push((first, cold_done));
    done.other.push((
        "completed handoffs shown by the unit's own next offer",
        onward,
    ));
    offers.other.push((first, cold_offers));
    report.figures.extend([done, offers]);
}
