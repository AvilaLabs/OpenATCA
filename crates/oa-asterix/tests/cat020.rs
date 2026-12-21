//! CAT020 multilateration target reports (Ed 1.8): the typed items decode from hand-built
//! bytes to the stated values and encode back, the other items are skipped by their length and
//! kept raw, and each rule the decoder enforces for this category is broken once.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;
use oa_asterix::cat020::*;
use oa_asterix::*;

fn dec(bytes: &[u8]) -> AsterixError {
    decode_block(bytes).unwrap_err()
}

fn one(items: &[(u8, &[u8])]) -> Vec<u8> {
    blk(20, &[rec(items)])
}

// Derivation of the bytes: CAT 20, LEN 47. FSPEC 0xF7 0xAD 0x88 sets FRN 1, 2, 3, 4, 6, 7 (first
// octet, FX), 8, 10, 12, 13 (second octet, FX) and 15, 19 (third octet). I020/010 is SAC 7, SIC 9.
// I020/020 is 0x41 (MS, FX) and 0x04 (SIM). I020/140 is 0x012345 counts of 1/128 s. I020/041 is
// latitude 45 degrees, 45 / (180 / 2^25) = 2^23 = 0x00800000, and longitude -90 degrees,
// -2^24 = 0xFF000000. I020/161 is track number 0xABC. I020/170 is 0xA8: CNF, CST and CDM 1
// (climbing). I020/070 is code 0o1234 = 0x29C. I020/090 is 1400 counts of 1/4 FL, FL 350.
// I020/220 is 0xA1B2C3. I020/245 is STI 2 (callsign, 0x80) and "AB12    " in six-bit
// characters: A 1, B 2, 1 49, 2 50, four spaces 32, 048-bit 0x042C72820820. I020/105 is 0x0640
// = 1600 counts of 6.25 ft, 10 000 ft. I020/500 is the primary 0x40 (subitem 2, the standard
// deviation of position): sigma X 0x14 (5 m), sigma Y 0x18 (6 m) and rho -2.
const REPORT: [u8; 47] = [
    20, 0, 47, 0xF7, 0xAD, 0x88, 7, 9, 0x41, 0x04, 0x01, 0x23, 0x45, 0x00, 0x80, 0x00, 0x00, 0xFF,
    0x00, 0x00, 0x00, 0x0A, 0xBC, 0xA8, 0x02, 0x9C, 0x05, 0x78, 0xA1, 0xB2, 0xC3, 0x80, 0x04, 0x2C,
    0x72, 0x82, 0x08, 0x20, 0x06, 0x40, 0x40, 0x00, 0x14, 0x00, 0x18, 0xFF, 0xFE,
];

fn typed() -> Cat020 {
    Cat020 {
        source: SourceId { sac: 7, sic: 9 },
        descriptor: Some(Trd020 {
            mode_s: true,
            ext: vec![0x04],
            ..Trd020::default()
        }),
        time_of_day: Some(0x012345),
        position: Some(RawPosition {
            lat: 0x0080_0000,
            lon: -0x0100_0000,
        }),
        track_number: Some(0xABC),
        track_status: Some(TrackStatus020 {
            tentative: true,
            extrapolated: true,
            cdm: 1,
            ..TrackStatus020::default()
        }),
        mode3a: Some(Mode3a {
            code: 0o1234,
            ..Mode3a::default()
        }),
        flight_level: Some(FlightLevel020 {
            raw: 1400,
            ..FlightLevel020::default()
        }),
        address: Some(0xA1_B2C3),
        ident: Some(Ident020 {
            sti: 2,
            ident: *b"AB12    ",
        }),
        geometric_height: Some(1600),
        accuracy: Some(Accuracy020 {
            sdp: Some(Sdp020 {
                sigma_x: 20,
                sigma_y: 24,
                rho_xy: -2,
            }),
            ..Accuracy020::default()
        }),
        ..Cat020::default()
    }
}

