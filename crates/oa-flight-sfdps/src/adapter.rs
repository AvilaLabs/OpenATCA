//! The SFDPS adapter: one decoded row in, the operations it stands for out. Pure (it reads a row
//! of `oa_fixm::Events` and appends to a list), but it names the decoder crate, so it is shell
//! (RULESET B8).
//!
//! SFDPS publishes ERAM's state, not the controller's entries, so each message is turned into the
//! operations the record is built from (`oa-flight`): the plan status, the departure, the
//! altitudes, the controlling unit, the handoff event, the address and the identity. A field the
//! message does not carry makes no operation. A field that was present but malformed (a field
//! error of the decoder), or a controlling or handoff unit the FAA gives as `???`, makes no value
//! operation either, but it is not left silent: the value the record holds for that field is no
//! longer known to be current, so one `OP_DOUBT` marks it ([`row_ops_with_doubt`]). The decoder
//! counted the malformed field.

use oa_fixm::{
    field_error, has_field, unit_code, Events, Field, ALT_FORM_AT_FIX, ALT_FORM_BLOCK,
    ALT_FORM_SIMPLE, ALT_FORM_VFR, ALT_FORM_VFR_PLUS, FLAG_EQUIPMENT_NOT_RVSM, FLAG_EQUIPMENT_RVSM,
    FLAG_EQUIPMENT_UNKNOWN, FLAG_INTERIM_NIL, HANDOFF_ACCEPTANCE, HANDOFF_FAILURE,
    HANDOFF_INITIATION, HANDOFF_RETRACTION, HANDOFF_TAKE_CONTROL, HANDOFF_UPDATE, STATUS_ACTIVE,
    STATUS_CANCELLED, STATUS_COMPLETED, STATUS_DROPPED, STATUS_PROPOSED,
};
use oa_flight::{
    key_gufi, op_new, Alt, Op, ALT_AT_FIX, ALT_BLOCK, ALT_NIL, ALT_SIMPLE, ALT_VFR,
    ALT_VFR_ON_TOP_PLUS, DOUBT_ASSIGNED, DOUBT_HANDOFF, DOUBT_INTERIM, DOUBT_OWNER,
    DOUBT_REQUESTED, DOUBT_STATUS, OP_ADDRESS, OP_ASSIGN, OP_BEACON, OP_CANCEL, OP_COMPLETE,
    OP_COUNT, OP_DEPART, OP_DOUBT, OP_DROP, OP_HO_ACCEPT, OP_HO_FAIL, OP_HO_INITIATE,
    OP_HO_RETRACT, OP_HO_TAKE, OP_HO_UPDATE, OP_IDENTITY, OP_INTERIM, OP_LIVE, OP_OWNER,
    OP_REQUEST, OP_SET_PLAN, OP_TYPE, RVSM_APPROVED, RVSM_NOT_APPROVED, RVSM_UNKNOWN, ST_ACTIVE,
    ST_PROPOSED,
};

/// Operations one message can make: a plan, a departure, three altitudes, the owner, a handoff,
/// the address, the beacon code, the equipment statement, the liveness operation and the identity,
/// twelve. A doubt is of a field that then makes no operation, so it adds no thirteenth.
pub const MAX_OPS_PER_MESSAGE: usize = 12;

/// What the adapter did, counted over every row. A7.2: cold struct, size guard waived.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdapterStats {
    pub rows: u64,
    /// Operations made, by operation code.
    pub ops: [u64; OP_COUNT],
    /// Rows with no usable plan status, so no plan operation (the decoder counted a bad one).
    pub no_status: u64,
    /// A controlling unit the FAA gives as `???` (unknown): it says nothing about who has the
    /// flight, so it makes no owner operation.
    pub owner_unknown: u64,
    /// A handoff event with a unit it needs missing, so no operation.
    pub handoff_incomplete: u64,
    /// A handoff event whose operation needs a unit the FAA gives as `???`: no operation. A
    /// unit the event does not need does not count.
    pub handoff_unknown_unit: u64,
    /// Handoff `receivingUnit` elements with no event (the form on track messages): not an
    /// operation, counted.
    pub handoff_receiving_only: u64,
    /// Departure times seen on a row whose status is not active (they make no departure).
    pub departure_not_active: u64,
    /// Rows that made a doubt operation (a field malformed or unknown); only
    /// [`row_ops_with_doubt`] makes them.
    pub doubt_rows: u64,
}

