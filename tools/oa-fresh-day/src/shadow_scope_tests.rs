use super::*;
use crate::shadow::Ours;

fn line(gufi: u128, addr: u32) -> Ours {
    Ours {
        time_ms: 0,
        gufi,
        addr: Some(addr),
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

fn offer(recv_ms: i64, gufi: u128) -> Eram {
    Eram {
        recv_ms,
        ts_ms: recv_ms,
        gufi,
        centre: *b"ZJX\0",
        callsign: *b"TST     ",
        address: None,
        adsb_address: None,
        status: 0,
        assigned_form: 0,
        assigned_ft: 0,
        assigned_hi_ft: 0,
        controlling: None,
        handoff_event: oa_fixm::HANDOFF_INITIATION,
        receiving: Some(*b"ZTL\x0032\0\0"),
        transferring: None,
        accepting: None,
        position: None,
        velocity_dkt: None,
    }
}

// Derivation: four flights are offered at 100 s. The first has reports and its full block across
// that time; the second has reports and its full block only before; the third has no report near
// the time; the fourth has a limited block. So three have a track: one full, one limited and one
// with no block of its flight.
// REQ: OA-MEAS-007
#[test]
fn a_handoff_counts_the_block_the_flight_had_at_the_offer() {
    let drawn = |kind: &str, gufi, first_ms, last_ms| Drawn {
        kind: kind.to_string(),
        gufi,
        addr: 1,
        first_ms,
        last_ms,
    };
    let table = Table::new(vec![line(1, 1), line(2, 2), line(3, 3), line(4, 4)]);
    let mut adsb = AdsbTimes::default();
    adsb.all.insert(1, vec![99_000]);
    adsb.all.insert(2, vec![101_000]);
    adsb.all.insert(3, vec![20_000]);
    adsb.all.insert(4, vec![100_000]);
    let rows = [1, 2, 3, 4].map(|gufi| offer(100_000, gufi));
    let spans = [
        drawn("own-full", 1, 90_000, 110_000),
        drawn("own-full", 2, 10_000, 99_000),
        drawn("rest-limited", 4, 90_000, 110_000),
    ];
    let out = handoffs_on_scope(&spans, &rows, &table, &adsb, (*b"ZJX\0", (0, 200_000)));
    let expected = "handoff offer\twith a track in the area\t3\tfull block with its data\t1\
                    \tlimited block\t1\tno block of the flight\t1\n";
    assert!(out.starts_with(expected), "{out}");
}
