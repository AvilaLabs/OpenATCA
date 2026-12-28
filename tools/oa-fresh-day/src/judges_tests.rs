#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::shadow::Ours;

/// [`Judges`] over the whole of a run at once.
fn judge(
    drawn: &[Drawn],
    table: &Table,
    adsb: &AdsbTimes,
    rows: &[Eram],
    frames: &[(i64, Vec<(u32, Own)>)],
) -> (String, String) {
    let mut judges = Judges::new(drawn, table, rows);
    judges.add(frames, (i64::MIN, i64::MAX));
    judges.finish(adsb)
}

const ZJX_CODE: [u8; 4] = *b"ZJX\0";

fn line(gufi: u128, addr: Option<u32>) -> Ours {
    Ours {
        time_ms: 0,
        gufi,
        addr,
        centre: "ZJX".into(),
        callsign: format!("TST{gufi}"),
        plan_state: 2,
        assigned_form: 0,
        assigned_a: 0,
        assigned_b: 0,
        interim_form: 0,
        interim_a: 0,
        owner: "-".into(),
        handoff_state: 0,
        handoff_from: "-".into(),
        handoff_to: "-".into(),
        handoff_accepted: "-".into(),
        doubt: 0,
    }
}

fn message(recv_ms: i64, gufi: u128) -> Eram {
    Eram {
        recv_ms,
        ts_ms: recv_ms,
        gufi,
        centre: ZJX_CODE,
        callsign: [0; 8],
        address: None,
        adsb_address: None,
        status: 0,
        assigned_form: 0,
        assigned_ft: 0,
        assigned_hi_ft: 0,
        controlling: None,
        handoff_event: 0,
        receiving: None,
        transferring: None,
        accepting: None,
        position: None,
        velocity_dkt: None,
    }
}

fn named(name: &[u8; 8], first_ms: i64, last_ms: i64) -> Named {
    Named {
        name: *name,
        first_ms,
        last_ms,
    }
}

fn at(time_ms: i64, lat_e7: i32) -> Own {
    Own {
        time_ns: time_ms * 1_000_000,
        lat_e7,
        lon_e7: -800_000_000,
        alt_ft: 30_000,
        east_mmps: 0,
        north_mmps: 0,
    }
}

// Derivation: flight 1 is joined by address and its aircraft broadcasts its name where ERAM has
// it. Flight 2 has no address and is drawn from a confirmed code on an aircraft of another name,
// a degree from ERAM's position. Flight 3 states an address nothing was heard from and is drawn on
// an aircraft of its own name, with no position published.
// REQ: OA-FLT-083
#[test]
fn a_plan_is_judged_by_the_broadcast_name_and_erams_position_in_the_group_of_its_join() {
    let text = "kind\tgufi\taddr\tfirst_ns\tlast_ns\n\
        address\t00000000000000000000000000000001\t00000A\t10000000000\t20000000000\n\
        joined\t00000000000000000000000000000002\t00000B\t10000000000\t20000000000\n\
        joined\t00000000000000000000000000000003\t00000C\t10000000000\t20000000000\n";
    let drawn = parse_joins(text).unwrap();
    let table = Table::new(vec![line(1, Some(0xa)), line(2, None), line(3, Some(0xd))]);
    let mut adsb = AdsbTimes::default();
    for (addr, name) in [(0xa, b"TST1    "), (0xb, b"OTHER   "), (0xc, b"TST3    ")] {
        adsb.names.insert(addr, vec![named(name, 0, 30_000)]);
        adsb.all.insert(addr, vec![15_000]);
    }
    let mut rows = vec![message(15_000, 1), message(15_000, 2)];
    rows[0].position = Some((15_000, 300_000_000, -800_000_000, None));
    rows[1].position = Some((15_000, 310_000_000, -800_000_000, None));
    let frames = vec![(
        15_000_000_000,
        vec![
            (0xa, at(15_000, 300_000_000)),
            (0xb, at(15_000, 300_000_000)),
            (0xc, at(15_000, 300_000_000)),
        ],
    )];
    let (counts, wrong) = judge(&drawn, &table, &adsb, &rows, &frames);
    let p = "judged\tproduct, by";
    for expected in [
        format!("{p} the address\tboth right\t1\n"),
        format!("{p} a confirmed code, plan with no address\tboth wrong\t1\n"),
        format!("{p} a confirmed code, plan with another address\tonly the name, right\t1\n"),
        "no aircraft at the plan's address in the hour: only the name, right\t1\n".to_string(),
        "judged\tcode and position check\tboth wrong\t1\n".to_string(),
    ] {
        assert!(counts.contains(&expected), "{expected:?} not in {counts}");
    }
    assert_eq!(wrong.lines().count(), 2, "{wrong}");
}

