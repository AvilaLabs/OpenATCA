//! CAT019 multilateration system status messages (Ed 1.3): the typed items decode from
//! hand-built bytes to the stated values and encode back, the other items are skipped by their
//! length and kept raw, and each rule the decoder enforces for this category is broken once.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;
use oa_asterix::cat019::*;
use oa_asterix::*;

fn dec(bytes: &[u8]) -> AsterixError {
    decode_block(bytes).unwrap_err()
}

fn one(items: &[(u8, &[u8])]) -> Vec<u8> {
    blk(19, &[rec(items)])
}

// Derivation of the bytes: CAT 19, LEN 28. FSPEC 0xFF 0xE0 sets FRN 1 to 7 (first octet, FX) and
// 8 to 10 (second octet). I019/010 is SAC 7, SIC 9. I019/000 is 2 (periodic status message).
// I019/140 is 0x001000 = 4096 counts of 1/128 s, 32 s. I019/550 is 0x50: NOGO 1 (degraded) in
// bits 8/7 and TSV (bit 5). I019/551 is 0xC0. I019/552 is one remote sensor: identification 5,
// then 0x6C (receiver 1090, transmitter 1030, status good, operational). I019/553 is 0xC8
// (reference transponder 1 good, 2 faulted). I019/600 is latitude 45 degrees, 2^28 = 0x10000000
// counts of 180/2^30 degrees, and longitude -90 degrees, -2^29 = 0xC0000000. I019/610 is 0x0140 =
// 320 counts of 0.25 m, 80 m. I019/620 is 0xF6 = -10 m.
const STATUS: [u8; 28] = [
    19, 0, 28, 0xFF, 0xE0, 7, 9, 2, 0x00, 0x10, 0x00, 0x50, 0xC0, 1, 5, 0x6C, 0xC8, 0x10, 0x00,
    0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x01, 0x40, 0xF6,
];

// REQ: OA-AST-001, OA-AST-119
#[test]
fn a_hand_built_status_message_decodes_to_its_values_and_encodes_back() {
    let (block, n) = decode_block(&STATUS).unwrap();
    assert_eq!(n, 28);
    let Block::Cat019(r) = &block else { panic!() };
    assert_eq!(r.len(), 1);
    let raw = |frn: u8, bytes: &[u8]| RawItem {
        frn,
        bytes: bytes.to_vec(),
    };
    assert_eq!(
        r[0],
        Cat019 {
            source: SourceId { sac: 7, sic: 9 },
            message_type: PERIODIC_STATUS,
            time_of_day: Some(4096),
            status: Some(SystemStatus019 {
                nogo: NOGO_DEGRADED,
                overload: false,
                time_invalid: true,
                test_target_failure: false,
            }),
            raw: vec![
                raw(5, &[0xC0]),
                raw(6, &[1, 5, 0x6C]),
                raw(7, &[0xC8]),
                raw(8, &[0x10, 0, 0, 0, 0xC0, 0, 0, 0]),
                raw(9, &[0x01, 0x40]),
                raw(10, &[0xF6]),
            ],
        }
    );
    assert_eq!(encode_block(&block).unwrap(), STATUS.to_vec());
}

// REQ: OA-AST-003, OA-AST-119
#[test]
fn a_status_with_every_flag_and_a_longer_remote_sensor_list_round_trips() {
    // 550 with NOGO 2, OVL, TSV and TTF (0xB8); 552 with three sensors; 553 extended once.
    let items: Vec<(u8, Vec<u8>)> = vec![
        (2, vec![EVENT_STATUS]),
        (4, vec![0xB8]),
        (6, vec![3, 1, 0x7C, 2, 0x00, 255, 0x7C]),
        (7, vec![0x41, 0x80]),
        (13, vec![3, 0xAA, 0xBB]),
        (14, vec![2, 0xCC]),
    ];
    let bytes = blk(19, &[raw_record(&items)]);
    let (b, n) = decode_block(&bytes).unwrap();
    assert_eq!(n, bytes.len());
    let Block::Cat019(r) = &b else { panic!() };
    assert_eq!(r[0].message_type, EVENT_STATUS);
    assert_eq!(
        r[0].status,
        Some(SystemStatus019 {
            nogo: NOGO_NOGO,
            overload: true,
            time_invalid: true,
            test_target_failure: true,
        })
    );
    let got: Vec<u8> = r[0].raw.iter().map(|x| x.frn).collect();
    assert_eq!(got, vec![6, 7, 13, 14]);
    assert_eq!(encode_block(&b).unwrap(), bytes);
}

