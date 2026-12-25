//! A handoff event of the feed (OA-FLT-088). It says what has happened at another center, so it
//! sets the handoff; the rules for entries, which may refuse a step, do not read it.

use crate::apply::{gate, stamp_of, Gate};
use crate::types::{
    FlightTable, Op, F_HANDOFF, F_OWNER, HO_ACCEPTED, HO_NONE, HO_OFFERED, OP_HO_ACCEPT,
    OP_HO_FAIL, OP_HO_INITIATE, OP_HO_RETRACT, OP_HO_TAKE, OP_HO_UPDATE, R_BAD_VALUE,
    R_HANDOFF_PENDING, R_NO_HANDOFF, R_SAME_STAMP_DIFFERENT, R_STALE, R_UNKNOWN_FLIGHT,
};

/// The order of the steps: at one time a later step replaces an earlier one.
fn rank(step: u8) -> u8 {
    match step {
        OP_HO_INITIATE => 1,
        OP_HO_UPDATE => 2,
        OP_HO_ACCEPT => 3,
        _ => 4,
    }
}

pub(crate) fn feed_handoff_op(
    t: &mut FlightTable,
    slot: u32,
    op: &Op,
    avail: i64,
) -> Result<bool, u8> {
    let f = *t.flights.get(slot as usize).ok_or(R_UNKNOWN_FLIGHT)?;
    let step = op.state;
    let pending = f.ho_state != HO_NONE;
    // A handoff an entry offered or accepted is not the feed's to change.
    if pending && f.ho_fed == 0 {
        return Err(R_HANDOFF_PENDING);
    }
    let ends = matches!(step, OP_HO_RETRACT | OP_HO_FAIL);
    if !ends && op.unit_b == [0; 8] {
        return Err(R_BAD_VALUE);
    }
    // The unit a new handoff is from: the one named, else the owner, else unknown (zero).
    let from = if op.unit_a == [0; 8] {
        f.owner
    } else {
        op.unit_a
    };
    let offer = (HO_OFFERED, from, op.unit_b, [0; 8]);
    let none = (HO_NONE, [0; 8], [0; 8], [0; 8]);
    let mut owner = f.owner;
    let ho = match step {
        OP_HO_INITIATE => offer,
        OP_HO_UPDATE if f.ho_state == HO_OFFERED => (HO_OFFERED, f.ho_from, op.unit_b, [0; 8]),
        OP_HO_UPDATE => offer,
        OP_HO_ACCEPT if f.owner == op.unit_b => none,
        OP_HO_ACCEPT => {
            let from = if pending { f.ho_from } else { from };
            (HO_ACCEPTED, from, op.unit_b, op.unit_b)
        }
        OP_HO_RETRACT | OP_HO_FAIL if pending => none,
        OP_HO_RETRACT | OP_HO_FAIL => return Err(R_NO_HANDOFF),
        OP_HO_TAKE => {
            owner = op.unit_b;
            none
        }
        _ => return Err(R_BAD_VALUE),
    };
    if ho == (f.ho_state, f.ho_from, f.ho_to, f.ho_accepted_by) && owner == f.owner {
        return Ok(false);
    }
    let held = f.stamps.get(F_HANDOFF).ok_or(R_BAD_VALUE)?;
    if held.avail_ms != 0 {
        if op.ts_ms < held.ts_ms {
            return Err(R_STALE);
        }
        let later = f.ho_fed != 0 && rank(step) > rank(f.ho_fed);
        if op.ts_ms == held.ts_ms && op.msg != held.msg && !later {
            return Err(R_SAME_STAMP_DIFFERENT);
        }
    }
    if owner != f.owner {
        let held = f.stamps.get(F_OWNER).ok_or(R_BAD_VALUE)?;
        if let Gate::Refuse(r) = gate(held, op.ts_ms, op.msg, false) {
            return Err(r);
        }
    }
    let stamp = stamp_of(op, avail);
    let g = t.flights.get_mut(slot as usize).ok_or(R_UNKNOWN_FLIGHT)?;
    (g.ho_state, g.ho_from, g.ho_to, g.ho_accepted_by) = ho;
    g.ho_fed = step;
    if let Some(s) = g.stamps.get_mut(F_HANDOFF) {
        *s = stamp;
    }
    if owner != g.owner {
        g.owner = owner;
        if let Some(s) = g.stamps.get_mut(F_OWNER) {
            *s = stamp;
        }
    }
    // A handoff that was pending and is now over: taken or accepted by the owner, or withdrawn.
    if pending && ho.0 == HO_NONE {
        let ended = match step {
            OP_HO_RETRACT => &mut t.stats.handoffs_retracted,
            OP_HO_FAIL => &mut t.stats.handoffs_failed,
            _ => &mut t.stats.handoffs_completed,
        };
        *ended = ended.saturating_add(1);
    }
    Ok(true)
}
