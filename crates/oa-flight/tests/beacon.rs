//! The beacon code bank: assignment from the facility's ranges, the codes never issued, the
//! return of a code when its flight ends, and the refusal of an exhausted bank.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_flight::*;

const ZAU: [u8; 4] = *b"ZAU\0";

fn table() -> FlightTable {
    flights_new(&FlightConfig {
        capacity: 512,
        lag_floor_ms: 60_000,
        max_future_ms: 5_000,
        refusal_log: 64,
        conflict_log: 64,
        removal_log: 64,
    })
    .unwrap()
}

fn live(t: &mut FlightTable, n: u128) -> FlightKey {
    let k = key_gufi(n);
    let mut o = op_new(OP_SET_PLAN, k, ZAU, 1_000, 62_000, n as u64);
    o.state = ST_ACTIVE;
    assert_eq!(flights_apply(t, &o), Outcome::Applied);
    k
}

fn end(t: &mut FlightTable, k: FlightKey) {
    let o = op_new(OP_COMPLETE, k, ZAU, 2_000, 63_000, 9_999);
    assert_eq!(flights_apply(t, &o), Outcome::Applied);
}

// REQ: OA-FLT-048
#[test]
fn a_live_flight_gets_a_discrete_code_from_the_bank_and_keeps_it() {
    let mut t = table();
    let mut b = bank_synthetic();
    let k = live(&mut t, 1);
    let c = bank_assign(&mut b, &t, &k).unwrap();
    assert!((0o4001..=0o4177).contains(&c));
    assert!(code_is_discrete(c));
    assert_eq!(bank_assign(&mut b, &t, &k), Ok(c));
    assert_eq!(bank_code_of(&b, &k), Some(c));
    assert_eq!((bank_held(&b), b.stats.assigned), (1, 1));
    assert!(bank_check(&b));
}

// REQ: OA-FLT-048
#[test]
fn no_two_flights_hold_one_code_and_special_and_block_codes_are_never_issued() {
    // A range that spans every special code in it and the block codes.
    let mut b = bank_parse("RANGE 1200 1277\nRANGE 7400 7777\nRANGE 0000 0010\n").unwrap();
    let mut t = table();
    let mut got = Vec::new();
    for n in 0..bank_size(&b) as u128 {
        let k = live(&mut t, n + 1);
        got.push(bank_assign(&mut b, &t, &k).unwrap());
    }
    let mut sorted = got.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), got.len());
    for c in &got {
        assert!(code_is_discrete(*c), "{c:o}");
        assert_ne!(c & 0o77, 0, "{c:o} is a block code");
    }
    // JO 7110.66H Table A-1: the named codes and the ends of each reserved range.
    for s in [
        0o7500, 0o7600, 0o7700, 0o1200, 0o0000, 0o1000, 0o1201, 0o1255, 0o1277, 0o4401, 0o4453,
        0o4477, 0o7400, 0o7501, 0o7577, 0o7601, 0o7607, 0o7701, 0o7707, 0o7777,
    ] {
        assert!(!got.contains(&s), "{s:o}");
        assert!(!code_is_discrete(s));
    }
    // A block code no row reserves is barred by its last two digits alone; its neighbours are not.
    for block in [0o0100, 0o4000, 0o4100, 0o6300] {
        assert!(!code_is_reserved(block), "{block:o}");
        assert!(!code_is_discrete(block), "{block:o}");
        assert!(code_is_discrete(block + 1), "{block:o}");
        assert!(code_is_discrete(block + 0o77), "{block:o}");
    }
    assert!(bank_check(&b));
}