// REQ: OA-AST-004, OA-AST-120
#[test]
fn each_cat019_rule_is_broken_once() {
    let src: &[u8] = &[1, 2];
    // Without the message type (FRN 2), which is mandatory with the source.
    let e = dec(&one(&[(1, src), (3, &[0, 0, 1])]));
    assert_eq!(e.kind, ErrorKind::MissingMandatory { frn: 2 });
    // FRN 11 and 12 are not used.
    for frn in [11, 12] {
        let e = dec(&one(&[(1, src), (2, &[2]), (frn, &[0])]));
        assert!(
            matches!(e.kind, ErrorKind::UnknownUapSlot { frn: f } if f == frn),
            "{e}"
        );
    }
    // A time of day short of its three octets, a repetition factor of zero for I019/552.
    let e = dec(&one(&[(1, src), (2, &[2]), (3, &[0, 1])]));
    assert_eq!(e.kind, ErrorKind::Truncated);
    let e = dec(&one(&[(1, src), (2, &[2]), (6, &[0])]));
    assert_eq!((e.kind, e.item), (ErrorKind::ZeroRepetition, 552));
    // A remote sensor list that runs past the record.
    let e = dec(&one(&[(1, src), (2, &[2]), (6, &[2, 1, 2, 3])]));
    assert_eq!(e.kind, ErrorKind::Truncated);
    // Any of the three spare bits of I019/550.
    for bit in [0x01, 0x02, 0x04] {
        let e = dec(&one(&[(1, src), (2, &[2]), (4, &[bit])]));
        assert_eq!((e.kind, e.item), (ErrorKind::SpareBitSet, 550), "{bit}");
    }
    // A reference transponder status whose chain never ends.
    let e = dec(&one(&[(1, src), (2, &[2]), (7, &[0x01; 40])]));
    assert_eq!(e.kind, ErrorKind::ExtensionUnterminated);
    // An explicit length of one.
    let e = dec(&one(&[(1, src), (2, &[2]), (14, &[1])]));
    assert_eq!(e.kind, ErrorKind::ExplicitLengthInvalid);
    // The encoder refuses a time of day past 24 bits and a NOGO past two bits.
    let r = Cat019 {
        source: SourceId { sac: 1, sic: 2 },
        message_type: START_OF_UPDATE_CYCLE,
        time_of_day: Some(1 << 24),
        ..Cat019::default()
    };
    let e = encode_block(&Block::Cat019(vec![r])).unwrap_err();
    assert_eq!((e.kind, e.item), (ErrorKind::ValueOutOfRange, 140));
    let r = Cat019 {
        status: Some(SystemStatus019 {
            nogo: 4,
            ..SystemStatus019::default()
        }),
        ..Cat019::default()
    };
    let e = encode_block(&Block::Cat019(vec![r])).unwrap_err();
    assert_eq!((e.kind, e.item), (ErrorKind::ValueOutOfRange, 550));
}

// REQ: OA-AST-119
#[test]
fn every_message_type_and_nogo_code_is_carried_as_sent() {
    for mt in [0u8, 1, 2, 3, 9, 255] {
        for nogo in [NOGO_OPERATIONAL, NOGO_DEGRADED, NOGO_NOGO, NOGO_UNDEFINED] {
            let r = Cat019 {
                source: SourceId { sac: 255, sic: 0 },
                message_type: mt,
                time_of_day: Some(0xFF_FFFF),
                status: Some(SystemStatus019 {
                    nogo,
                    ..SystemStatus019::default()
                }),
                raw: Vec::new(),
            };
            let b = Block::Cat019(vec![r]);
            let bytes = encode_block(&b).unwrap();
            assert_eq!(decode_block(&bytes).unwrap().0, b);
        }
    }
}