fn alt_from(form: u8, value: i32, a: Option<i32>, b: Option<i32>) -> Option<Alt> {
    Some(match form {
        ALT_FORM_SIMPLE => Alt {
            form: ALT_SIMPLE,
            a_ft: value,
            b_ft: 0,
        },
        ALT_FORM_VFR_PLUS => Alt {
            form: ALT_VFR_ON_TOP_PLUS,
            a_ft: value,
            b_ft: 0,
        },
        ALT_FORM_VFR => Alt {
            form: ALT_VFR,
            a_ft: 0,
            b_ft: 0,
        },
        ALT_FORM_BLOCK | ALT_FORM_AT_FIX => Alt {
            form: if form == ALT_FORM_BLOCK {
                ALT_BLOCK
            } else {
                ALT_AT_FIX
            },
            a_ft: a?,
            b_ft: b?,
        },
        _ => return None,
    })
}

/// A callsign as the join compares it: upper case, spaces at either end removed, zero padded.
pub fn norm_callsign(c: [u8; 8]) -> [u8; 8] {
    let end = c.iter().position(|&b| b == 0).unwrap_or(c.len());
    let text = c.get(..end).unwrap_or(&[]).trim_ascii();
    let mut out = [0u8; 8];
    for (d, s) in out.iter_mut().zip(text) {
        *d = s.to_ascii_uppercase();
    }
    out
}

/// One row being adapted: what every operation of it shares.
struct RowCtx<'a> {
    ev: &'a Events,
    row: usize,
    key: oa_flight::FlightKey,
    centre: [u8; 4],
    ts: i64,
    seen_ms: i64,
    msg: u64,
}

fn mk(c: &RowCtx<'_>, kind: u8) -> Op {
    op_new(kind, c.key, c.centre, c.ts, c.seen_ms, c.msg)
}

fn ok(c: &RowCtx<'_>, f: Field) -> bool {
    has_field(c.ev, c.row, f)
}

/// Counts and appends one operation.
fn push(o: Op, st: &mut AdapterStats, out: &mut Vec<Op>) {
    if let Some(n) = st.ops.get_mut(usize::from(o.kind)) {
        *n += 1;
    }
    out.push(o);
}

/// Appends the operations of row `row` of `ev` to `out`. `seen_ms` is when the message arrived and
/// `msg` the driver's number of the message; every operation carries the message's own time. The
/// flight is keyed by the GUFI (an SFDPS message always has one). A field that arrived malformed
/// or unknown makes no operation here and no doubt either: a consumer that cannot carry doubt
/// (the regional importer's own flight operations) uses this; [`row_ops_with_doubt`] is the one
/// that marks it.
pub fn row_ops(
    ev: &Events,
    row: usize,
    seen_ms: i64,
    msg: u64,
    st: &mut AdapterStats,
    out: &mut Vec<Op>,
) {
    row_ops_inner(ev, row, seen_ms, msg, st, out, false);
}

/// [`row_ops`], and a last `OP_DOUBT` naming the fields of the row that arrived malformed or
/// unknown (a field error of the decoder; a `???` controlling unit; a handoff event whose needed
/// unit is missing or `???`), so the flight does not keep the value it held for them looking
/// current. The next valid value for a field clears it (`oa-flight`).
pub fn row_ops_with_doubt(
    ev: &Events,
    row: usize,
    seen_ms: i64,
    msg: u64,
    st: &mut AdapterStats,
    out: &mut Vec<Op>,
) {
    row_ops_inner(ev, row, seen_ms, msg, st, out, true);
}

