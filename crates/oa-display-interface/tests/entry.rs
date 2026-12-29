//! The entry request: round trip over seeded random requests, every named refusal, and the golden
//! vectors of docs/interface/vectors/entry/.
//! `OA_BLESS_VECTORS=1 cargo test -p oa-display-interface --test entry` rewrites the vector files.
#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]

mod common;
use common::Rng;
use oa_display_interface::request_kind as k;
use oa_display_interface::*;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/interface/vectors/entry")
}

fn name(s: &str) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[..s.len()].copy_from_slice(s.as_bytes());
    out
}

fn text(s: &str) -> Text {
    Text::from_str_clipped(s).0
}

fn bytes_of(r: &EntryRequest) -> Vec<u8> {
    let mut out = Vec::new();
    encode_request(r, &mut out).unwrap();
    out
}

/// Every kind this version defines.
const KINDS: &[u16] = &[
    k::NEXT,
    k::SELECT,
    k::ACTOR,
    k::SET_ASSIGNED,
    k::CLEAR_ASSIGNED,
    k::SET_INTERIM,
    k::CLEAR_INTERIM,
    k::OFFER_HANDOFF,
    k::ACCEPT_HANDOFF,
    k::TAKE_HANDOFF,
    k::CANCEL_HANDOFF,
    k::REQUEST_POINT_OUT,
    k::APPROVE_POINT_OUT,
    k::REFUSE_POINT_OUT,
    k::CANCEL_POINT_OUT,
    k::UNDO_LAST,
    k::UNDO,
    k::ENTER,
    k::QUIT,
    k::CTL_LINE,
    k::CTL_HALO,
    k::CTL_SEP,
    k::CTL_TRAIL,
    k::CTL_LOOK,
    k::CTL_CLEAR,
    k::CA_SUPPRESS,
    k::CA_RESTORE,
    k::CA_GROUP,
    k::CA_AREA,
    k::TERRAIN_VOLUME,
    k::TERRAIN_AIRCRAFT,
    k::TERRAIN_ALL,
    k::CA_REMOVE,
    k::EMERGENCY_ACK,
    k::SECTORS_LIST,
    k::SECTORS_MOVE,
    k::SECTORS_UNDO,
    k::SECTORS_PLAN,
    k::SECTORS_CUTOVER,
    k::SECTORS_ROLLBACK,
    k::HOLD_ENTER,
    k::HOLD_AMEND,
    k::HOLD_EFC,
    k::HOLD_NO_EFC,
    k::HOLD_CANCEL,
    k::HOLD_LIST,
    k::HOLD_STACK,
    k::SIGN_IN,
    k::SIGN_OUT,
    k::RELIEF,
    k::RELIEF_ACCEPT,
    k::RELIEF_CANCEL,
    k::RELIEF_BRIEF,
    k::VIEW_RANGE,
    k::VIEW_RANGE_STEP,
    k::VIEW_CENTRE,
    k::VIEW_CENTRE_FIX,
    k::VIEW_CENTRE_BY,
    k::VIEW_PROFILE,
    k::SUA_SET,
    k::TRACK_START,
    k::TRACK_START_AT,
    k::TRACK_DROP,
    k::TRACK_SUSPEND,
    k::TRACK_COAST,
    k::TRACK_FREE,
    k::DEPARTURE_RELEASE,
    k::DEPARTURE_WITHDRAW,
    k::DEPARTURE_HOLD,
    k::DEPARTURE_TIME,
    k::DEPARTURE_VOID,
    k::TRACK_TAG,
    k::TRACK_TAG_AT,
    k::ACQ_AREA,
    k::EMERGENCY_MARK,
    k::EMERGENCY_END,
    k::EMERGENCY_NATURE,
    k::EMERGENCY_WISHES,
    k::EMERGENCY_FUEL,
    k::EMERGENCY_PERSONS,
    k::EMERGENCY_MOVE,
    k::EMERGENCY_CHECKED,
    k::EMERGENCY_PASSED,
    k::EMERGENCY_TYPE,
    k::EMERGENCY_CLEAR,
    k::EMERGENCY_LIST,
    k::EMERGENCY_FLIGHT,
    k::AUDIT_ACK,
    k::NEIGHBOUR,
];

