//! The table of holds as bytes (OA-REG-152).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::HoldEntry;

const LIMITS: Config = Config {
    efc_warn_ns: 600,
    max_efc_ahead_ns: 7200,
};

fn entry(flight: u64, efc: Efc) -> HoldEntry {
    HoldEntry {
        flight,
        fix: *b"FIXA\0\0\0\0",
        course_deg: 90,
        turn: Turn::Left,
        leg: Leg::DistanceTenthNm(40),
        altitude_ft: Some(8_000),
        efc,
    }
}

/// Two holds, one amended, one refusal counted.
fn original() -> HoldTable {
    let mut table = HoldTable::new(LIMITS).unwrap();
    table.enter(&entry(2, Efc::At(100)), 1, 10).unwrap();
    table.enter(&entry(1, Efc::NotStated), 2, 11).unwrap();
    assert!(table.enter(&entry(1, Efc::NotStated), 2, 12).is_err());
    table
}

fn written(table: &HoldTable) -> Vec<u8> {
    let mut enc = Enc::new();
    hold_table_encode(table, &mut enc);
    enc.bytes
}

fn read(bytes: &[u8]) -> Result<HoldTable, CodecError> {
    let mut table = HoldTable::new(LIMITS).unwrap();
    let mut dec = Dec::new(bytes);
    hold_table_decode(&mut table, &mut dec)?;
    dec.finish()?;
    Ok(table)
}

// REQ: OA-REG-152
#[test]
fn the_table_read_back_holds_the_same_and_gives_the_same_next_version() {
    let mut live = original();
    let mut back = read(&written(&live)).unwrap();
    assert_eq!(written(&back), written(&live));
    assert!(back.same_state(&live));
    assert_eq!(back.counts(), live.counts());
    let next = entry(3, Efc::At(200));
    assert_eq!(back.enter(&next, 1, 20), live.enter(&next, 1, 20));
}

// REQ: OA-REG-152
#[test]
fn a_table_that_does_not_fit_is_refused_by_field() {
    let refused = |change: fn(&mut HoldTable)| {
        let mut table = original();
        change(&mut table);
        read(&written(&table)).map(|_| ()).unwrap_err()
    };
    let field = CodecError::BadValue;
    assert_eq!(refused(|t| t.config.efc_warn_ns = 1), field("holds.config"));
    assert_eq!(refused(|t| t.holds.swap(0, 1)), field("holds.table"));
    assert_eq!(refused(|t| t.last_version = 0), field("holds.table"));
    let bytes = written(&original());
    let cut = read(&bytes[..bytes.len() - 1]).map(|_| ());
    assert_eq!(cut, Err(CodecError::Truncated));
}