// REQ: OA-FLT-048
#[test]
fn a_code_comes_back_when_the_flight_ends_or_leaves_and_is_the_last_to_be_reused() {
    let mut t = table();
    let mut b = bank_parse("RANGE 2001 2003\n").unwrap();
    let (k1, k2) = (live(&mut t, 1), live(&mut t, 2));
    let c1 = bank_assign(&mut b, &t, &k1).unwrap();
    let c2 = bank_assign(&mut b, &t, &k2).unwrap();
    assert_eq!(bank_sync(&mut b, &t), 0);
    end(&mut t, k1);
    assert_eq!(bank_sync(&mut b, &t), 1);
    assert_eq!(bank_code_of(&b, &k1), None);
    // The returned code is not the next one issued.
    let k3 = live(&mut t, 3);
    let c3 = bank_assign(&mut b, &t, &k3).unwrap();
    assert_ne!(c3, c1);
    assert_ne!(c3, c2);
    // A flight removed from the table also gives its code back.
    assert!(flights_remove(&mut t, &k2, 100_000, REM_EXPLICIT));
    assert_eq!(bank_sync(&mut b, &t), 1);
    assert_eq!(b.stats.returned, 2);
    // Explicit release of a flight that holds nothing is false.
    assert!(!bank_release(&mut b, &k2));
    assert!(bank_release(&mut b, &k3));
    assert_eq!(bank_held(&b), 0);
    assert!(bank_check(&b));
}

// REQ: OA-FLT-048
#[test]
fn an_exhausted_bank_refuses_and_counts_and_a_returned_code_serves_the_next_request() {
    let mut t = table();
    let mut b = bank_parse("RANGE 3001 3002\n").unwrap();
    let keys: Vec<_> = (1..=3).map(|n| live(&mut t, n)).collect();
    assert!(bank_assign(&mut b, &t, &keys[0]).is_ok());
    assert!(bank_assign(&mut b, &t, &keys[1]).is_ok());
    assert_eq!(
        bank_assign(&mut b, &t, &keys[2]),
        Err(BankRefusal::Exhausted)
    );
    assert_eq!(
        bank_assign(&mut b, &t, &keys[2]),
        Err(BankRefusal::Exhausted)
    );
    assert_eq!(b.stats.refused_exhausted, 2);
    assert_eq!(bank_held(&b), 2);
    assert!(bank_release(&mut b, &keys[0]));
    assert!(bank_assign(&mut b, &t, &keys[2]).is_ok());
    assert!(bank_check(&b));
}

// REQ: OA-FLT-048
#[test]
fn a_flight_that_is_absent_or_ended_gets_no_code_and_is_counted() {
    let mut t = table();
    let mut b = bank_synthetic();
    assert_eq!(
        bank_assign(&mut b, &t, &key_gufi(77)),
        Err(BankRefusal::NoLiveFlight)
    );
    let k = live(&mut t, 1);
    end(&mut t, k);
    assert_eq!(bank_assign(&mut b, &t, &k), Err(BankRefusal::NoLiveFlight));
    assert_eq!(b.stats.refused_no_live_flight, 2);
    assert_eq!(bank_held(&b), 0);
}

// REQ: OA-FLT-048
#[test]
fn the_bank_text_is_ranges_of_four_octal_digits_and_anything_else_is_refused() {
    assert_eq!(bank_size(&bank_synthetic()), 126);
    assert!(matches!(
        bank_parse("RANGE 4001 4000"),
        Err(BankError::Reversed(1))
    ));
    assert!(matches!(
        bank_parse("RANGE 4001 4008"),
        Err(BankError::BadCode(1))
    ));
    assert!(matches!(
        bank_parse("RANGE 401 477"),
        Err(BankError::BadCode(1))
    ));
    assert!(matches!(
        bank_parse("# c\n\nSPAN 4001 4077"),
        Err(BankError::BadLine(3))
    ));
    assert!(matches!(
        bank_parse("RANGE 4001 4077 x"),
        Err(BankError::BadLine(1))
    ));
    assert!(matches!(
        bank_parse("RANGE 7500 7500\n"),
        Err(BankError::Empty)
    ));
    assert!(matches!(bank_parse(""), Err(BankError::Empty)));
    // Exactly the most ranges allowed parses; one more is refused.
    let most = "RANGE 4001 4001\n".repeat(MAX_RANGES);
    assert_eq!(bank_parse(&most).map(|b| bank_size(&b)), Ok(1));
    let many = "RANGE 4001 4001\n".repeat(MAX_RANGES + 1);
    assert!(matches!(bank_parse(&many), Err(BankError::TooManyRanges)));
}