// REQ: OA-AST-001, OA-AST-116
#[test]
fn a_hand_built_report_decodes_to_its_values_and_encodes_back() {
    let (block, n) = decode_block(&REPORT).unwrap();
    assert_eq!(n, 47);
    let Block::Cat020(r) = &block else { panic!() };
    assert_eq!(r.len(), 1);
    assert_eq!(r[0], typed());
    assert_eq!(encode_block(&block).unwrap(), REPORT.to_vec());
    // The accessors read the first extent of the descriptor.
    let d = r[0].descriptor.as_ref().unwrap();
    assert!(d.simulated() && !d.field_monitor() && !d.test_target());
}

// REQ: OA-AST-116
#[test]
fn the_cartesian_position_the_dop_and_the_height_deviation_decode_from_written_bytes() {
    // I020/042: X = 0x000200 = 512 (256 m), Y = 0xFFFE00 = -512 (-256 m). I020/500 primary 0xA0:
    // subitems 1 (DOP: 4, 8, -) and 3 (sigma of height 0x0030, 24 m).
    let bytes = one(&[
        (1, &[1, 2]),
        (5, &[0x00, 0x02, 0x00, 0xFF, 0xFE, 0x00]),
        (19, &[0xA0, 0x00, 0x10, 0x00, 0x20, 0x00, 0x00, 0x00, 0x30]),
    ]);
    let (b, _) = decode_block(&bytes).unwrap();
    let Block::Cat020(r) = &b else { panic!() };
    assert_eq!(r[0].cartesian, Some(Cartesian020 { x: 512, y: -512 }));
    assert_eq!(
        r[0].accuracy,
        Some(Accuracy020 {
            dop: Some([16, 32, 0]),
            sdp: None,
            sdh: Some(0x30),
        })
    );
    assert_eq!(encode_block(&b).unwrap(), bytes);
}

// REQ: OA-AST-003, OA-AST-118
#[test]
fn the_other_items_are_skipped_by_their_length_kept_raw_and_round_trip() {
    // 202 (4), 100 (4), 110 (2), 210 (2), 300 (1), 310 (1), 400 (repetitive, one octet), 250
    // (repetitive, eight octets), 230 (2), 260 (7), 030 (extended, two octets), 055 (1), 050
    // (2), then RE and SP (explicit lengths).
    let items: Vec<(u8, Vec<u8>)> = vec![
        (9, vec![0, 8, 0xFF, 0xF8]),
        (11, vec![0x01, 0x23, 0x00, 0x05]),
        (14, vec![0x00, 0x40]),
        (16, vec![4, 0xFC]),
        (17, vec![3]),
        (18, vec![0x84]),
        (20, vec![3, 1, 0, 1]),
        (21, vec![1, 1, 2, 3, 4, 5, 6, 7, 0x30]),
        (22, vec![0x20, 0x31]),
        (23, vec![1, 2, 3, 4, 5, 6, 7]),
        (24, vec![0x05, 0x14]),
        (25, vec![0x1F]),
        (26, vec![0x0F, 0xFF]),
        (27, vec![3, 0xAA, 0xBB]),
        (28, vec![2, 0xCC]),
    ];
    let bytes = blk(20, &[raw_record(&items)]);
    let (b, n) = decode_block(&bytes).unwrap();
    assert_eq!(n, bytes.len());
    let Block::Cat020(r) = &b else { panic!() };
    let got: Vec<(u8, Vec<u8>)> = r[0].raw.iter().map(|x| (x.frn, x.bytes.clone())).collect();
    let want: Vec<(u8, Vec<u8>)> = items.iter().filter(|i| i.0 != 1).cloned().collect();
    assert_eq!(got, want);
    assert_eq!(encode_block(&b).unwrap(), bytes);
}

