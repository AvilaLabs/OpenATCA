//! Kani proof harnesses (docs/VERIFICATION.md). Compiled only under `cargo kani`.
#![allow(clippy::indexing_slicing)]

use crate::common::{
    check_lon, decode_ident, encode_ident, ms_to_time128, raw_to_e7, rd, sext, take, time128_to_ms,
};
use crate::uap::Cat021Edition;
use crate::wire::walk_block;

// REQ: OA-AST-100
#[kani::proof]
#[kani::unwind(10)]
fn primitives_rd_take_sext() {
    let buf: [u8; 6] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 6);
    let input = &buf[..len];
    let start: usize = kani::any();
    let n: usize = kani::any();
    kani::assume(n <= 4);

    let mut pos = start;
    let before = pos;
    match rd(input, &mut pos, n) {
        Ok(v) => {
            assert!(before <= len && n <= len - before);
            assert_eq!(pos, before + n);
            assert!(n == 4 || u64::from(v) < 1u64 << (8 * n));
        }
        Err(_) => assert_eq!(pos, before),
    }
    let mut pos = start;
    let n: usize = kani::any();
    match take(input, &mut pos, n) {
        Ok(s) => {
            assert_eq!(s.len(), n);
            assert_eq!(pos, start + n);
            assert!(pos <= len);
        }
        Err(_) => assert_eq!(pos, start),
    }

    let raw: u32 = kani::any();
    let bits: u32 = kani::any();
    kani::assume(bits >= 1 && bits <= 32);
    let v = sext(raw, bits);
    if bits < 32 {
        assert!(i64::from(v) >= -(1i64 << (bits - 1)) && i64::from(v) < 1i64 << (bits - 1));
    }
    // The low bits are kept.
    let mask = if bits == 32 {
        u32::MAX
    } else {
        (1u32 << bits) - 1
    };
    assert_eq!(v as u32 & mask, raw & mask);
    kani::cover!(true, "primitives_rd_take_sext reaches its end");
}

// REQ: OA-AST-104
#[kani::proof]
fn time_roundtrip_24_bits() {
    let raw: u32 = kani::any();
    kani::assume(raw < 1 << 24);
    assert_eq!(ms_to_time128(time128_to_ms(raw)), raw);
    // And no input panics.
    let any: u32 = kani::any();
    let _ = (time128_to_ms(any), ms_to_time128(any));
    kani::cover!(true, "time_roundtrip_24_bits reaches its end");
}

// REQ: OA-AST-104
#[kani::proof]
#[kani::unwind(10)]
fn ident_roundtrip_any_six_octets() {
    let b: [u8; 6] = kani::any();
    if let Ok(id) = decode_ident(&b) {
        let mut out = Vec::new();
        assert!(encode_ident(&id, &mut out).is_ok());
        assert_eq!(out.as_slice(), &b[..]);
    }
    kani::cover!(true, "ident_roundtrip_any_six_octets reaches its end");
}

/// Block framing over every byte string of up to 3 octets: a short header, a LEN below three or
/// past the input, a block with LEN three (no record) and a category the crate does not carry.
/// A block with a record is six octets at least, so no input here reaches a record: the walk of
/// a record is covered by the item harnesses of `proofs_wire`. Six octets did not finish in 900 s.
/// The harness calls the walk [`crate::wire::parse_block`] is built on, with a visitor that keeps nothing: with
/// no record reachable the visitor never runs, so the framing checked is the same, without the
/// record list whose symbolic growth took the proof past its memory budget.
// REQ: OA-AST-103
#[kani::proof]
#[kani::unwind(2)]
fn parse_block_any_bytes_up_to_3() {
    let buf: [u8; 3] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 3);
    let input = &buf[..len];
    let walked = walk_block(input, 0, Cat021Edition::Ed27, |_, _, _, _| {
        unreachable!("a block of three octets or fewer has no record")
    });
    if let Ok((_, block_len, _)) = walked {
        assert!(block_len > 0 && block_len <= len);
    }
    kani::cover!(true, "parse_block_any_bytes_up_to_3 reaches its end");
}

// REQ: OA-AST-106
#[kani::proof]
fn position_conversion_is_geographic_or_refused() {
    let raw: i32 = kani::any();
    // CAT062 width: the longitude check accepts exactly +-2^25 counts, and any count it
    // accepts converts to a position within 180 degrees.
    let ok = check_lon(raw, 25).is_ok();
    assert_eq!(ok, (-(1i32 << 25)..=1 << 25).contains(&raw));
    match raw_to_e7(raw, 25) {
        Some(e) => assert!((-1_800_000_000..=1_800_000_000).contains(&e)),
        None => assert!(!ok),
    }
    kani::cover!(
        true,
        "position_conversion_is_geographic_or_refused reaches its end"
    );
}
