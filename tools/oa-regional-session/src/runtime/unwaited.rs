//! The records of the entry chain that no one waits for: an entry that never reached the bridge, and
//! what the session itself does. One that the chain does not take is counted for the strip
//! (OA-AUDIT-018).

use super::RegionalRuntime;
use crate::commands;
use crate::entry_held::{Append, Mode, Record, Sink};

/// The take that waits for its second entry, if one does.
pub(crate) fn regional_pending_take(
    runtime: &RegionalRuntime,
) -> Option<oa_display::interaction::PendingTake> {
    oa_display::interaction::take_pending(&runtime.interaction)
}

/// The entry records no one waited for that the chain did not take since the session began: what
/// the strip counts as `ENTRY NOT AUDITED n` (OA-AUDIT-018). None in the replay of a log that ran
/// before they were counted.
pub fn regional_entries_unrecorded(runtime: &RegionalRuntime) -> u64 {
    if runtime.entry_rule == crate::input_log_audit::EntryRule::Before {
        return 0;
    }
    runtime.entries_unrecorded.saturating_add(
        runtime
            .pending_entries
            .as_ref()
            .map_or(0, commands::PendingEntries::unrecorded),
    )
}

/// What the strip shows of the records that are not on the chain: all of them, or none while the
/// controller has acknowledged as many as there are (OA-AUDIT-021).
pub(crate) fn regional_entries_unacknowledged(runtime: &RegionalRuntime) -> u64 {
    let unrecorded = regional_entries_unrecorded(runtime);
    if unrecorded > runtime.entries_acknowledged {
        unrecorded
    } else {
        0
    }
}

/// The controller has seen that the records counted so far are not on the chain.
pub(crate) fn regional_acknowledge_unrecorded(runtime: &mut RegionalRuntime) {
    runtime.entries_acknowledged = regional_entries_unrecorded(runtime);
}

/// Puts `event` on the entry chain, through the outbox in a session that defers its records. `None`
/// when the session keeps no chain.
pub(crate) fn regional_append_unwaited(
    runtime: &mut RegionalRuntime,
    event: oa_audit_core::Event,
) -> Option<Append> {
    let audit = runtime.entry_audit.as_mut()?;
    let mut sink = match runtime.pending_entries.as_mut() {
        Some(pending) => Sink::new(pending, Mode::End),
        None => Sink::direct(),
    };
    let appended = sink.append(audit, event, Record::Refusal);
    let lost = sink.lost();
    runtime.entries_unrecorded = runtime.entries_unrecorded.saturating_add(lost);
    Some(appended)
}

/// Appends one entry that never reached the bridge (an expired take) to the entry chain. Returns
/// the record's sequence, or `None` when the session keeps no entry chain. A record the chain does
/// not take is counted for the strip. A session that defers its records queues it instead
/// ([`regional_queue_entry`]): its chain takes no inline append, and this is refused.
pub fn regional_record_entry(
    runtime: &mut RegionalRuntime,
    record: &crate::entry_audit::EntryRecord<'_>,
) -> Result<Option<u64>, String> {
    let Some(audit) = runtime.entry_audit.as_mut() else {
        return Ok(None);
    };
    let mut unrecorded = 0;
    let recorded = commands::record_unwaited(audit, None, record, &mut unrecorded);
    runtime.entries_unrecorded = runtime
        .entries_unrecorded
        .saturating_add(u64::from(unrecorded));
    recorded.map(Some)
}

/// Queues the record of one entry that never reached the bridge (an expired take) in a session that
/// defers its records; no one waits for it. One the outbox does not take, or the flush loses, is
/// counted for the strip.
pub fn regional_queue_entry(
    runtime: &mut RegionalRuntime,
    record: &crate::entry_audit::EntryRecord<'_>,
) -> Result<(), String> {
    let (Some(audit), Some(pending)) = (
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
    ) else {
        runtime.entries_unrecorded = runtime.entries_unrecorded.saturating_add(1);
        return Err("the run does not defer entries".into());
    };
    // The table of a session that defers counts for itself.
    commands::record_unwaited(audit, Some(pending), record, &mut 0).map(|_| ())
}
