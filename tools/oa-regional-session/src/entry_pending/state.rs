//! The table of entries that wait for their records, and the outbox behind it, as bytes
//! (OA-REG-152): a session that goes on from a state answers each waiting entry once. Every type is
//! taken apart with no `..`. Shell.

use crate::interfacility::neighbour_entry;
use oa_audit_core::{Action, Role};
use oa_display::interaction::QueuedIntent;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::{
    Body, Details, DispatchBody, Done, DropTally, EndKey, EntryState, Held, HeldCommand, Notice,
    PendingEntries, PendingEntry, Queued, MAX_DISPLAY, MAX_LONG_BOXES, MAX_OUTBOX,
    MAX_PENDING_ENTRIES,
};
use crate::entry_outcome::{unapplied_decode, unapplied_encode};
use crate::input::{OperatorCommand, RouteTexts};
use crate::input_log_audit::EntryRule;
use crate::input_log_codec::{
    decode_event, decode_identity, decode_intent, decode_stamp, encode_event, encode_identity,
    encode_intent, encode_stamp,
};
use crate::input_log_codec_ext as ext;
use crate::input_log_more::{get_prior, put_prior};
use crate::signin::SignInReceipt;
use crate::state_column::{
    column_decode, option_decode, option_encode, text_decode, text_encode, MAX_ENTRY_TEXT,
};
use oa_relief::signin::{preferences_decode, preferences_encode};

/// The one word a sign-in receipt names a setting with that the scope could not take.
const NOT_APPLIED: &str = "PROFILE";

const ACTIONS: [Action; 14] = [
    Action::Verify,
    Action::MigrationFlip,
    Action::MigrationRollback,
    Action::AdaptationIssue,
    Action::Certification,
    Action::QuarantineRelease,
    Action::VulnerabilityIntake,
    Action::VulnerabilityDisposition,
    Action::RunwayAssignment,
    Action::AlertAcknowledge,
    Action::ControllerEntry,
    Action::ChainGap,
    Action::SessionChange,
    Action::OfflineTool,
];

const ROLES: [Role; 3] = [Role::Monitor, Role::Operate, Role::Configure];

/// Why the writer refuses a command it has no bytes for.
type Unwritten = &'static str;

const UNWRITTEN: Unwritten = "waiting entries";

fn dispatch_encode(body: &DispatchBody, enc: &mut Enc) -> Result<(), Unwritten> {
    let DispatchBody {
        event,
        request,
        head,
        stamp,
        preview,
        new_value,
        effective,
        cutoff_ms,
    } = body;
    // An operator entry names no route text.
    encode_event(enc, event, &RouteTexts::new()).map_err(|_| UNWRITTEN)?;
    let OperatorCommand {
        plan_id,
        target_generation,
        view_sequence,
        actor_unit,
        intent,
    } = request;
    enc.raw(plan_id);
    enc.u32(*target_generation);
    enc.u32(*view_sequence);
    enc.u32(*actor_unit);
    encode_intent(enc, intent);
    let QueuedIntent {
        identity,
        source_view_sequence,
        input_sequence,
        target_generation,
        source_time_micros,
        intent,
        prior,
    } = head;
    encode_identity(enc, identity);
    enc.u32(*source_view_sequence);
    enc.u32(*input_sequence);
    enc.u32(*target_generation);
    enc.u64(*source_time_micros);
    encode_intent(enc, intent);
    put_prior(enc, Some(*prior));
    encode_stamp(enc, *stamp);
    text_encode(enc, preview);
    put_prior(enc, *new_value);
    encode_intent(enc, effective);
    enc.i64(*cutoff_ms);
    Ok(())
}

fn dispatch_decode(dec: &mut Dec<'_>) -> Result<DispatchBody, CodecError> {
    Ok(DispatchBody {
        event: decode_event(dec, &mut RouteTexts::new())?,
        request: OperatorCommand {
            plan_id: dec.arr()?,
            target_generation: dec.u32()?,
            view_sequence: dec.u32()?,
            actor_unit: dec.u32()?,
            intent: decode_intent(dec)?,
        },
        head: QueuedIntent {
            identity: decode_identity(dec)?,
            source_view_sequence: dec.u32()?,
            input_sequence: dec.u32()?,
            target_generation: dec.u32()?,
            source_time_micros: dec.u64()?,
            intent: decode_intent(dec)?,
            prior: get_prior(dec)?.ok_or(CodecError::BadValue("pending_entries.prior"))?,
        },
        stamp: decode_stamp(dec)?,
        preview: text_decode(dec, MAX_ENTRY_TEXT, "preview")?,
        new_value: get_prior(dec)?,
        effective: decode_intent(dec)?,
        cutoff_ms: dec.i64()?,
    })
}

