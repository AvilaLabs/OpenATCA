//! The conflict probe's and the special use airspace records of a presentation frame.

use super::*;

/// Conflict probe and special use airspace alerts of the last probe cycle: the predicted losses of
/// separation and the predicted entries into a volume, each with the time left, soonest first.
pub(super) fn probe_alerts(p: &mut Presentation, frame: &RegionalFrame, now: i64) {
    use crate::probe_cycle::{AlertStatus, ProbeTarget};
    let Some(cycle) = frame.conflict_probe.as_ref() else {
        return;
    };
    let first = p.frame.alerts.len();
    for aircraft in &cycle.aircraft {
        for row in &aircraft.alerts {
            if !matches!(
                row.status,
                AlertStatus::Predicted | AlertStatus::ScheduleUnknown | AlertStatus::AlertOpen
            ) {
                continue;
            }
            let own = aircraft.key.aircraft_address;
            let (net, other, text) = match &row.target {
                ProbeTarget::Aircraft(other) => {
                    (dif::NET_CONFLICT_PROBE, other.aircraft_address, "")
                }
                ProbeTarget::Airspace { index, designation } => (
                    dif::NET_SPECIAL_USE_AIRSPACE,
                    u32::from(*index),
                    designation.as_str(),
                ),
                ProbeTarget::DeferredPairs { .. } => continue,
            };
            // The pair is not clear: conflict alert has it (OA-REG-073).
            let text = if row.status == AlertStatus::AlertOpen {
                "CA ALERT OPEN"
            } else {
                text
            };
            let mut a = alert(net, own, other, 0);
            a.start_ns = p.starts.start(net, own, other, 0, now);
            a.mark_a = own;
            if net == dif::NET_CONFLICT_PROBE {
                a.mark_b = other;
                // A planning aid: its results are listed, not alarmed (OA-DIF-014).
                a.flags &= !dif::FLAG_REQUIRED;
            }
            a.margin = row
                .time_to_loss_ms
                .and_then(|ms| i32::try_from(ms / 100).ok())
                .unwrap_or(dif::NO_MARGIN);
            set_text(&mut p.clipped_texts, &mut a.text, text);
            p.frame.alerts.push(a);
        }
    }
    // Each net's alerts are in order of the time left, the ones with none last.
    if let Some(slice) = p.frame.alerts.get_mut(first..) {
        slice.sort_by_key(|a| {
            (
                a.net,
                if a.margin == dif::NO_MARGIN {
                    i32::MAX
                } else {
                    a.margin
                },
                a.key_a,
                a.key_b,
            )
        });
    }
}