fn row_ops_inner(
    ev: &Events,
    row: usize,
    seen_ms: i64,
    msg: u64,
    st: &mut AdapterStats,
    out: &mut Vec<Op>,
    with_doubt: bool,
) {
    let (Some(&gufi), Some(&ts)) = (ev.gufi.get(row), ev.ts_ms.get(row)) else {
        return;
    };
    st.rows += 1;
    let c = RowCtx {
        ev,
        row,
        key: key_gufi(gufi),
        centre: ev.centre.get(row).copied().unwrap_or([0; 4]),
        ts,
        seen_ms,
        msg,
    };
    let first = out.len();
    let mut doubt = plan_ops(&c, st, out);
    doubt |= altitude_ops(&c, st, out);
    doubt |= owner_handoff_ops(&c, st, out);
    identity_ops(&c, st, out);
    // A message that states the plan proposed or active is the flight source still holding the
    // flight: its time is the flight's liveness. It changes no plan field (`OP_LIVE`).
    if out
        .get(first..)
        .is_some_and(|made| made.iter().any(|o| o.kind == OP_SET_PLAN))
    {
        push(mk(&c, OP_LIVE), st, out);
    }
    if with_doubt && doubt != 0 {
        let mut o = mk(&c, OP_DOUBT);
        o.doubt = doubt;
        push(o, st, out);
        st.doubt_rows += 1;
    }
}

/// The plan status and the departure that makes an active plan departed. Returns the doubt bits.
fn plan_ops(c: &RowCtx<'_>, st: &mut AdapterStats, out: &mut Vec<Op>) -> u8 {
    let (ev, row) = (c.ev, c.row);
    let status = if ok(c, Field::Status) {
        ev.status.get(row).copied().unwrap_or(0)
    } else {
        0
    };
    let plan_id: [u8; 12] = if ok(c, Field::FlightPlanId) {
        ev.plan_id.get(row).copied().unwrap_or([0; 12])
    } else {
        [0; 12]
    };
    match status {
        STATUS_PROPOSED | STATUS_ACTIVE => {
            let mut o = mk(c, OP_SET_PLAN);
            o.state = if status == STATUS_PROPOSED {
                ST_PROPOSED
            } else {
                ST_ACTIVE
            };
            o.plan_id = plan_id;
            push(o, st, out);
            if ok(c, Field::DepartureActual) {
                if status == STATUS_ACTIVE {
                    push(mk(c, OP_DEPART), st, out);
                } else {
                    st.departure_not_active += 1;
                }
            }
        }
        STATUS_COMPLETED => push(mk(c, OP_COMPLETE), st, out),
        STATUS_CANCELLED => push(mk(c, OP_CANCEL), st, out),
        STATUS_DROPPED => push(mk(c, OP_DROP), st, out),
        _ => st.no_status += 1,
    }
    if field_error(ev, row, Field::Status) {
        DOUBT_STATUS
    } else {
        0
    }
}

/// The assigned, interim and requested altitudes. Returns the doubt bits.
fn altitude_ops(c: &RowCtx<'_>, st: &mut AdapterStats, out: &mut Vec<Op>) -> u8 {
    let (ev, row) = (c.ev, c.row);
    let flags = ev.flags.get(row).copied().unwrap_or(0);
    if ok(c, Field::AssignedForm) {
        let form = ev.assigned_form.get(row).copied().unwrap_or(0);
        let value = ev.assigned_ft.get(row).copied().unwrap_or(0);
        let (a, b) = if form == ALT_FORM_BLOCK {
            (
                ev.block_above_ft.get(row).copied(),
                ev.block_below_ft.get(row).copied(),
            )
        } else {
            (
                ev.fixalt_pre_ft.get(row).copied(),
                ev.fixalt_post_ft.get(row).copied(),
            )
        };
        if let Some(alt) = alt_from(form, value, a, b) {
            let mut o = mk(c, OP_ASSIGN);
            o.alt = alt;
            if form == ALT_FORM_AT_FIX {
                o.fix = ev.fixalt_point.get(row).copied().unwrap_or([0; 12]);
            }
            push(o, st, out);
        }
    }
    if ok(c, Field::InterimAlt) {
        let alt = if flags & FLAG_INTERIM_NIL != 0 {
            Alt {
                form: ALT_NIL,
                a_ft: 0,
                b_ft: 0,
            }
        } else {
            Alt {
                form: ALT_SIMPLE,
                a_ft: ev.interim_ft.get(row).copied().unwrap_or(0),
                b_ft: 0,
            }
        };
        let mut o = mk(c, OP_INTERIM);
        o.alt = alt;
        push(o, st, out);
    }
    if ok(c, Field::RequestedForm) {
        let form = ev.requested_form.get(row).copied().unwrap_or(0);
        let value = ev.requested_ft.get(row).copied().unwrap_or(0);
        if let Some(alt) = alt_from(form, value, None, None) {
            let mut o = mk(c, OP_REQUEST);
            o.alt = alt;
            push(o, st, out);
        }
    }
    let bad = |fields: &[Field]| fields.iter().any(|f| field_error(ev, row, *f));
    let mut doubt = 0;
    if bad(&[Field::AssignedForm, Field::AssignedAlt]) {
        doubt |= DOUBT_ASSIGNED;
    }
    if bad(&[Field::InterimAlt]) {
        doubt |= DOUBT_INTERIM;
    }
    if bad(&[Field::RequestedForm]) {
        doubt |= DOUBT_REQUESTED;
    }
    doubt
}