/// A held command, in the bytes the input log carries it in.
fn command_encode(command: &HeldCommand, enc: &mut Enc) -> Result<(), Unwritten> {
    let written = |result: Result<(), CodecError>| result.map_err(|_| UNWRITTEN);
    match command {
        HeldCommand::Alert(command) => {
            enc.u8(0);
            written(ext::encode_alert_command(enc, command))?;
        }
        HeldCommand::Hold(command) => {
            enc.u8(1);
            ext::encode_hold_command(enc, command);
        }
        HeldCommand::Sector(command) => {
            enc.u8(2);
            written(ext::encode_sector_command(enc, command))?;
        }
        HeldCommand::Sua(command) => {
            enc.u8(3);
            ext::encode_sua_command(enc, command);
        }
        HeldCommand::SignIn(command) => {
            enc.u8(4);
            ext::encode_signin_command(enc, command);
        }
        HeldCommand::View(command) => {
            enc.u8(5);
            ext::encode_view_command(enc, command);
        }
        HeldCommand::Track(command) => {
            enc.u8(6);
            ext::encode_track_command(enc, command);
        }
        HeldCommand::Neighbour(command) => {
            enc.u8(7);
            neighbour_entry::encode(enc, command);
        }
    }
    Ok(())
}

fn command_decode(dec: &mut Dec<'_>) -> Result<HeldCommand, CodecError> {
    Ok(match dec.u8()? {
        0 => HeldCommand::Alert(ext::decode_alert_command(dec)?),
        1 => HeldCommand::Hold(ext::decode_hold_command(dec)?),
        2 => HeldCommand::Sector(ext::decode_sector_command(dec)?),
        3 => HeldCommand::Sua(ext::decode_sua_command(dec)?),
        4 => HeldCommand::SignIn(ext::decode_signin_command(dec)?),
        5 => HeldCommand::View(ext::decode_view_command(dec)?),
        6 => HeldCommand::Track(ext::decode_track_command(dec)?),
        7 => HeldCommand::Neighbour(neighbour_entry::decode(dec)?),
        tag => return Err(CodecError::UnknownTag("held command", tag)),
    })
}

fn end_encode(enc: &mut Enc, end: EndKey) {
    let (gufi, address, from, to) = end;
    enc.u128(gufi);
    enc.u32(address);
    enc.raw(&from);
    enc.raw(&to);
}

fn end_decode(dec: &mut Dec<'_>) -> Result<EndKey, CodecError> {
    Ok((dec.u128()?, dec.u32()?, dec.arr()?, dec.arr()?))
}

fn queued_encode(enc: &mut Enc, row: &Queued) {
    let Queued {
        principal,
        role,
        action,
        time_ns,
        target_len,
        target,
        details,
        ticket,
        end,
    } = row;
    enc.u64(*principal);
    enc.u8(*role as u8);
    enc.u8(*action as u8);
    enc.u64(*time_ns);
    enc.u8(*target_len);
    enc.raw(target);
    let text = details.as_slice();
    enc.usize(text.len());
    enc.raw(text);
    option_encode(enc, *ticket, Enc::u64);
    option_encode(enc, *end, end_encode);
}

fn queued_decode(dec: &mut Dec<'_>) -> Result<Queued, CodecError> {
    let bad = CodecError::BadValue("pending_entries.record");
    let principal = dec.u64()?;
    let tag = dec.u8()?;
    let role = ROLES.into_iter().find(|r| *r as u8 == tag).ok_or(bad)?;
    let tag = dec.u8()?;
    let action = ACTIONS.into_iter().find(|a| *a as u8 == tag).ok_or(bad)?;
    let time_ns = dec.u64()?;
    let target_len = dec.u8()?;
    let target = dec.arr()?;
    let len = dec.usize()?;
    refuse_unless(
        usize::from(target_len) <= oa_audit_core::TARGET_CAPACITY
            && len <= oa_audit_core::DETAILS_CAPACITY,
        "pending_entries.record",
    )?;
    Ok(Queued {
        principal,
        role,
        action,
        time_ns,
        target_len,
        target,
        details: Details::of(dec.rest(len)?),
        ticket: option_decode(dec, Dec::u64)?,
        end: option_decode(dec, end_decode)?,
    })
}

