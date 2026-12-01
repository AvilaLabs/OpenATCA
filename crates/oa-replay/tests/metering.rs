//! Tests of how TBFM rows are applied to the flight table's metering state: one entry per meter
//! fix, refusals for a contradicted callsign and for a time ahead of the frame, unknown and
//! cleared values, deletes. Every identifier and time is made up.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use common::*;
use oa_replay::table::{BLANK_METER, METER_SLOTS};
use oa_replay::{apply_tbfm, new_table, state_hash, Applied, FlightTable, TableConfig};

const NO_TIME: i64 = i64::MIN;
/// Replay time (ns) of a frame that carries a message stamped `msg_ms` after DAY, as late as the
/// message itself.
fn frame_at(msg_ms: i64) -> i64 {
    (DAY + msg_ms) * 1_000_000
}

fn table() -> FlightTable {
    new_table(TableConfig {
        capacity: 16,
        ..TableConfig::default()
    })
    .unwrap()
}

/// Applies every row of one flight's message stamped `msg_ms` (after DAY), received at `now` ns.
fn apply(t: &mut FlightTable, msg_ms: i64, a: Tb, now: i64) -> Vec<Applied> {
    let r = rows(&tb_doc(msg_ms, "ZTT", &[a]));
    (0..r.section.len())
        .map(|i| apply_tbfm(t, &r, i, now))
        .collect()
}

fn flight(msg_ms: i64) -> Tb {
    tb(msg_ms, Some("KA000001AB"), "T00001")
}

fn only_slot(t: &FlightTable) -> usize {
    (0..t.capacity)
        .find(|&i| t.meter[i] != BLANK_METER || t.callsign[i] != [0; 8])
        .unwrap()
}

fn fix(m: &oa_replay::table::Meter, i: usize) -> &str {
    oa_fixm::code_str(&m.fix[i])
}

// REQ: OA-TBFM-026
#[test]
fn metering_state_is_kept_per_meter_fix_and_a_delete_clears_only_its_fix() {
    let mut t = table();
    // Two meter fixes in one message. Expected: each fix holds its own runway, ETA and frozen
    // state; the ETA of MFXB2 does not replace the ETA of MFXA1 and the freeze of MFXA1 is not
    // MFXB2's.
    let a = flight(1000)
        .mrp("MFXA1", "09L", "NEW")
        .eta("MFXA1", 60_000)
        .sch("MFXA1", "YES")
        .mrp("MFXB2", "27R", "NEW")
        .eta("MFXB2", 90_000)
        .sch("MFXB2", "NO");
    assert!(apply(&mut t, 1000, a, frame_at(1000))
        .iter()
        .all(|&x| x == Applied::Applied));
    let s = only_slot(&t);
    let m = t.meter[s];
    assert_eq!((fix(&m, 0), fix(&m, 1)), ("MFXA1", "MFXB2"));
    assert_eq!((m.eta_ms[0], m.eta_ms[1]), (DAY + 60_000, DAY + 90_000));
    assert_eq!(
        (
            oa_fixm::code_str(&m.runway[0]),
            oa_fixm::code_str(&m.runway[1])
        ),
        ("09L", "27R")
    );
    assert_eq!((m.frozen, m.frozen_unknown), (0b01, 0));
    // The message time of each held ETA is held with it.
    assert_eq!((m.eta_msg_ms[0], m.eta_msg_ms[1]), (DAY + 1000, DAY + 1000));
    // A delete of the route at MFXA1, inside an amendment. Expected: only MFXA1 is cleared; the
    // other fix keeps its ETA, runway and unfrozen state.
    let d = flight(2000).mrp("MFXA1", "09L", "DEL");
    apply(&mut t, 2000, d, frame_at(2000));
    let m = t.meter[s];
    assert_eq!(m.fix[0], [0; 8]);
    assert_eq!((m.eta_ms[0], m.runway[0], m.frozen), (NO_TIME, [0; 4], 0));
    assert_eq!((fix(&m, 1), m.eta_ms[1]), ("MFXB2", DAY + 90_000));
    // A delete naming a fix the flight does not hold changes nothing.
    let before = t.meter[s];
    apply(
        &mut t,
        3000,
        flight(3000).mrp("MFXZ9", "01", "DEL"),
        frame_at(3000),
    );
    assert_eq!(t.meter[s], before);
    // A whole-air DEL clears every fix.
    let w = flight(4000).air_type("DEL").flt("B38M/L");
    apply(&mut t, 4000, w, frame_at(4000));
    assert_eq!(t.meter[s], BLANK_METER);
    assert_eq!(t.live, 1, "the flight stays");
}

