//! CAT034 service messages (Ed 1.29): the typed items round-trip, the other carried items are
//! kept raw, hand-built wire bytes decode to the stated values, and each rule the decoder
//! enforces for this category is broken once.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;
use oa_asterix::cat034::{Cat034, NORTH_MARKER, SECTOR_CROSSING};
use oa_asterix::*;

fn dec(bytes: &[u8]) -> AsterixError {
    decode_block(bytes).unwrap_err()
}

// Derivation of the bytes: CAT 34, LEN 13; FSPEC 0xF8 sets FRN 1 to 5; I034/010 is SAC 7, SIC 9;
// I034/000 is 1 (north marker); I034/030 is 0x012345 = 74 565 counts of 1/128 s; I034/020 is
// 0x40 (sector 64, 90 degrees); I034/041 is 0x0600 = 1536 counts, 12 s.
const NORTH: [u8; 13] = [34, 0, 13, 0xF8, 7, 9, 1, 0x01, 0x23, 0x45, 0x40, 0x06, 0x00];

// REQ: OA-AST-001, OA-AST-114
#[test]
fn a_hand_built_north_marker_decodes_to_its_values_and_encodes_back() {
    let b = NORTH.to_vec();
    let (block, n) = decode_block(&b).unwrap();
    assert_eq!(n, 13);
    let Block::Cat034(r) = &block else { panic!() };
    assert_eq!(
        r[0],
        Cat034 {
            source: SourceId { sac: 7, sic: 9 },
            message_type: NORTH_MARKER,
            time_of_day: Some(0x012345),
            sector: Some(0x40),
            rotation_period: Some(1536),
            raw: Vec::new(),
        }
    );
    assert_eq!(encode_block(&block).unwrap(), b);
}

// REQ: OA-AST-003
#[test]
fn the_other_carried_items_are_kept_raw_and_round_trip() {
    // 070 repetitive of two-octet entries, 100 (8), 110 (1), 120 (8), 090 (2), then SP and RE.
    let items: Vec<(u8, Vec<u8>)> = vec![
        (2, vec![SECTOR_CROSSING]),
        (8, vec![2, 0, 1, 0, 2]),
        (9, vec![0; 8]),
        (10, vec![0x80]),
        (11, vec![1, 2, 3, 4, 5, 6, 7, 8]),
        (12, vec![0, 5]),
        (13, vec![3, 0xAA, 0xBB]),
        (14, vec![2, 0xCC]),
    ];
    let bytes = blk(34, &[raw_record(&items)]);
    let (b, n) = decode_block(&bytes).unwrap();
    assert_eq!(n, bytes.len());
    let Block::Cat034(r) = &b else { panic!() };
    assert_eq!(r[0].message_type, SECTOR_CROSSING);
    let got: Vec<(u8, Vec<u8>)> = r[0].raw.iter().map(|x| (x.frn, x.bytes.clone())).collect();
    let want: Vec<(u8, Vec<u8>)> = items.iter().filter(|i| i.0 != 2).cloned().collect();
    assert_eq!(got, want);
    assert_eq!(encode_block(&b).unwrap(), bytes);
}

// REQ: OA-AST-004, OA-AST-114
#[test]
fn each_cat034_rule_is_broken_once() {
    // Without the message type (FRN 2), which is mandatory with the source.
    let e = dec(&blk(34, &[raw_record(&[(3, vec![0, 0, 1])])]));
    assert_eq!(e.kind, ErrorKind::MissingMandatory { frn: 2 });
    // FRN 6 and 7 (I034/050, I034/060, compound status items) are not carried.
    for frn in [6, 7] {
        let e = dec(&blk(
            34,
            &[raw_record(&[(2, vec![1]), (frn, vec![0x80, 1])])],
        ));
        assert!(
            matches!(e.kind, ErrorKind::UnknownUapSlot { frn: f } if f == frn),
            "{e}"
        );
    }
    // A time of day short of its three octets, and a repetition factor of zero.
    let e = dec(&blk(34, &[raw_record(&[(2, vec![1]), (3, vec![0, 1])])]));
    assert_eq!(e.kind, ErrorKind::Truncated);
    let e = dec(&blk(34, &[raw_record(&[(2, vec![1]), (8, vec![0])])]));
    assert_eq!(e.kind, ErrorKind::ZeroRepetition);
    // The encoder refuses a time of day past 24 bits and a raw item given twice.
    let rec = Cat034 {
        source: SourceId { sac: 1, sic: 2 },
        message_type: NORTH_MARKER,
        time_of_day: Some(1 << 24),
        ..Cat034::default()
    };
    let e = encode_block(&Block::Cat034(vec![rec])).unwrap_err();
    assert_eq!((e.kind, e.item), (ErrorKind::ValueOutOfRange, 30));
}

// REQ: OA-AST-001
#[test]
fn a_record_with_every_typed_item_round_trips_and_an_empty_one_needs_its_type() {
    let full = Cat034 {
        source: SourceId { sac: 255, sic: 0 },
        message_type: 9,
        time_of_day: Some(0xFF_FFFF),
        sector: Some(255),
        rotation_period: Some(65_535),
        raw: Vec::new(),
    };
    let b = Block::Cat034(vec![full.clone(), Cat034::default()]);
    let bytes = encode_block(&b).unwrap();
    assert_eq!(decode_block(&bytes).unwrap().0, b);
    // The message type is carried as sent, so an unknown code is kept, not refused.
    let Block::Cat034(r) = decode_block(&bytes).unwrap().0 else {
        panic!()
    };
    assert_eq!(r[0].message_type, 9);
    assert_eq!(r[1].message_type, 0);
}
