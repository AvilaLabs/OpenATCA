//! The handoff event of a row as one operation of the feed (OA-FLT-088), which the record takes as
//! having happened. [`crate::row_ops`] gives the steps of the entry rules; this turns that step, or
//! an initiation that names no transferring unit, into the feed's.

use oa_fixm::{has_field, unit_code, Events, Field, HANDOFF_INITIATION};
use oa_flight::{op_new, Op, DOUBT_HANDOFF, OP_DOUBT, OP_HO_FEED, OP_HO_INITIATE, OP_HO_TAKE};

/// The unit of a column as the message names it: zero when the field is absent or `???`.
fn named(ev: &Events, row: usize, field: Field, column: &[[u8; 8]]) -> [u8; 8] {
    column
        .get(row)
        .copied()
        .filter(|unit| has_field(ev, row, field) && unit_code(unit) != "???")
        .unwrap_or([0; 8])
}

/// Rewrites the handoff operation of the row's `ops` into `OP_HO_FEED`, with the step in `state`,
/// the transferring unit (zero when not named) in `unit_a` and the unit of the step in `unit_b`.
/// An initiation without a transferring unit makes no step of the entry rules: it is made here,
/// and the doubt the missing unit raised is taken back.
pub fn feed_handoff_ops(ev: &Events, row: usize, ops: &mut Vec<Op>) {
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