// REQ: OA-TBFM-026
#[test]
fn a_section_with_no_fix_applies_to_none_and_a_fifth_fix_overwrites_nothing() {
    let mut t = table();
    let names = ["MFXA1", "MFXB2", "MFXC3", "MFXD4"];
    let mut a = flight(1000);
    for (k, n) in names.iter().enumerate() {
        a = a.mrp(n, "09L", "NEW").eta(n, 60_000 + k as i64);
    }
    apply(&mut t, 1000, a, frame_at(1000));
    let s = only_slot(&t);
    assert_eq!(
        METER_SLOTS, 4,
        "the survey's most meter routes in one message"
    );
    let held = t.meter[s];
    // An ETA with no `mfx` has no fix to apply to. Expected: nothing changes and one
    // `metering_fix_unknown` is counted for it, not an ETA for the first fix.
    let eta_only = "<eta><eta_mfx>2026-11-14T00:30:00Z</eta_mfx></eta>";
    let r = apply(&mut t, 2000, flight(2000).raw(eta_only), frame_at(2000));
    assert_eq!(r, [Applied::Applied]);
    assert_eq!(t.meter[s], held);
    assert_eq!(t.stats.metering_fix_unknown, 1);
    // A fifth fix. Expected: counted as overflow, none of the four held fixes is touched.
    let r = apply(
        &mut t,
        3000,
        flight(3000).mrp("MFXE5", "27R", "NEW").eta("MFXE5", 1),
        frame_at(3000),
    );
    assert_eq!(r.len(), 2);
    assert_eq!(t.stats.metering_overflow, 2, "one count for each section");
    assert_eq!(t.meter[s], held);
}

// REQ: OA-TBFM-027
#[test]
fn a_metering_row_that_contradicts_the_callsign_is_refused_and_identity_alone_is_not() {
    let mut t = table();
    apply(
        &mut t,
        1000,
        flight(1000).mrp("MFXA1", "09L", "NEW").eta("MFXA1", 60_000),
        frame_at(1000),
    );
    let s = only_slot(&t);
    assert_eq!(oa_fixm::code_str(&t.callsign[s]), "TST123");
    let (held, updates) = (t.meter[s], t.updates[s]);
    // Another callsign on the same flight-plan identifier, with a new ETA and a delete.
    // Expected: both refused whole (`ConflictRefused`), counted as conflict and refusal, and
    // neither the meter state, the message time nor the update count moves.
    let other = |ms| Tb {
        aid: "OTHER1".into(),
        ..flight(ms)
    };
    let r = apply(
        &mut t,
        2000,
        other(2000).eta("MFXA1", 99_000),
        frame_at(2000),
    );
    assert_eq!(r, [Applied::ConflictRefused]);
    let r = apply(
        &mut t,
        3000,
        other(3000).air_type("DEL").flt("B38M/L"),
        frame_at(3000),
    );
    assert_eq!(r, [Applied::ConflictRefused]);
    assert_eq!((t.stats.conflict_refused, t.stats.conflicts), (2, 2));
    assert_eq!(t.conflicts[s], 2);
    assert_eq!((t.meter[s], t.updates[s]), (held, updates));
    assert_eq!(t.tbfm_msg_ms[s], DAY + 1000);
    assert_eq!(oa_fixm::code_str(&t.callsign[s]), "TST123");
    // A row of identity alone (a `flt` section) with the other callsign is applied as before:
    // the conflict is counted, the held callsign is kept.
    let r = apply(&mut t, 4000, other(4000).flt("B38M/L"), frame_at(4000));
    assert_eq!(r, [Applied::Applied]);
    assert_eq!((t.stats.conflict_refused, t.stats.conflicts), (2, 3));
    assert_eq!(oa_fixm::code_str(&t.callsign[s]), "TST123");
    // The same callsign still applies.
    let r = apply(
        &mut t,
        5000,
        flight(5000).eta("MFXA1", 70_000),
        frame_at(5000),
    );
    assert_eq!(r, [Applied::Applied]);
    assert_eq!(t.meter[s].eta_ms[0], DAY + 70_000);
}