// REQ: OA-AST-117
#[test]
fn a_sensor_with_a_zero_identification_keeps_it_raw_and_a_test_target_says_so() {
    // Six zero octets after the STI octet are "no identification": kept raw, nothing typed.
    let bytes = one(&[(1, &[1, 2]), (13, &[0x80, 0, 0, 0, 0, 0, 0])]);
    let (b, _) = decode_block(&bytes).unwrap();
    let Block::Cat020(r) = &b else { panic!() };
    assert_eq!(r[0].ident, None);
    assert_eq!(r[0].raw.len(), 1);
    assert_eq!(encode_block(&b).unwrap(), bytes);
    // RAB (0x80) and TST (0x02) of the first extent.
    let bytes = one(&[(1, &[1, 2]), (2, &[0x01, 0x82])]);
    let (b, _) = decode_block(&bytes).unwrap();
    let Block::Cat020(r) = &b else { panic!() };
    let d = r[0].descriptor.as_ref().unwrap();
    assert!(d.field_monitor() && d.test_target() && !d.simulated());
}

// REQ: OA-AST-004, OA-AST-117
#[test]
fn each_cat020_rule_is_broken_once() {
    let src: &[u8] = &[1, 2];
    // Without the data source identifier.
    let e = dec(&one(&[(3, &[0, 0, 1])]));
    assert_eq!(e.kind, ErrorKind::MissingMandatory { frn: 1 });
    // A time of day short of its octets, a position of seven octets.
    let e = dec(&one(&[(1, src), (3, &[0, 1])]));
    assert_eq!(e.kind, ErrorKind::Truncated);
    let e = dec(&one(&[(1, src), (4, &[0, 0, 0, 0, 0, 0, 0])]));
    assert_eq!(e.kind, ErrorKind::Truncated);
    // A latitude past 90 degrees (2^24 + 1 counts) and a longitude past 180 (2^25 + 1).
    let e = dec(&one(&[(1, src), (4, &[1, 0, 0, 1, 0, 0, 0, 0])]));
    assert_eq!((e.kind, e.item), (ErrorKind::InvalidValue, 41));
    let e = dec(&one(&[(1, src), (4, &[0, 0, 0, 0, 2, 0, 0, 1])]));
    assert_eq!((e.kind, e.item), (ErrorKind::InvalidValue, 41));
    // The spare bits: track number 16/13, Mode 3/A bit 13, track status first extent, Mode C
    // 14/13, target identification 6/1 of its first octet, Mode 2 bit 13.
    for (frn, bytes, item) in [
        (6, vec![0x10, 0x01], 161),
        (8, vec![0x10, 0x01], 70),
        (7, vec![0x01, 0x02], 170),
        (11, vec![0x10, 0, 0, 0], 100),
        (13, vec![0x01, 0, 0, 0, 0, 0, 1], 245),
        (26, vec![0x10, 0], 50),
    ] {
        let e = dec(&one(&[(1, src), (frn, &bytes)]));
        assert_eq!(
            (e.kind, e.item),
            (ErrorKind::SpareBitSet, item),
            "I020/{item}"
        );
    }
    // A character the six-bit code has no letter for (code 27).
    let e = dec(&one(&[(1, src), (13, &[0x40, 27 << 2, 0, 0, 0, 0, 1])]));
    assert_eq!((e.kind, e.item), (ErrorKind::InvalidValue, 245));
    // A repetition factor of zero in I020/400 and I020/250.
    for (frn, item) in [(20, 400), (21, 250)] {
        let e = dec(&one(&[(1, src), (frn, &[0])]));
        assert_eq!((e.kind, e.item), (ErrorKind::ZeroRepetition, item));
    }
    // I020/500: empty compound, a subitem the category does not define (the fourth), and a
    // primary that asks for an extension.
    let e = dec(&one(&[(1, src), (19, &[0x00])]));
    assert_eq!(e.kind, ErrorKind::EmptyCompound);
    let e = dec(&one(&[(1, src), (19, &[0x10, 0, 0])]));
    assert_eq!(e.kind, ErrorKind::UnknownSubitem);
    let e = dec(&one(&[(1, src), (19, &[0x81, 0x00, 0x00])]));
    assert_eq!(e.kind, ErrorKind::UnknownSubitem);
    // A descriptor whose extension never ends, a warning item whose chain never ends.
    let e = dec(&one(&[(1, src), (2, &[0x01; 40])]));
    assert_eq!(e.kind, ErrorKind::ExtensionUnterminated);
    let e = dec(&one(&[(1, src), (24, &[0x01, 0x01])]));
    assert_eq!(e.kind, ErrorKind::ExtensionUnterminated);
    // An explicit length of one and one past the record.
    let e = dec(&one(&[(1, src), (27, &[1])]));
    assert_eq!(e.kind, ErrorKind::ExplicitLengthInvalid);
    let e = dec(&one(&[(1, src), (28, &[9, 1])]));
    assert_eq!(e.kind, ErrorKind::ExplicitLengthInvalid);
    // An FSPEC with a trailing zero octet, and an empty one.
    let e = dec(&blk(20, &[vec![0x81, 0x00, 1, 2]]));
    assert_eq!(e.kind, ErrorKind::FspecNotMinimal);
    let e = dec(&blk(20, &[vec![0x00]]));
    assert_eq!(e.kind, ErrorKind::EmptyFspec);
}

