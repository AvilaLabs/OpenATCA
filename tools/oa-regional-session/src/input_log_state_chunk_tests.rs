//! How the state digest's writer buffers: the digest does not depend on it, so only the buffer
//! itself tells where a block is cut. A write of a whole block goes straight to the hash, a smaller
//! one waits in the buffer, and the buffer is emptied into the hash before a write that would
//! take it past one block.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::{DigestWriter, CHUNK};

fn put(writer: &mut DigestWriter, len: usize) {
    writer.put(&vec![7u8; len]);
}

// Derivation: CHUNK is 8,192. A write of 8,192 bytes is a whole block: it bypasses the buffer
// (empty after) while one byte less waits in it (8,191 held).
// REQ: OA-REG-078
#[test]
fn a_whole_block_goes_to_the_hash_and_a_smaller_write_waits() {
    assert_eq!(CHUNK, 8192);
    let mut writer = DigestWriter::new();
    put(&mut writer, CHUNK);
    assert_eq!(writer.pending.len(), 0);
    put(&mut writer, CHUNK - 1);
    assert_eq!(writer.pending.len(), CHUNK - 1);
    let mut small = DigestWriter::new();
    put(&mut small, 10);
    assert_eq!(small.pending.len(), 10);
}

// Derivation: 4,096 held and 4,096 more is exactly one block: kept (8,192 held). 4,096 held and
// 4,097 more is one over: the held bytes are hashed first and only the new 4,097 are held. 4,096
// held and 10 more is under: both held (4,106).
// REQ: OA-REG-078
#[test]
fn the_buffer_is_emptied_only_before_a_write_that_passes_one_block() {
    let held = |more: usize| {
        let mut writer = DigestWriter::new();
        put(&mut writer, CHUNK / 2);
        put(&mut writer, more);
        writer.pending.len()
    };
    assert_eq!(held(CHUNK / 2), CHUNK);
    assert_eq!(held(CHUNK / 2 + 1), CHUNK / 2 + 1);
    assert_eq!(held(10), CHUNK / 2 + 10);
}

// The digest is that of the bytes in order, whatever the cuts, and the byte count is exact.
// REQ: OA-REG-078
#[test]
fn the_digest_and_the_count_do_not_depend_on_where_the_writes_were_cut() {
    let data: Vec<u8> = (0..30_000u32).map(|n| (n % 251) as u8).collect();
    let mut cuts = DigestWriter::new();
    let mut at = 0;
    for len in [1, 8191, 8192, 8193, 4096, 4096, 10, 1].iter().cycle() {
        let end = (at + len).min(data.len());
        cuts.put(&data[at..end]);
        at = end;
        if at == data.len() {
            break;
        }
    }
    assert_eq!(cuts.total, 30_000);
    let mut whole = DigestWriter::new();
    whole.put(&data);
    assert_eq!(cuts.finish(), whole.finish());
    let mut plain = oa_sha256::Sha256::new();
    plain.update(&data).unwrap();
    let mut again = DigestWriter::new();
    again.put(&data);
    assert_eq!(again.finish(), plain.finalize());
}

// Derivation: an invalid operation makes a NaN whose sign and payload the machine chooses (x86-64
// makes 0xffc0_0000, arm64 0x7fc0_0000), so the bits of a NaN are not state. The two machines'
// NaNs and one with a payload all digest as the canonical 0x7fc0_0000, while the sign of zero and
// an ordinary value keep their bits.
// REQ: OA-REG-078
#[test]
fn a_nan_is_digested_as_the_one_canonical_nan_whatever_its_bits() {
    let digest = |value: f32| {
        let mut writer = DigestWriter::new();
        writer.f32(value);
        writer.finish()
    };
    let canonical = digest(f32::from_bits(0x7fc0_0000));
    for bits in [0xffc0_0000u32, 0x7fc0_0001, 0xffff_ffff, 0x7f80_0001] {
        assert!(f32::from_bits(bits).is_nan());
        assert_eq!(digest(f32::from_bits(bits)), canonical, "{bits:#x}");
    }
    let mut raw = DigestWriter::new();
    raw.u32(0x7fc0_0000);
    assert_eq!(raw.finish(), canonical);
    assert_ne!(digest(0.0), digest(-0.0));
    assert_ne!(digest(1.5), digest(-1.5));
    assert_ne!(digest(f32::INFINITY), canonical);
}