fn random_name(r: &mut Rng) -> [u8; 8] {
    let len = r.below(9) as usize;
    let mut out = [0u8; 8];
    for b in out.iter_mut().take(len) {
        *b = 0x21 + r.below(0x5E) as u8;
    }
    out
}

fn random_arg(r: &mut Rng, kind: ArgKind) -> Arg {
    match kind {
        ArgKind::U8 => Arg::U8(r.word() as u8),
        ArgKind::U32 => Arg::U32(r.word() as u32),
        ArgKind::I32 => Arg::I32(r.word() as i32),
        ArgKind::U64 => Arg::U64(r.word()),
        ArgKind::Name => Arg::Name(random_name(r)),
        ArgKind::Point => Arg::Point {
            lat_e7: r.word() as i32,
            lon_e7: r.word() as i32,
        },
        ArgKind::Text => {
            let len = r.below(REQUEST_TEXT_MAX as u64 + 1) as usize;
            let s: String = (0..len)
                .map(|_| char::from(0x20 + r.below(0x5F) as u8))
                .collect();
            Arg::Text(text(&s))
        }
        ArgKind::Anchor => {
            if r.below(2) == 0 {
                Arg::U32(r.word() as u32)
            } else {
                random_arg(r, ArgKind::Point)
            }
        }
    }
}

fn random_request(seed: u64) -> EntryRequest {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let kind = KINDS[r.below(KINDS.len() as u64) as usize];
    let schema = request_schema(kind).unwrap();
    let mut args: Vec<Arg> = schema
        .fixed
        .iter()
        .map(|k| random_arg(&mut r, *k))
        .collect();
    if let Some((rk, min, max)) = schema.run {
        let n = u64::from(min) + r.below(u64::from(max - min) + 1);
        args.extend((0..n).map(|_| random_arg(&mut r, rk)));
    }
    EntryRequest {
        display_seq: r.word(),
        kind,
        flags: if previewable(kind) {
            r.below(2) as u16
        } else {
            0
        },
        position: r.word() as u32,
        principal: random_name(&mut r),
        args,
    }
}

// REQ: OA-DIF-008
#[test]
fn decode_of_encode_is_the_request_and_encode_of_decode_is_the_bytes() {
    let mut seen = std::collections::BTreeSet::new();
    for seed in 1..=3_000u64 {
        let request = random_request(seed);
        seen.insert(request.kind);
        let bytes = bytes_of(&request);
        assert!(bytes.len() <= REQUEST_MAX_LEN, "seed {seed}");
        assert_eq!(&bytes[..4], b"OAER");
        assert_eq!(
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize,
            bytes.len()
        );
        let back = decode_request(&bytes).unwrap();
        assert_eq!(back, request, "seed {seed}");
        assert_eq!(bytes_of(&back), bytes, "seed {seed}");
    }
    // The seeds reach every kind the version defines.
    assert_eq!(seen.len(), KINDS.len());
}

// REQ: OA-DIF-008
#[test]
fn every_kind_the_table_lists_has_a_schema_and_no_other_number_has() {
    for kind in 0..=u16::MAX {
        assert_eq!(
            request_schema(kind).is_some(),
            KINDS.contains(&kind),
            "{kind}"
        );
    }
}

fn select() -> EntryRequest {
    EntryRequest {
        display_seq: 7,
        kind: k::SELECT,
        flags: 0,
        position: 1,
        principal: name("ALICE"),
        args: vec![Arg::U32(0xA1B2C3)],
    }
}