fn entry_encode(enc: &mut Enc, entry: &PendingEntry) -> Result<(), Unwritten> {
    let PendingEntry {
        ticket,
        state,
        record_abs,
        body,
    } = entry;
    enc.u64(*ticket);
    option_encode(
        enc,
        match state {
            EntryState::Admitted => None,
            EntryState::Recorded { sequence } => Some(*sequence),
        },
        Enc::u64,
    );
    enc.u64(*record_abs);
    match body {
        Body::Dispatch(body) => {
            enc.u8(0);
            dispatch_encode(body, enc)?;
        }
        Body::Held(held) => {
            let Held { command, plan } = held.as_ref();
            enc.u8(1);
            command_encode(command, enc)?;
            option_encode(enc, plan.as_ref(), queued_encode);
        }
    }
    Ok(())
}

fn entry_decode(dec: &mut Dec<'_>) -> Result<PendingEntry, CodecError> {
    Ok(PendingEntry {
        ticket: dec.u64()?,
        state: option_decode(dec, Dec::u64)?.map_or(EntryState::Admitted, |sequence| {
            EntryState::Recorded { sequence }
        }),
        record_abs: dec.u64()?,
        body: match dec.u8()? {
            0 => Body::Dispatch(dispatch_decode(dec)?),
            1 => Body::Held(Box::new(Held {
                command: command_decode(dec)?,
                plan: option_decode(dec, queued_decode)?,
            })),
            tag => return Err(CodecError::UnknownTag("entry body", tag)),
        },
    })
}

fn receipt_encode(enc: &mut Enc, receipt: &SignInReceipt) -> Result<(), Unwritten> {
    let SignInReceipt {
        audit_sequence,
        outgoing,
        incoming,
        saved,
        not_applied,
        brightness_pct,
    } = receipt;
    if not_applied.iter().any(|word| *word != NOT_APPLIED) {
        return Err(UNWRITTEN);
    }
    enc.u64(*audit_sequence);
    option_encode(enc, *outgoing, |e, name| e.raw(&name));
    option_encode(enc, *incoming, |e, name| e.raw(&name));
    option_encode(enc, *saved, |e, prefs| preferences_encode(prefs, e));
    enc.bool(!not_applied.is_empty());
    option_encode(enc, *brightness_pct, Enc::u8);
    Ok(())
}

fn receipt_decode(dec: &mut Dec<'_>) -> Result<SignInReceipt, CodecError> {
    Ok(SignInReceipt {
        audit_sequence: dec.u64()?,
        outgoing: option_decode(dec, |d| d.arr::<8>())?,
        incoming: option_decode(dec, |d| d.arr::<8>())?,
        saved: option_decode(dec, preferences_decode)?,
        not_applied: if dec.bool()? {
            vec![NOT_APPLIED]
        } else {
            Vec::new()
        },
        brightness_pct: option_decode(dec, Dec::u8)?,
    })
}

/// What the loop has not yet taken to show: the texts, and the receipts of sign-ins.
fn shown_encode(enc: &mut Enc, texts: &[(u64, String)], done: &Done) -> Result<(), Unwritten> {
    enc.usize(texts.len());
    for (ticket, text) in texts {
        enc.u64(*ticket);
        text_encode(enc, text);
    }
    enc.usize(done.0.len());
    for (ticket, receipt) in &done.0 {
        enc.u64(*ticket);
        receipt_encode(enc, receipt)?;
    }
    Ok(())
}

