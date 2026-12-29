//! The handoff event (OA-FLT-088) and the plan status (OA-FLT-089) of a row as operations of the
//! feed, which the record takes as having happened. [`crate::row_ops`] gives those of the entry
//! rules; these turn them, and an initiation that names no transferring unit, into the feed's.
//! A track message with a controlling unit, or a handoff offered or accepted, with no plan status
//! is also a plan of state `ST_NONE` (OA-FLT-096).

use oa_fixm::{field_error, has_field, unit_code, Events, Field, HANDOFF_INITIATION};
use oa_flight::{
    op_new, Op, DOUBT_HANDOFF, OP_CANCEL, OP_COMPLETE, OP_DOUBT, OP_DROP, OP_HO_ACCEPT, OP_HO_FEED,
    OP_HO_INITIATE, OP_HO_TAKE, OP_OWNER, OP_SET_PLAN, ST_NONE,
};

/// The message source of a track message.
const TRACK_SOURCE: [u8; 2] = *b"TH";

/// The unit of a column as the message names it: zero when the field is absent or `???`.
fn named(ev: &Events, row: usize, field: Field, column: &[[u8; 8]]) -> [u8; 8] {
    column
        .get(row)
        .copied()
        .filter(|unit| has_field(ev, row, field) && unit_code(unit) != "???")
        .unwrap_or([0; 8])
}

/// Turns the row's `ops` into the feed's: its plan status and its handoff.
pub fn feed_ops(ev: &Events, row: usize, ops: &mut Vec<Op>) {
    feed_status_ops(ops);
    feed_handoff_ops(ev, row, ops);
    feed_tracked_ops(ev, row, ops);
}

/// Puts before the row's `ops` the plan of no stated status, which the record takes as the start of
/// a flight it does not hold, when the row states no plan status and is a track message with a known
/// controlling unit, or a handoff offered to or accepted by a known unit (OA-FLT-096). It goes
/// first, so that the handoff is recorded on the flight it starts.
fn feed_tracked_ops(ev: &Events, row: usize, ops: &mut Vec<Op>) {
    let track = has_field(ev, row, Field::Source) && ev.source.get(row) == Some(&TRACK_SOURCE);
    let stated = has_field(ev, row, Field::Status) || field_error(ev, row, Field::Status);
    if stated {
        return;
    }
    let starts = |op: &&Op| {
        (track && op.kind == OP_OWNER)
            || (op.kind == OP_HO_FEED && matches!(op.state, OP_HO_INITIATE | OP_HO_ACCEPT))
    };
    let Some(from) = ops.iter().find(starts) else {
        return;
    };
    let mut op = op_new(
        OP_SET_PLAN,
        from.key,
        from.centre,
        from.ts_ms,
        from.seen_ms,
        from.msg,
    );
    op.state = ST_NONE;
    op.feed = true;
    ops.insert(0, op);
}

/// Rewrites the handoff operation of the row's `ops` into `OP_HO_FEED`, with the step in `state`,
/// the transferring unit (zero when not named) in `unit_a` and the unit of the step in `unit_b`.
/// An initiation without a transferring unit makes no step of the entry rules: it is made here,
/// and the doubt the missing unit raised is taken back.
fn feed_handoff_ops(ev: &Events, row: usize, ops: &mut Vec<Op>) {
    let from = named(ev, row, Field::HandoffTransferring, &ev.xfer);
    let step = |op: &&mut Op| (OP_HO_INITIATE..=OP_HO_TAKE).contains(&op.kind);
    if let Some(op) = ops.iter_mut().find(step) {
        op.state = op.kind;
        op.kind = OP_HO_FEED;
        op.unit_a = from;
        return;
    }
    let to = named(ev, row, Field::HandoffReceiving, &ev.recv);
    let initiation = has_field(ev, row, Field::HandoffEvent)
        && ev.handoff_event.get(row) == Some(&HANDOFF_INITIATION);
    if !initiation || from != [0; 8] || to == [0; 8] {
        return;
    }
    // The missing unit raised the doubt, so the row has its doubt operation.
    let Some(at) = ops.iter().position(|op| op.kind == OP_DOUBT) else {
        return;
    };
    let Some(doubt) = ops.get_mut(at) else {
        return;
    };
    let mut op = op_new(
        OP_HO_FEED,
        doubt.key,
        doubt.centre,
        doubt.ts_ms,
        doubt.seen_ms,
        doubt.msg,
    );
    op.state = OP_HO_INITIATE;
    op.unit_b = to;
    doubt.doubt &= !DOUBT_HANDOFF;
    if doubt.doubt == 0 {
        *doubt = op;
    } else {
        ops.insert(at, op);
    }
}

/// Marks the plan status operation of the row's `ops` as the feed's.
fn feed_status_ops(ops: &mut [Op]) {
    let status = [OP_SET_PLAN, OP_COMPLETE, OP_CANCEL, OP_DROP];
    for op in ops.iter_mut().filter(|op| status.contains(&op.kind)) {
        op.feed = true;
    }
}