// REQ: OA-DIF-008
#[test]
fn a_malformed_request_is_refused_by_its_named_reason() {
    let good = bytes_of(&select());
    let with = |edit: &dyn Fn(&mut Vec<u8>)| {
        let mut b = good.clone();
        edit(&mut b);
        decode_request(&b)
    };
    use EntryDecodeError as E;
    assert_eq!(decode_request(&good[..10]), Err(E::TooShort));
    assert_eq!(with(&|b| b[0] = b'X'), Err(E::BadMagic));
    assert_eq!(
        with(&|b| b[4] = 2),
        Err(E::VersionNotSupported { found: 2 })
    );
    assert_eq!(with(&|b| b[8] += 1), Err(E::LengthMismatch));
    assert_eq!(with(&|b| b.push(0)), Err(E::LengthMismatch));
    assert_eq!(with(&|b| b[20] = 99), Err(E::UnknownKind { kind: 99 }));
    assert_eq!(with(&|b| b[22] = 2), Err(E::BadFlags));
    // PREVIEW on a kind that is not an intent.
    assert_eq!(with(&|b| b[22] = 1), Err(E::BadFlags));
    assert_eq!(with(&|b| b[36] = 0), Err(E::TrailingBytes));
    assert_eq!(with(&|b| b[36] = 9), Err(E::ArgsTruncated));
    assert_eq!(with(&|b| b[37] = 9), Err(E::UnknownArgTag { tag: 9 }));
    // An argument of another type than the kind takes.
    assert_eq!(
        with(&|b| b[37] = 3),
        Err(E::WrongArguments { kind: k::SELECT })
    );
    // The arguments run past the request: cut the last argument and fix the length.
    let mut cut = good[..good.len() - 2].to_vec();
    cut[8] = cut.len() as u8;
    assert_eq!(decode_request(&cut), Err(E::ArgsTruncated));
    // A name with a space before its padding.
    let mut named = select();
    named.principal = name("A B");
    let mut b = bytes_of(&select());
    b[28..36].copy_from_slice(&named.principal);
    assert_eq!(decode_request(&b), Err(E::BadName));
    // A text argument with a byte outside 0x20 to 0x7E.
    let ctl = EntryRequest {
        kind: k::TERRAIN_ALL,
        args: vec![Arg::U64(5), Arg::U8(2), Arg::Text(text("WHY"))],
        ..select()
    };
    let mut b = bytes_of(&ctl);
    let last = b.len() - 1;
    b[last] = 0x07;
    assert_eq!(decode_request(&b), Err(E::BadText));
    // A text over the 32 bytes a reason may take.
    let long = EntryRequest {
        args: vec![Arg::U64(5), Arg::U8(2), Arg::Text(text(&"R".repeat(33)))],
        ..ctl.clone()
    };
    assert_eq!(
        encode_request(&long, &mut Vec::new()),
        Err(EntryEncodeError::NotWellFormed(E::BadText))
    );
    // Too few and too many in a run.
    let group = |n: usize| EntryRequest {
        kind: k::CA_GROUP,
        args: [Arg::U64(1), Arg::U8(2), Arg::Text(text("R")), Arg::U32(30)]
            .into_iter()
            .chain((0..n).map(|i| Arg::U32(i as u32 + 1)))
            .collect(),
        ..select()
    };
    assert!(encode_request(&group(1), &mut Vec::new()).is_ok());
    assert!(encode_request(&group(64), &mut Vec::new()).is_ok());
    for n in [0, 65] {
        assert_eq!(
            encode_request(&group(n), &mut Vec::new()),
            Err(EntryEncodeError::NotWellFormed(E::WrongArguments {
                kind: k::CA_GROUP
            }))
        );
    }
}

// REQ: OA-DIF-008
#[test]
fn a_higher_minor_version_is_read_and_its_extra_bytes_are_skipped() {
    let good = bytes_of(&select());
    let mut b = good.clone();
    b[6] = 1;
    b.extend_from_slice(&[0xEE; 5]);
    let len = b.len() as u32;
    b[8..12].copy_from_slice(&len.to_le_bytes());
    assert_eq!(decode_request(&b).unwrap(), select());
    // The same extra bytes in a minor 0 request are refused.
    b[6] = 0;
    assert_eq!(decode_request(&b), Err(EntryDecodeError::TrailingBytes));
}

