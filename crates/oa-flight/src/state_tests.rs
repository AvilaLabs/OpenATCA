//! The flight record, the point-out book and the code bank as bytes (OA-REG-152).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::beacon::{bank_assign, bank_code_of, bank_parse, bank_release};
use crate::pointout::{po_approve, po_request};
use crate::table::{flight_get, flights_remove};
use crate::types::{
    key_gufi, Op, OP_ADDRESS, OP_COMPLETE, OP_HO_INITIATE, OP_IDENTITY, OP_OWNER, OP_SET_PLAN,
    REM_EXPLICIT, ST_ACTIVE,
};
use crate::{flights_apply, op_new};

const CFG: FlightConfig = FlightConfig {
    capacity: 6,
    lag_floor_ms: 0,
    max_future_ms: 0,
    refusal_log: 8,
    conflict_log: 8,
    removal_log: 4,
};
const ONE: [u8; 8] = *b"SECTOR1\0";
const TWO: [u8; 8] = *b"SECTOR2\0";

fn op(kind: u8, gufi: u128, at_ms: i64) -> Op {
    let mut op = op_new(kind, key_gufi(gufi), *b"ZAU1", at_ms, at_ms, at_ms as u64);
    op.state = if kind == OP_SET_PLAN { ST_ACTIVE } else { 0 };
    op.plan_id = *b"PLAN00000001";
    op.unit_a = ONE;
    op.unit_b = TWO;
    op.address = 0xabc101;
    op.callsign = *b"ABC101\0\0";
    op.dep = *b"KAAA\0\0\0\0\0\0\0\0";
    op.arr = *b"KBBB\0\0\0\0\0\0\0\0";
    op
}

/// A flight offered to another unit, a second one that claims its address and key, one ended and
/// held, a slot freed, and a refusal.
fn table() -> FlightTable {
    let mut t = flights_new(&CFG).unwrap();
    for (at, gufi) in [1u128, 2, 3, 4].into_iter().enumerate() {
        let at = at as i64 * 10 + 10;
        flights_apply(&mut t, &op(OP_SET_PLAN, gufi, at));
    }
    for (at, gufi) in [(50, 1), (60, 2)] {
        flights_apply(&mut t, &op(OP_ADDRESS, gufi, at));
        flights_apply(&mut t, &op(OP_IDENTITY, gufi, at + 1));
    }
    flights_apply(&mut t, &op(OP_OWNER, 1, 70));
    flights_apply(&mut t, &op(OP_HO_INITIATE, 1, 80));
    flights_apply(&mut t, &op(OP_COMPLETE, 3, 90));
    flights_apply(&mut t, &op(OP_COMPLETE, 4, 100));
    flights_apply(&mut t, &op(OP_HO_INITIATE, 9, 110));
    assert!(flights_remove(&mut t, &key_gufi(3), 120, REM_EXPLICIT));
    assert!(!t.refusals.is_empty() && !t.conflicts.is_empty() && !t.removals.is_empty());
    t
}

fn written(t: &FlightTable) -> Vec<u8> {
    let mut enc = Enc::new();
    flights_encode(t, &mut enc);
    enc.bytes
}

fn read(cfg: &FlightConfig, bytes: &[u8]) -> Result<FlightTable, CodecError> {
    let mut dec = Dec::new(bytes);
    let t = flights_decode(cfg, &mut dec)?;
    dec.finish()?;
    Ok(t)
}

// REQ: OA-REG-152
#[test]
fn a_table_read_back_writes_the_same_bytes_and_takes_what_follows_the_same_way() {
    let mut t = table();
    let mut back = read(&CFG, &written(&t)).unwrap();
    assert_eq!(written(&back), written(&t));
    // A new flight takes the freed slot, an older claimant of the shared address goes, and the
    // indexes built again find what the first ones find.
    for table in [&mut t, &mut back] {
        flights_apply(table, &op(OP_SET_PLAN, 5, 200));
        flights_apply(table, &op(OP_ADDRESS, 5, 210));
        flights_apply(table, &op(OP_IDENTITY, 5, 220));
        assert!(flights_remove(table, &key_gufi(1), 230, REM_EXPLICIT));
        assert_eq!(flight_get(table, &key_gufi(2)).unwrap().address, 0xabc101);
    }
    assert_eq!(written(&back), written(&t));
    assert_eq!(flights_check(&back), Ok(()));
}

