//! The rest of what a later cutoff reads of the runtime, as bytes (OA-REG-152): the quarantine
//! queue, the rows set aside and their strip line, the counts of refusals and of the probe, what
//! the log and the host said, the console text, the mode and the probe's legs.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_quarantine::{queue_state_decode, queue_state_encode};

use crate::host_faults::{host_faults_decode, host_faults_encode};
use crate::input_log_codec_ext::{decode_input_error, encode_input_error};
use crate::probe_cycle::state::{probe_legs_decode, probe_legs_encode};
use crate::runtime::{RegionalRuntime, RejectedRow, MAX_OPERATOR_CONSOLE_BYTES, MAX_REJECTED_ROWS};
use crate::session::CutoffAudit;
use crate::state_column::{
    column_decode, column_encode, option_decode, option_encode, text_decode, text_encode,
    MAX_ENTRY_TEXT,
};
use crate::training::{session_state_decode, session_state_encode};

/// The bytes of this part, made before anything is appended; `Err` names what has none.
pub(super) fn other_state_bytes(runtime: &RegionalRuntime) -> Result<Enc, &'static str> {
    let mut enc = Enc::new();
    let e = &mut enc;
    e.bool(runtime.failed);
    session_state_encode(&runtime.session, e);
    queue_state_encode(&runtime.quarantine_queue, e);
    column_encode(e, &runtime.rejected_rows, |e, row| {
        let RejectedRow { line, kind } = row;
        e.u64(line);
        encode_input_error(e, kind);
    });
    e.u64(runtime.rejected_rows_unlisted);
    option_encode(e, runtime.pending_row_first.as_deref(), text_encode);
    e.u64(runtime.pending_row_count);
    e.u64(runtime.over_budget_refusals);
    e.u32(runtime.probe_pairs_not_evaluated);
    let crate::runtime::PhaseCandidateTotals {
        total,
        audit_retained,
        dropped,
    } = runtime.phase_candidate_totals;
    let CutoffAudit {
        measurement_events,
        clear_events,
        non_applicable_phase_events,
        non_applicable_phase_audit_retained,
        non_applicable_phase_dropped,
    } = runtime.last_cutoff_audit;
    for count in [
        total,
        audit_retained,
        dropped,
        measurement_events,
        clear_events,
        non_applicable_phase_events,
        non_applicable_phase_audit_retained,
        non_applicable_phase_dropped,
    ] {
        e.u64(count);
    }
    option_encode(e, runtime.log_stopped, Enc::u64);
    option_encode(e, runtime.log_on_disk, Enc::i64);
    option_encode(e, runtime.log_behind, Enc::u32);
    host_faults_encode(&runtime.host_faults, e);
    text_encode(e, &runtime.console_text);
    let probe = runtime
        .probe_workspace
        .lock()
        .map_err(|_| "probe_workspace")?;
    probe_legs_encode(&probe, e);
    Ok(enc)
}

fn row_decode(dec: &mut Dec<'_>) -> Result<RejectedRow, CodecError> {
    Ok(RejectedRow {
        line: dec.u64()?,
        kind: decode_input_error(dec)?,
    })
}

/// Reads into `runtime` what [`other_state_bytes`] made.
pub(super) fn other_state_decode(
    runtime: &mut RegionalRuntime,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    runtime.failed = dec.bool()?;
    session_state_decode(&mut runtime.session, dec)?;
    queue_state_decode(&mut runtime.quarantine_queue, dec)?;
    column_decode(
        dec,
        &mut runtime.rejected_rows,
        0..=MAX_REJECTED_ROWS,
        "rejected_rows",
        row_decode,
    )?;
    runtime.rejected_rows_unlisted = dec.u64()?;
    runtime.pending_row_first =
        option_decode(dec, |d| text_decode(d, MAX_ENTRY_TEXT, "pending_row_first"))?;
    runtime.pending_row_count = dec.u64()?;
    runtime.over_budget_refusals = dec.u64()?;
    runtime.probe_pairs_not_evaluated = dec.u32()?;
    let totals = &mut runtime.phase_candidate_totals;
    let audit = &mut runtime.last_cutoff_audit;
    for count in [
        &mut totals.total,
        &mut totals.audit_retained,
        &mut totals.dropped,
        &mut audit.measurement_events,
        &mut audit.clear_events,
        &mut audit.non_applicable_phase_events,
        &mut audit.non_applicable_phase_audit_retained,
        &mut audit.non_applicable_phase_dropped,
    ] {
        *count = dec.u64()?;
    }
    runtime.log_stopped = option_decode(dec, Dec::u64)?;
    runtime.log_on_disk = option_decode(dec, Dec::i64)?;
    runtime.log_behind = option_decode(dec, Dec::u32)?;
    runtime.host_faults = host_faults_decode(dec)?;
    let text = text_decode(dec, MAX_ENTRY_TEXT, "console_text")?;
    refuse_unless(text.len() <= MAX_OPERATOR_CONSOLE_BYTES, "console_text")?;
    runtime.console_text.clear();
    runtime.console_text.push_str(&text);
    let mut probe = runtime
        .probe_workspace
        .lock()
        .map_err(|_| CodecError::BadValue("probe_workspace"))?;
    probe_legs_decode(&mut probe, dec)
}

#[cfg(test)]
#[path = "other_state_tests.rs"]
mod tests;