/// Appends the table. `Err` names what it holds that is not written; `enc` is then not to be used.
pub(crate) fn pending_encode(pending: &PendingEntries, enc: &mut Enc) -> Result<(), Unwritten> {
    let PendingEntries {
        rows,
        next_ticket,
        outbox,
        flushed,
        ends_recorded,
        tally,
        // Set by the live session just before the flush that takes them
        // (`regional_note_receipts`, then `regional_flush_chain`).
        receipts: _,
        notices,
        ends_lost,
        unrecorded,
        rule,
        display,
        done,
        unapplied,
    } = pending;
    enc.u64(*next_ticket);
    enc.usize(rows.len());
    for entry in rows {
        entry_encode(enc, entry)?;
    }
    enc.usize(outbox.len());
    for row in outbox {
        queued_encode(enc, row);
    }
    enc.u64(*flushed);
    enc.usize(ends_recorded.len());
    for end in ends_recorded {
        end_encode(enc, *end);
    }
    option_encode(enc, *tally, |e, tally| {
        let DropTally {
            bind_abs,
            lost,
            first_ns,
            last_ns,
        } = tally;
        e.u64(bind_abs);
        e.u64(lost);
        e.u64(first_ns);
        e.u64(last_ns);
    });
    enc.usize(notices.len());
    for Notice { ticket, text, end } in notices {
        enc.u64(*ticket);
        text_encode(enc, text);
        enc.bool(*end);
    }
    enc.u32(*ends_lost);
    enc.u64(*unrecorded);
    enc.bool(*rule == EntryRule::Before);
    shown_encode(enc, &display.0, done)?;
    unapplied_encode(unapplied, enc);
    Ok(())
}

/// Reads into `pending`, the empty table of a session that defers its entries, what
/// [`pending_encode`] wrote. After a refusal the table is not to be used.
pub(crate) fn pending_decode(
    pending: &mut PendingEntries,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    pending.next_ticket = dec.u64()?;
    let waiting = 0..=MAX_PENDING_ENTRIES;
    let queued = 0..=MAX_OUTBOX;
    column_decode(
        dec,
        &mut pending.rows,
        waiting.clone(),
        "pending_entries.rows",
        entry_decode,
    )?;
    // Entries are kept in the order admitted, each under a ticket of its own.
    let ordered = pending
        .rows
        .windows(2)
        .all(|pair| matches!(pair, [a, b] if a.ticket < b.ticket));
    let given = pending
        .rows
        .iter()
        .all(|row| row.ticket < pending.next_ticket);
    refuse_unless(ordered && given, "pending_entries.rows")?;
    let outbox = &mut pending.outbox;
    column_decode(
        dec,
        outbox,
        queued.clone(),
        "pending_entries.outbox",
        queued_decode,
    )?;
    let long_rows = pending.outbox.iter().filter(|row| row.is_long()).count();
    let long_plans = pending
        .rows
        .iter()
        .filter(|row| {
            matches!(&row.body, Body::Held(held) if held.plan.as_ref().is_some_and(Queued::is_long))
        })
        .count();
    refuse_unless(
        long_rows.saturating_add(long_plans) <= MAX_LONG_BOXES,
        "pending_entries.outbox",
    )?;
    pending.flushed = dec.u64()?;
    let ends = &mut pending.ends_recorded;
    column_decode(
        dec,
        ends,
        queued,
        "pending_entries.ends_recorded",
        end_decode,
    )?;
    pending.tally = option_decode(dec, |d| {
        Ok(DropTally {
            bind_abs: d.u64()?,
            lost: d.u64()?,
            first_ns: d.u64()?,
            last_ns: d.u64()?,
        })
    })?;
    column_decode(
        dec,
        &mut pending.notices,
        waiting,
        "pending_entries.notices",
        |d| {
            Ok(Notice {
                ticket: d.u64()?,
                text: text_decode(d, MAX_ENTRY_TEXT, "tally.text")?,
                end: d.bool()?,
            })
        },
    )?;
    pending.ends_lost = dec.u32()?;
    pending.unrecorded = dec.u64()?;
    pending.rule = if dec.bool()? {
        EntryRule::Before
    } else {
        EntryRule::Now
    };
    pending.receipts = None;
    let shown = 0..=MAX_DISPLAY;
    column_decode(
        dec,
        &mut pending.display.0,
        shown.clone(),
        "pending_entries.display",
        |d| Ok((d.u64()?, text_decode(d, MAX_ENTRY_TEXT, "tally.lines")?)),
    )?;
    let done = &mut pending.done.0;
    column_decode(dec, done, shown, "pending_entries.done", |d| {
        Ok((d.u64()?, Box::new(receipt_decode(d)?)))
    })?;
    unapplied_decode(&mut pending.unapplied, dec)
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