// REQ: OA-REG-152
#[test]
fn bytes_that_are_not_a_table_of_this_configuration_are_refused_by_field() {
    let t = table();
    let bytes = written(&t);
    let refused = |bytes: &[u8]| read(&CFG, bytes).unwrap_err();
    assert_eq!(refused(&bytes[..bytes.len() - 1]), CodecError::Truncated);
    let mut long = bytes.clone();
    long.push(0);
    assert_eq!(refused(&long), CodecError::TrailingBytes);
    let other = FlightConfig { capacity: 7, ..CFG };
    assert_eq!(
        read(&other, &bytes).unwrap_err(),
        CodecError::BadValue("config")
    );
    let changed = |change: fn(&mut FlightTable)| {
        let mut t = table();
        change(&mut t);
        refused(&written(&t))
    };
    let field = CodecError::BadValue;
    assert_eq!(
        changed(|t| t.flights.resize(CFG.capacity + 1, FLIGHT_FREE)),
        field("flights")
    );
    assert_eq!(changed(|t| t.free.resize(7, 0)), field("free"));
    assert_eq!(changed(|t| t.free.push(t.free[0])), field("free"));
    assert_eq!(
        changed(|t| t.flights[1].key = t.flights[0].key),
        field("flights.key")
    );
    assert_eq!(
        changed(|t| t.flights[1].addr_next = 40),
        field("flights.addr_next")
    );
    // A count the flights do not bear out is the audit's to find.
    assert_eq!(
        changed(|t| t.stats.created += 1),
        field("flights created minus removed is the flights held")
    );
}

// REQ: OA-REG-152
#[test]
fn a_book_and_a_bank_come_back_as_they_were_and_refuse_what_does_not_fit() {
    let subject = PoSubject {
        gufi: 1,
        address: 0xabc101,
        centre: *b"ZAU1",
        plan_id: *b"PLAN00000001",
    };
    let mut book = po_new();
    po_request(&mut book, subject, ONE, TWO, 5).unwrap();
    po_request(&mut book, subject, ONE, *b"SECTOR3\0", 6).unwrap();
    po_approve(&mut book, &subject, &TWO, 7).unwrap();
    let mut enc = Enc::new();
    po_encode(&book, &mut enc);
    let back = po_decode(&mut Dec::new(&enc.bytes)).unwrap();
    assert_eq!(back, book);
    assert_eq!(
        po_decode(&mut Dec::new(&enc.bytes[..20])),
        Err(CodecError::Truncated)
    );
    book.slots[0] = book.slots[1];
    let mut twice = Enc::new();
    po_encode(&book, &mut twice);
    assert_eq!(
        po_decode(&mut Dec::new(&twice.bytes)),
        Err(CodecError::BadValue("pointouts"))
    );

    let t = table();
    let text = "RANGE 4001 4003\n";
    let parsed = || bank_parse(text).unwrap();
    let mut bank = parsed();
    bank_assign(&mut bank, &t, &key_gufi(1)).unwrap();
    bank_assign(&mut bank, &t, &key_gufi(2)).unwrap();
    bank_release(&mut bank, &key_gufi(1));
    let bytes = |bank: &CodeBank| {
        let mut enc = Enc::new();
        bank_encode(bank, &mut enc);
        enc.bytes
    };
    let mut back = parsed();
    bank_decode(&mut back, &mut Dec::new(&bytes(&bank))).unwrap();
    assert_eq!(bytes(&back), bytes(&bank));
    assert_eq!(back, bank);
    // The next code is the one after the last issued, not the one that came back.
    assert_eq!(bank_assign(&mut back, &t, &key_gufi(1)), Ok(0o4003));
    assert_eq!(bank_code_of(&back, &key_gufi(2)), Some(0o4002));
    let refused = |bytes: &[u8], text: &str| {
        let mut bank = bank_parse(text).unwrap();
        bank_decode(&mut bank, &mut Dec::new(bytes)).unwrap_err()
    };
    let good = bytes(&bank);
    let holders = CodecError::BadValue("bank.holders");
    // Another file, without the held code.
    assert_eq!(refused(&good, "RANGE 4001 4001\n"), holders);
    assert_eq!(
        refused(&good[..good.len() - 1], text),
        CodecError::Truncated
    );
    bank.holders.push(bank.holders[0]);
    assert_eq!(refused(&bytes(&bank), text), holders);
    bank.holders.truncate(1);
    bank.cursor = CODE_MAX + 1;
    assert_eq!(
        refused(&bytes(&bank), text),
        CodecError::BadValue("bank.cursor")
    );
}