// REQ: OA-TBFM-028
#[test]
fn an_unknown_freeze_word_is_unknown_not_unfrozen_and_an_empty_eta_clears_the_value() {
    let mut t = table();
    apply(
        &mut t,
        1000,
        flight(1000)
            .mrp("MFXA1", "09L", "NEW")
            .eta("MFXA1", 60_000)
            .sch("MFXA1", "YES"),
        frame_at(1000),
    );
    let s = only_slot(&t);
    assert_eq!((t.meter[s].frozen, t.meter[s].frozen_unknown), (1, 0));
    // A freeze word that is neither YES nor NO. Expected: the frozen bit is not left set and not
    // read as NO: the unknown bit is set for this fix.
    apply(
        &mut t,
        2000,
        flight(2000).sch("MFXA1", "MAYBE"),
        frame_at(2000),
    );
    assert_eq!((t.meter[s].frozen, t.meter[s].frozen_unknown), (0, 1));
    // A later YES or NO makes it known again.
    apply(
        &mut t,
        3000,
        flight(3000).sch("MFXA1", "NO"),
        frame_at(3000),
    );
    assert_eq!((t.meter[s].frozen, t.meter[s].frozen_unknown), (0, 0));
    // An empty `eta_mfx` element. Expected: the held ETA and its message time are removed and
    // one clear is counted; the fix and the runway stay.
    let empty = "<eta><mfx>MFXA1</mfx><eta_mfx/></eta>";
    apply(&mut t, 4000, flight(4000).raw(empty), frame_at(4000));
    let m = t.meter[s];
    assert_eq!((m.eta_ms[0], m.eta_msg_ms[0]), (NO_TIME, NO_TIME));
    assert_eq!(
        (fix(&m, 0), oa_fixm::code_str(&m.runway[0])),
        ("MFXA1", "09L")
    );
    assert_eq!(t.stats.metering_cleared, 1);
    // An ETA row with no ETA element leaves a held value alone.
    apply(
        &mut t,
        5000,
        flight(5000).eta("MFXA1", 80_000),
        frame_at(5000),
    );
    apply(
        &mut t,
        6000,
        flight(6000).raw("<eta><mfx>MFXA1</mfx></eta>"),
        frame_at(6000),
    );
    assert_eq!(
        (t.meter[s].eta_ms[0], t.meter[s].eta_msg_ms[0]),
        (DAY + 80_000, DAY + 5000)
    );
    assert_eq!(t.stats.metering_cleared, 1);
}