// REQ: OA-AST-117
#[test]
fn the_bounds_are_admitted_at_their_edge_and_refused_one_past() {
    let src: &[u8] = &[1, 2];
    let at = |lat: i32, lon: i32| {
        let mut b = lat.to_be_bytes().to_vec();
        b.extend_from_slice(&lon.to_be_bytes());
        one(&[(1, src), (4, &b)])
    };
    for (lat, lon) in [
        (1 << 24, 1 << 25),
        (-(1 << 24), -(1 << 25)),
        (0, 0),
        (-1, -1),
    ] {
        assert!(decode_block(&at(lat, lon)).is_ok(), "{lat} {lon}");
    }
    for (lat, lon) in [
        (1 << 24 | 1, 0),
        (0, 1 << 25 | 1),
        (-(1 << 24) - 1, 0),
        (0, -(1 << 25) - 1),
    ] {
        assert_eq!(
            dec(&at(lat, lon)).kind,
            ErrorKind::InvalidValue,
            "{lat} {lon}"
        );
    }
    // The 24-bit address and the 12-bit track number take their largest value.
    let (b, _) = decode_block(&one(&[
        (1, src),
        (6, &[0x0F, 0xFF]),
        (12, &[0xFF, 0xFF, 0xFF]),
    ]))
    .unwrap();
    let Block::Cat020(r) = &b else { panic!() };
    assert_eq!(
        (r[0].address, r[0].track_number),
        (Some(0xFF_FFFF), Some(4095))
    );
    // 24-bit Cartesian coordinates take their extremes.
    let (b, _) = decode_block(&one(&[
        (1, src),
        (5, &[0x7F, 0xFF, 0xFF, 0x80, 0x00, 0x00]),
    ]))
    .unwrap();
    let Block::Cat020(r) = &b else { panic!() };
    assert_eq!(
        r[0].cartesian,
        Some(Cartesian020 {
            x: 0x7F_FFFF,
            y: -0x80_0000
        })
    );
}

// REQ: OA-AST-116
#[test]
fn the_encoder_refuses_a_value_that_does_not_fit_its_element() {
    let enc = |f: &dyn Fn(&mut Cat020)| {
        let mut r = Cat020::default();
        f(&mut r);
        encode_block(&Block::Cat020(vec![r])).unwrap_err()
    };
    let e = enc(&|r| r.time_of_day = Some(1 << 24));
    assert_eq!((e.kind, e.item), (ErrorKind::ValueOutOfRange, 140));
    let e = enc(&|r| r.address = Some(1 << 24));
    assert_eq!((e.kind, e.item), (ErrorKind::ValueOutOfRange, 220));
    let e = enc(&|r| r.track_number = Some(4096));
    assert_eq!((e.kind, e.item), (ErrorKind::ValueOutOfRange, 161));
    let e = enc(&|r| {
        r.mode3a = Some(Mode3a {
            code: 0x1000,
            ..Mode3a::default()
        })
    });
    assert_eq!((e.kind, e.item), (ErrorKind::ValueOutOfRange, 70));
    let e = enc(&|r| {
        r.flight_level = Some(FlightLevel020 {
            raw: 8192,
            ..FlightLevel020::default()
        })
    });
    assert_eq!((e.kind, e.item), (ErrorKind::ValueOutOfRange, 90));
    let e = enc(&|r| {
        r.position = Some(RawPosition {
            lat: (1 << 24) + 1,
            lon: 0,
        })
    });
    assert_eq!((e.kind, e.item), (ErrorKind::InvalidValue, 41));
    let e = enc(&|r| r.accuracy = Some(Accuracy020::default()));
    assert_eq!((e.kind, e.item), (ErrorKind::EmptyCompound, 500));
    let e = enc(&|r| {
        r.ident = Some(Ident020 {
            sti: 4,
            ident: *b"        ",
        })
    });
    assert_eq!((e.kind, e.item), (ErrorKind::ValueOutOfRange, 245));
    let e = enc(&|r| {
        r.ident = Some(Ident020 {
            sti: 0,
            ident: *b"ab      ",
        })
    });
    assert_eq!((e.kind, e.item), (ErrorKind::InvalidValue, 245));
}

