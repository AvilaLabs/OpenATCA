//! The flight driver's part of the whole-NAS report.

use oa_regional_session::flight::FEED_HANDOFF_BREAKS;

use crate::whole_nas::WholeNasRun;

/// The flight driver's accounting as report lines: the counts the driver keeps for the events it
/// was given, and every operation and reason the flight table refused at least once.
pub(crate) fn flight_driver_lines(
    run: &WholeNasRun,
    f: &oa_regional_session::flight::FlightDriverReport,
) -> String {
    let a = &f.adapter;
    let mut out = format!(
        "flight driver: events seen {}, flight events {}, operations {}, applied {}, unchanged {}, flights held {}, quiet plans removed for room {}\n  refused by the adapter {} (owner change needs a take {}, accepting unit not the offered one {}, taking unit {}, failing unit {}, offer with no owner {}), feed owner changes applied {}, altitude forms not carried {}, invalid timestamps {}, source mismatch {}, event order {}, timestamp precision {}\n",
        a.events_seen, a.flight_events, f.operations, f.applied, f.unchanged, f.flights, f.silent_removals,
        a.adapter_refusals, a.owner_change_requires_take, a.accepting_unit_mismatches,
        a.taking_unit_mismatches, a.failing_unit_mismatches, a.offers_without_owner,
        a.feed_owner_changes,
        a.altitude_forms_not_carried,
        a.invalid_timestamps, a.source_mismatch_refusals, a.event_order_refusals,
        a.timestamp_precision_refusals
    );
    let mut parts = Vec::new();
    for (i, n) in f.refused_by_operation_reason.iter().enumerate() {
        if *n > 0 {
            let op = oa_flight::OP_NAMES
                .get(i / oa_flight::R_COUNT)
                .copied()
                .unwrap_or("?");
            let why = oa_flight::R_NAMES
                .get(i % oa_flight::R_COUNT)
                .copied()
                .unwrap_or("?");
            parts.push(format!("{op}: {why} {n}"));
        }
    }
    out.push_str(&format!("  refused by the table: {}\n", parts.join("; ")));
    let breaks: Vec<String> = FEED_HANDOFF_BREAKS
        .iter()
        .zip(f.feed_handoff_breaks)
        .map(|(kind, n)| format!("{kind} {n}"))
        .collect();
    out.push_str(&format!(
        "  feed handoff events applied that the entry rules would have refused: {}\n",
        breaks.join("; ")
    ));
    out.push_str(&format!(
        "  controlling units of other centres' copies of a flight, counted and not applied: {}\n",
        run.other_copy_owner_changes
    ));
    out
}