// REQ: OA-RPL-008
#[test]
fn a_delete_for_a_flight_the_table_does_not_hold_makes_no_flight() {
    let mut t = table();
    // A DEL on the air and a DEL of the route, both for an identifier the table never saw.
    // Expected: no flight is made, each row is `DeleteUnknown` and counted.
    let air = flight(1000).air_type("DEL").flt("B38M/L");
    assert_eq!(
        apply(&mut t, 1000, air, frame_at(1000)),
        [Applied::DeleteUnknown]
    );
    let mrp = flight(2000).mrp("MFXA1", "09L", "DEL");
    assert_eq!(
        apply(&mut t, 2000, mrp, frame_at(2000)),
        [Applied::DeleteUnknown]
    );
    assert_eq!(
        (t.live, t.stats.delete_unknown, t.stats.tbfm_created),
        (0, 2, 0)
    );
    // A flight that is held is not affected by the rule: the same message for a held one applies.
    apply(
        &mut t,
        3000,
        flight(3000).mrp("MFXA1", "09L", "NEW"),
        frame_at(3000),
    );
    let r = apply(
        &mut t,
        4000,
        flight(4000).mrp("MFXA1", "09L", "DEL"),
        frame_at(4000),
    );
    assert_eq!(
        (r, t.live, t.stats.delete_unknown),
        (vec![Applied::Applied], 1, 2)
    );
}

// REQ: OA-TFMS-033
#[test]
fn a_tbfm_time_over_300_seconds_ahead_of_the_frame_is_refused_and_raises_nothing() {
    let mut t = table();
    // The frame is received 1000 s after DAY. Expected: a message stamped 300 s after it
    // applies, 299 s applies, 301 s is refused and counted (`SourceFuture`).
    let now = frame_at(1_000_000);
    let one = |t: &mut FlightTable, ms: i64, id: &str, g: &str| {
        let a = Tb {
            aid: id.into(),
            ..tb(ms, Some(g), id)
        }
        .mrp("MFXA1", "09L", "NEW");
        apply(t, ms, a, now)
    };
    assert_eq!(
        one(&mut t, 1_300_000, "T00300", "KA000300AB"),
        [Applied::Applied]
    );
    assert_eq!(
        one(&mut t, 1_299_000, "T00299", "KA000299AB"),
        [Applied::Applied]
    );
    assert_eq!(
        one(&mut t, 1_301_000, "T00301", "KA000301AB"),
        [Applied::SourceFuture]
    );
    assert_eq!((t.live, t.stats.source_time_future), (2, 1));
    // A refused message does not raise the held newest time: a flight held at 1050 s gets a row
    // 400 s ahead of the frame (refused), and then a fair row at 1100 s, which applies instead of
    // being refused as older than the refused row.
    let held = |ms| tb(ms, Some("KA000050AB"), "T00050");
    let r = apply(
        &mut t,
        1_050_000,
        held(1_050_000).mrp("MFXA1", "09L", "NEW"),
        now,
    );
    assert_eq!(r, [Applied::Applied]);
    let r = apply(&mut t, 1_400_000, held(1_400_000).eta("MFXA1", 1), now);
    assert_eq!(r, [Applied::SourceFuture]);
    let r = apply(&mut t, 1_100_000, held(1_100_000).eta("MFXA1", 2), now);
    assert_eq!(r, [Applied::Applied]);
    assert_eq!((t.stats.source_time_future, t.stats.out_of_order), (2, 0));
}

// REQ: OA-TBFM-026
#[test]
fn the_per_fix_state_is_hashed_in_fix_order_and_not_arrival_order() {
    // The same two fixes arriving in opposite order are the same state, and a change of one
    // fix's frozen state is a different one.
    let build = |first: &str, second: &str, frozen: &str| {
        let mut t = table();
        // The ETA belongs to the fix, not to its place in the message.
        let eta = |f: &str| if f == "MFXA1" { 60_000 } else { 70_000 };
        let a = flight(1000)
            .mrp(first, "09L", "NEW")
            .eta(first, eta(first))
            .mrp(second, "09L", "NEW")
            .eta(second, eta(second))
            .sch("MFXA1", frozen);
        apply(&mut t, 1000, a, frame_at(1000));
        state_hash(&t)
    };
    let ab = build("MFXA1", "MFXB2", "YES");
    assert_eq!(ab, build("MFXB2", "MFXA1", "YES"));
    assert_ne!(ab, build("MFXA1", "MFXB2", "NO"));
}