// REQ: OA-AST-116
#[test]
fn a_record_with_every_typed_item_at_its_extremes_round_trips() {
    let full = Cat020 {
        source: SourceId { sac: 255, sic: 0 },
        descriptor: Some(Trd020 {
            ssr: true,
            mode_s: true,
            hf: true,
            vdl4: true,
            uat: true,
            dme: true,
            other_technology: true,
            ext: vec![0xFE],
        }),
        time_of_day: Some(0xFF_FFFF),
        position: Some(RawPosition {
            lat: -(1 << 24),
            lon: 1 << 25,
        }),
        cartesian: Some(Cartesian020 {
            x: -0x80_0000,
            y: 0x7F_FFFF,
        }),
        track_number: Some(4095),
        track_status: Some(TrackStatus020 {
            tentative: true,
            last_report: true,
            extrapolated: true,
            cdm: 3,
            manoeuvre: true,
            smoothed: true,
            ext: vec![0x80],
        }),
        mode3a: Some(Mode3a {
            not_validated: true,
            garbled: true,
            l_or_change: true,
            code: 0xFFF,
        }),
        flight_level: Some(FlightLevel020 {
            not_validated: true,
            garbled: true,
            raw: -8192,
        }),
        address: Some(0xFF_FFFF),
        ident: Some(Ident020 {
            sti: 3,
            ident: *b"Z9 A0   ",
        }),
        geometric_height: Some(i16::MIN),
        accuracy: Some(Accuracy020 {
            dop: Some([65_535, 0, 1]),
            sdp: Some(Sdp020 {
                sigma_x: 65_535,
                sigma_y: 0,
                rho_xy: i16::MIN,
            }),
            sdh: Some(65_535),
        }),
        raw: Vec::new(),
    };
    let b = Block::Cat020(vec![full, Cat020::default()]);
    let bytes = encode_block(&b).unwrap();
    assert_eq!(decode_block(&bytes).unwrap().0, b);
    assert_eq!(
        encode_block(&decode_block(&bytes).unwrap().0).unwrap(),
        bytes
    );
}

// REQ: OA-AST-001
#[test]
fn two_records_in_one_block_and_a_second_block_in_a_stream() {
    let second = one(&[(1, &[3, 4]), (3, &[0, 0, 2])]);
    let two = blk(
        20,
        &[
            rec(&[(1, &[1, 2]), (3, &[0, 0, 1])]),
            rec(&[(1, &[3, 4]), (3, &[0, 0, 2])]),
        ],
    );
    let (b, n) = decode_block(&two).unwrap();
    assert_eq!(n, two.len());
    let Block::Cat020(r) = &b else { panic!() };
    assert_eq!(
        r.iter().map(|x| x.time_of_day).collect::<Vec<_>>(),
        vec![Some(1), Some(2)]
    );
    let mut stream = two.clone();
    stream.extend_from_slice(&second);
    assert_eq!(decode_stream(&stream).unwrap().len(), 2);
}