/// The controlling unit and the handoff. A unit the FAA gives as `???` says nothing, so it makes
/// no operation; it is counted, and the field is in doubt. Returns the doubt bits.
fn owner_handoff_ops(c: &RowCtx<'_>, st: &mut AdapterStats, out: &mut Vec<Op>) -> u8 {
    let (ev, row) = (c.ev, c.row);
    let mut doubt = 0;
    if ok(c, Field::ControllingUnit) {
        let u: [u8; 8] = ev.ctrl.get(row).copied().unwrap_or([0; 8]);
        if unit_code(&u) == "???" {
            st.owner_unknown += 1;
            doubt |= DOUBT_OWNER;
        } else {
            let mut o = mk(c, OP_OWNER);
            o.unit_a = u;
            push(o, st, out);
        }
    }
    if field_error(ev, row, Field::ControllingUnit) {
        doubt |= DOUBT_OWNER;
    }
    // The units as stated, then as usable: a `???` unit is stated and says nothing.
    let stated = |f: Field, col: &[[u8; 8]]| {
        if ok(c, f) {
            col.get(row).copied()
        } else {
            None
        }
    };
    let usable = |u: Option<[u8; 8]>| u.filter(|u| unit_code(u) != "???");
    let (xfer_s, recv_s, acpt_s) = (
        stated(Field::HandoffTransferring, &ev.xfer),
        stated(Field::HandoffReceiving, &ev.recv),
        stated(Field::HandoffAccepting, &ev.acpt),
    );
    let (xfer, recv, acpt) = (usable(xfer_s), usable(recv_s), usable(acpt_s));
    if ok(c, Field::HandoffEvent) {
        let event = ev.handoff_event.get(row).copied().unwrap_or(0);
        // The units the event needs, as stated: only those can make the event unknown.
        let needed: &[Option<[u8; 8]>] = match event {
            HANDOFF_INITIATION => &[xfer_s, recv_s],
            HANDOFF_UPDATE => &[recv_s],
            HANDOFF_ACCEPTANCE | HANDOFF_TAKE_CONTROL => &[acpt_s],
            _ => &[],
        };
        let unknown_unit = needed.iter().flatten().any(|u| unit_code(u) == "???");
        let made = match event {
            HANDOFF_INITIATION => xfer.zip(recv).map(|(x, r)| {
                let mut o = mk(c, OP_HO_INITIATE);
                o.unit_a = x;
                o.unit_b = r;
                o
            }),
            HANDOFF_UPDATE => recv.map(|r| {
                let mut o = mk(c, OP_HO_UPDATE);
                o.unit_b = r;
                o
            }),
            HANDOFF_ACCEPTANCE => acpt.map(|a| {
                let mut o = mk(c, OP_HO_ACCEPT);
                o.unit_b = a;
                o
            }),
            HANDOFF_TAKE_CONTROL => acpt.map(|a| {
                let mut o = mk(c, OP_HO_TAKE);
                o.unit_b = a;
                o
            }),
            HANDOFF_RETRACTION => Some(mk(c, OP_HO_RETRACT)),
            HANDOFF_FAILURE => Some(mk(c, OP_HO_FAIL)),
            _ => None,
        };
        match made {
            Some(o) => push(o, st, out),
            None => {
                // The event happened and its operation cannot be made: the handoff held is in
                // doubt.
                doubt |= DOUBT_HANDOFF;
                if unknown_unit {
                    st.handoff_unknown_unit += 1;
                } else {
                    st.handoff_incomplete += 1;
                }
            }
        }
    } else if recv.is_some() {
        st.handoff_receiving_only += 1;
    }
    if field_error(ev, row, Field::HandoffEvent) {
        doubt |= DOUBT_HANDOFF;
    }
    doubt
}