// REQ: OA-DIF-008
#[test]
fn no_byte_string_makes_the_decoder_panic() {
    let mut r = Rng(99);
    let good = bytes_of(&random_request(5));
    for _ in 0..4_000 {
        let mut b = good.clone();
        for _ in 0..1 + r.below(4) {
            let at = r.below(b.len() as u64) as usize;
            b[at] = r.word() as u8;
        }
        if r.below(3) == 0 {
            b.truncate(r.below(b.len() as u64) as usize);
        }
        // Any answer is fine; the decoder returns one.
        let _ = decode_request(&b);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_hex(path: &PathBuf) -> Vec<u8> {
    let text = std::fs::read_to_string(path).unwrap();
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    digits
        .chunks(2)
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect()
}

/// The vectors: name, what it holds, the request.
fn vectors() -> Vec<(&'static str, &'static str, EntryRequest)> {
    let mut all = base_vectors();
    all.extend(tag_vectors());
    all.extend(sector_vectors());
    all
}

fn base_vectors() -> Vec<(&'static str, &'static str, EntryRequest)> {
    vec![
        (
            "select",
            "SELECT A1B2C3 at position 1 by ALICE, display sequence 7",
            select(),
        ),
        (
            "assign_altitude",
            "ASSIGNED 24000, display sequence 8",
            EntryRequest {
                display_seq: 8,
                kind: k::SET_ASSIGNED,
                args: vec![Arg::I32(24_000)],
                ..select()
            },
        ),
        (
            "preview_handoff",
            "PREVIEW HO_OFFER 2, display sequence 9",
            EntryRequest {
                display_seq: 9,
                kind: k::OFFER_HANDOFF,
                flags: FLAG_PREVIEW,
                args: vec![Arg::U32(2)],
                ..select()
            },
        ),
        (
            "range_and_bearing",
            "RBL from a target to a fixed point, display sequence 10",
            EntryRequest {
                display_seq: 10,
                kind: k::CTL_LINE,
                args: vec![
                    Arg::U32(0xA1B2C3),
                    Arg::Point {
                        lat_e7: 413_000_000,
                        lon_e7: -879_000_000,
                    },
                ],
                ..select()
            },
        ),
        (
            "group_suppression",
            "CA_GROUP by principal 51, two members, display sequence 11, no position claimed",
            EntryRequest {
                display_seq: 11,
                kind: k::CA_GROUP,
                position: 0,
                principal: [0; 8],
                args: vec![
                    Arg::U64(51),
                    Arg::U8(2),
                    Arg::Text(text("SPECIAL OP")),
                    Arg::U32(30),
                    Arg::U32(0xAC0001),
                    Arg::U32(0xAC0002),
                ],
                ..select()
            },
        ),
        (
            "hold_enter",
            "HOLD at fix ABC, course 270, right turns, 4 minute legs, 11000 ft, EFC 14:30",
            EntryRequest {
                display_seq: 12,
                kind: k::HOLD_ENTER,
                args: vec![
                    Arg::Name(name("ABC")),
                    Arg::U32(270),
                    Arg::U8(0),
                    Arg::U8(0),
                    Arg::U32(240),
                    Arg::U8(1),
                    Arg::I32(11_000),
                    Arg::U8(1),
                    Arg::U8(14),
                    Arg::U8(30),
                ],
                ..select()
            },
        ),
        (
            "track_drop",
            "TRACK DROP of the selected flight's track, display sequence 13, no argument",
            EntryRequest {
                display_seq: 13,
                kind: k::TRACK_DROP,
                args: vec![],
                ..select()
            },
        ),
        (
            "track_start_at",
            "TRACK START AT a point, display sequence 14",
            EntryRequest {
                display_seq: 14,
                kind: k::TRACK_START_AT,
                args: vec![Arg::Point {
                    lat_e7: 413_000_000,
                    lon_e7: -879_000_000,
                }],
                ..select()
            },
        ),
        (
            "track_coast",
            "TRACK COAST of a flight by callsign, the point and age of its last report and its speed, display sequence 15",
            EntryRequest {
                display_seq: 15,
                kind: k::TRACK_COAST,
                args: vec![
                    Arg::Name(*b"UAL12\0\0\0"),
                    Arg::Point {
                        lat_e7: 413_000_000,
                        lon_e7: -879_000_000,
                    },
                    Arg::U32(60),
                    Arg::U32(360),
                ],
                ..select()
            },
        ),
    ]
}

/// The vectors of the switch-over orders.
fn sector_vectors() -> Vec<(&'static str, &'static str, EntryRequest)> {
    let order = |display_seq, kind| EntryRequest {
        display_seq,
        kind,
        args: vec![Arg::Name(*b"ZAU25\0\0\0")],
        ..select()
    };
    vec![
        (
            "sector_cutover",
            "CUTOVER of a sector, display sequence 18",
            order(18, k::SECTORS_CUTOVER),
        ),
        (
            "sector_rollback",
            "ROLLBACK of a sector, display sequence 19",
            order(19, k::SECTORS_ROLLBACK),
        ),
    ]
}

/// The vectors of the tag entries.
fn tag_vectors() -> Vec<(&'static str, &'static str, EntryRequest)> {
    vec![
        (
            "track_tag",
            "TRACK TAG of a flight by callsign onto the target of a key, display sequence 16",
            EntryRequest {
                display_seq: 16,
                kind: k::TRACK_TAG,
                args: vec![Arg::Name(*b"UAL12\0\0\0"), Arg::U32(0x4000_0007)],
                ..select()
            },
        ),
        (
            "track_tag_at",
            "TRACK TAG of a flight by callsign onto the first target near a point, display sequence 17",
            EntryRequest {
                display_seq: 17,
                kind: k::TRACK_TAG_AT,
                args: vec![
                    Arg::Name(*b"UAL12\0\0\0"),
                    Arg::Point {
                        lat_e7: 413_000_000,
                        lon_e7: -879_000_000,
                    },
                ],
                ..select()
            },
        ),
    ]
}

// REQ: OA-DIF-008
#[test]
fn the_golden_vectors_are_the_bytes_the_encoder_writes_and_decode_back() {
    let bless = std::env::var_os("OA_BLESS_VECTORS").is_some();
    for (vector, what, request) in vectors() {
        let bytes = bytes_of(&request);
        let hex_path = dir().join(format!("{vector}.hex"));
        let note_path = dir().join(format!("{vector}.txt"));
        if bless {
            std::fs::create_dir_all(dir()).unwrap();
            let lines: String = bytes.chunks(32).map(|c| hex(c) + "\n").collect();
            std::fs::write(&hex_path, lines).unwrap();
            std::fs::write(&note_path, format!("{what}\n{request:#?}\n")).unwrap();
        }
        let on_disk = read_hex(&hex_path);
        assert_eq!(on_disk, bytes, "{vector}");
        assert_eq!(decode_request(&on_disk).unwrap(), request, "{vector}");
    }
}

// REQ: OA-DIF-008
#[test]
fn the_refusal_vectors_are_refused_by_the_reason_their_names_give() {
    let bless = std::env::var_os("OA_BLESS_VECTORS").is_some();
    let good = bytes_of(&select());
    let mut bad_magic = good.clone();
    bad_magic[0] = b'X';
    let mut major_two = good.clone();
    major_two[4] = 2;
    let mut unknown_kind = good.clone();
    unknown_kind[20] = 99;
    let mut wrong_type = good.clone();
    wrong_type[37] = 3;
    for (vector, bytes, reason) in [
        ("refused_bad_magic", bad_magic, "request_bad_magic"),
        (
            "refused_major_two",
            major_two,
            "request_version_not_supported",
        ),
        ("refused_unknown_kind", unknown_kind, "request_unknown_kind"),
        ("refused_wrong_type", wrong_type, "request_wrong_arguments"),
    ] {
        let hex_path = dir().join(format!("{vector}.hex"));
        if bless {
            std::fs::create_dir_all(dir()).unwrap();
            let lines: String = bytes.chunks(32).map(|c| hex(c) + "\n").collect();
            std::fs::write(&hex_path, lines).unwrap();
            std::fs::write(
                dir().join(format!("{vector}.txt")),
                format!("refused: {reason}\n"),
            )
            .unwrap();
        }
        let on_disk = read_hex(&hex_path);
        assert_eq!(on_disk, bytes, "{vector}");
        assert_eq!(decode_request(&on_disk).unwrap_err().reason(), reason);
        let note = std::fs::read_to_string(dir().join(format!("{vector}.txt"))).unwrap();
        assert_eq!(note.trim(), format!("refused: {reason}"));
    }
}