// Derivation: of ZJX's messages naming a ZJX sector, one states status 2 and two state none:
// flight 1's after our table holds it, flight 2's after a message that ended it and never held. A
// message naming another centre's unit counts for nothing.
// REQ: OA-MEAS-007
#[test]
fn the_messages_that_name_a_unit_and_no_status_are_counted_by_what_the_table_held() {
    let unit = |u: &[u8; 3]| Some([u[0], u[1], u[2], 0, b'6', b'6', 0, 0]);
    let mut rows = vec![
        message(10_000, 1),
        message(20_000, 1),
        message(10_000, 2),
        message(20_000, 2),
        message(20_000, 3),
    ];
    rows[0].controlling = unit(b"ZJX");
    rows[0].status = 2;
    rows[1].controlling = unit(b"ZJX");
    rows[2].status = 5;
    rows[3].controlling = unit(b"ZJX");
    rows[4].controlling = unit(b"ZTL");
    let mut held = line(1, None);
    held.time_ms = 15_000;
    let out = no_status(&rows, &Table::new(vec![held]), ZJX_CODE);
    let flights = "status\tflights with a message of no status,";
    for expected in [
        "status\tmessages that state status 0\t2\n".to_string(),
        "status\tmessages that state status 2\t1\n".to_string(),
        format!("{flights} held by then\t1\n"),
        format!("{flights} never held\t1\n"),
        format!("{flights} held only later\t0\n"),
        format!("{flights} ended before it\t1\n"),
    ] {
        assert!(out.contains(&expected), "{expected:?} not in {out}");
    }
}

// Derivation: one aircraft flies leg TST1 until 600 s and broadcasts TST2 from 1,500 s. Its second
// plan is drawn during the first leg: wrong by name, though the aircraft broadcasts that name later
// in the window. The first plan, drawn in a silence just after its name, is right by it.
// REQ: OA-FLT-083
#[test]
fn a_plan_of_the_next_leg_drawn_during_the_first_is_wrong_by_name() {
    let text = "kind\tgufi\taddr\tfirst_ns\tlast_ns\n\
        drawn\t00000000000000000000000000000002\t00000A\t100000000000\t200000000000\n\
        published\t00000000000000000000000000000001\t00000A\t620000000000\t640000000000\n";
    let drawn = parse_joins(text).unwrap();
    let table = Table::new(vec![line(1, Some(0xa)), line(2, Some(0xa))]);
    let mut adsb = AdsbTimes::default();
    let legs = vec![
        named(b"TST1    ", 0, 600_000),
        named(b"TST2    ", 1_500_000, 2_000_000),
    ];
    adsb.names.insert(0xa, legs);
    let (counts, wrong) = judge(&drawn, &table, &adsb, &[], &[]);
    for expected in [
        "judged\tdrawn on the scope\tonly the name, wrong\t1\n",
        "judged\tgiven as joined by the interface\tonly the name, right\t1\n",
    ] {
        assert!(counts.contains(expected), "{expected:?} not in {counts}");
    }
    assert_eq!(wrong.lines().count(), 1, "{wrong}");
}
