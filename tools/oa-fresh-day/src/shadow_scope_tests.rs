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

// Derivation: three flights are offered at 100 s. The first has reports and its block drawn across
// that time; the second has reports and its block drawn only before; the third has no report
// near the time. So two have a track and one of them was seen.
// REQ: OA-MEAS-007
#[test]
fn a_handoff_counts_as_seen_when_the_block_is_drawn_at_the_offer() {
    let drawn = |gufi, first_ms, last_ms| Drawn {
        kind: "drawn".to_string(),
        gufi,
        addr: 1,
        first_ms,
        last_ms,
    };
    let table = Table::new(vec![line(1, 1), line(2, 2), line(3, 3)]);
    let mut adsb = AdsbTimes::default();
    adsb.all.insert(1, vec![99_000]);
    adsb.all.insert(2, vec![101_000]);
    adsb.all.insert(3, vec![20_000]);
    let rows = [offer(100_000, 1), offer(100_000, 2), offer(100_000, 3)];
    let spans = [drawn(1, 90_000, 110_000), drawn(2, 10_000, 99_000)];
    let out = handoffs_on_scope(&spans, &rows, &table, &adsb, (*b"ZJX\0", (0, 200_000)));
    let expected = "handoff offer\twith a track in the area\t2\tblock drawn with its data\t1\n";
    assert!(out.starts_with(expected), "{out}");
}