/// The beacon code a decoded column holds as the number the octal digits make: the column is the
/// four digits read as a decimal number (`parse_beacon`), so each decimal digit must be 0 to 7, and
/// 0000, which no plan is assigned (JO 7110.66H para 8), is no code. `None` for either.
pub fn beacon_from_digits(column: u16) -> Option<u16> {
    let mut code = 0u16;
    let mut rest = column;
    for place in 0..4 {
        let digit = rest % 10;
        if digit > 7 {
            return None;
        }
        code |= digit << (3 * place);
        rest /= 10;
    }
    (rest == 0 && code != 0).then_some(code)
}

/// The address, the beacon code and the identity.
fn identity_ops(c: &RowCtx<'_>, st: &mut AdapterStats, out: &mut Vec<Op>) {
    let ev = c.ev;
    let row = c.row;
    if ok(c, Field::AircraftAddress) {
        if let Some(&a) = ev.address.get(row) {
            let mut o = mk(c, OP_ADDRESS);
            o.address = a;
            push(o, st, out);
        }
    }
    // The assigned beacon code (OA-FLT-083): the column holds the four octal digits read as a
    // decimal number, the table the code as a number (octal 4123 is 0o4123). A column that is not
    // a code makes no operation.
    if ok(c, Field::Beacon) {
        if let Some(code) = ev.beacon.get(row).copied().and_then(beacon_from_digits) {
            let mut o = mk(c, OP_BEACON);
            o.beacon = code;
            push(o, st, out);
        }
    }
    // The equipment suffix, as far as it speaks of RVSM.
    let flags = ev.flags.get(row).copied().unwrap_or(0);
    let spoken = FLAG_EQUIPMENT_RVSM | FLAG_EQUIPMENT_NOT_RVSM | FLAG_EQUIPMENT_UNKNOWN;
    if flags & spoken != 0 {
        let mut o = mk(c, OP_TYPE);
        o.state = if flags & FLAG_EQUIPMENT_NOT_RVSM != 0 {
            RVSM_NOT_APPROVED
        } else if flags & FLAG_EQUIPMENT_UNKNOWN != 0 {
            RVSM_UNKNOWN
        } else {
            RVSM_APPROVED
        };
        push(o, st, out);
    }
    let callsign = ok(c, Field::Callsign)
        .then(|| ev.callsign.get(row).copied())
        .flatten();
    let dep = ok(c, Field::Departure)
        .then(|| ev.departure.get(row).copied())
        .flatten();
    let arr = ok(c, Field::Arrival)
        .then(|| ev.arrival.get(row).copied())
        .flatten();
    if callsign.is_some() || dep.is_some() || arr.is_some() {
        let mut o = mk(c, OP_IDENTITY);
        o.callsign = callsign.map_or([0; 8], norm_callsign);
        o.dep = dep.unwrap_or([0; 12]);
        o.arr = arr.unwrap_or([0; 12]);
        push(o, st, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ: OA-FLT-083
    #[test]
    fn the_column_of_octal_digits_becomes_the_code_they_stand_for() {
        // The decoder reads four octal digits as a decimal number: 4123 is the code 0o4123.
        assert_eq!(beacon_from_digits(4123), Some(0o4123));
        assert_eq!(beacon_from_digits(1200), Some(0o1200));
        assert_eq!(beacon_from_digits(7777), Some(0o7777));
        assert_eq!(beacon_from_digits(1), Some(0o1));
        // 0000 is no code; a digit above 7 and a number over four digits are not codes either.
        assert_eq!(beacon_from_digits(0), None);
        assert_eq!(beacon_from_digits(4128), None);
        assert_eq!(beacon_from_digits(4180), None);
        assert_eq!(beacon_from_digits(8000), None);
        assert_eq!(beacon_from_digits(10_000), None);
    }
}
