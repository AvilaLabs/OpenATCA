//! The messages, their field rules, their wire form and the table of where each field comes from
//! (OA-IFC-001 to OA-IFC-006).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_ifc::fields::{fields_of, Source};
use oa_ifc::message::{message_valid, RefRule};
use oa_ifc::{
    decode, encode, AckState, Body, HandoffId, Header, Held, Holder, Kind, Message, Offer, Place,
    RejectReason, Route, Target, WireError, WIRE_MAX,
};

fn header(number: u16, reference: Option<u16>) -> Header {
    Header {
        from: US,
        to: THEM,
        number,
        reference,
        from_generation: gen(0),
        to_generation: Some(gen(2)),
    }
}

/// One message of every kind, the header filled as the kind's reference rule needs.
fn samples() -> Vec<Message> {
    let f = dlh();
    let t = target("42");
    let route = Route::new(b"KMSP.DCT.BUNTS.J80.KBWI").unwrap();
    let bodies = [
        Body::Plan {
            flight: f,
            aircraft: *b"B738",
            boundary_fix: [b'B', b'U', b'N', b'T', b'S'],
            estimate_min: 23 * 60 + 45,
            level_100ft: 350,
            route,
        },
        handoff(f, "42"),
        Body::HandoffAccept {
            flight: f,
            id: id(),
            by: t,
        },
        Body::HandoffRetract {
            flight: f,
            id: id(),
            from: t,
        },
        point_out(f, "00"),
        Body::PointOutApprove { flight: f, by: t },
        Body::PointOutRefuse { flight: f, by: t },
        Body::PointOutCancel { flight: f },
        Body::Ack {
            state: AckState::HandoffOffered,
            routed: Some(t),
            id: Some(id()),
        },
        Body::Reject {
            reason: RejectReason::UnknownFlight,
            id: None,
        },
        Body::LinkRequest,
        Body::LinkAnswer,
        Body::Alive { heard: Some(7) },
        Body::HandoffConfirm {
            flight: f,
            id: id(),
        },
        Body::HandoffFail {
            flight: f,
            id: id(),
        },
        Body::Holding {
            gufi: 0xAB,
            flight: f,
            count: 70_123,
            held: Held {
                holder: Holder::Unit(US),
                offer: Some(Offer {
                    by: US,
                    id: Some(id()),
                }),
            },
        },
    ];
    bodies
        .into_iter()
        .map(|body| {
            let reference = match body.kind().reference_rule() {
                RefRule::Required => Some(321),
                _ => None,
            };
            Message {
                header: header(123, reference),
                body,
            }
        })
        .collect()
}

fn sample(kind: Kind) -> Message {
    *samples()
        .iter()
        .find(|m| m.body.kind() == kind)
        .expect("a sample of every kind")
}

// REQ: OA-IFC-001
#[test]
fn the_sixteen_kinds_have_their_own_mnemonic_and_reference_rule() {
    assert_eq!(Kind::ALL.len(), 16);
    let mut names: Vec<&str> = Kind::ALL.iter().map(|k| k.mnemonic()).collect();
    assert!(names
        .iter()
        .all(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_uppercase())));
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), 16, "no two kinds share a mnemonic");
    for kind in Kind::ALL {
        assert_eq!(Kind::from_mnemonic(kind.mnemonic().as_bytes()), Some(kind));
    }
    assert_eq!(
        Kind::from_mnemonic(b"RTI"),
        None,
        "a NAM mnemonic is not ours"
    );
    assert_eq!(Kind::from_mnemonic(b"hoi"), None);
    // The ten exchanges are the ones the neighbour answers.
    let exchanges: Vec<&str> = Kind::ALL
        .iter()
        .filter(|k| k.is_exchange())
        .map(|k| k.mnemonic())
        .collect();
    assert_eq!(
        exchanges,
        ["PLN", "HOI", "HOA", "HOR", "HOK", "HOF", "PRQ", "PAP", "PRF", "PCN"]
    );
    // Which kinds carry a reference is the requirement's table, not the code's own answer.
    let with_rule = |rule: RefRule| -> Vec<&str> {
        Kind::ALL
            .iter()
            .filter(|k| k.reference_rule() == rule)
            .map(|k| k.mnemonic())
            .collect()
    };
    assert_eq!(
        with_rule(RefRule::Required),
        ["HOA", "HOR", "PAP", "PRF", "PCN", "ACK", "REJ", "LNS"]
    );
    assert_eq!(with_rule(RefRule::Optional), ["HOI", "PRQ", "HLD"]);
    assert_eq!(
        with_rule(RefRule::Absent),
        ["PLN", "HOK", "HOF", "LNQ", "ALV"]
    );
    // A reference is required, optional or absent by kind; each other form is refused.
    for m in samples() {
        let rule = m.body.kind().reference_rule();
        assert!(message_valid(&m), "{}", m.body.kind().mnemonic());
        let mut with = m;
        with.header.reference = Some(5);
        let mut without = m;
        without.header.reference = None;
        assert_eq!(
            message_valid(&with),
            rule != RefRule::Absent,
            "{:?}",
            m.body.kind()
        );
        assert_eq!(
            message_valid(&without),
            rule != RefRule::Required,
            "{:?}",
            m.body.kind()
        );
    }
}

// REQ: OA-IFC-001
#[test]
fn a_message_number_runs_000_to_999_and_a_reference_likewise() {
    let mut m = samples()[1];
    m.header.number = 999;
    m.header.reference = Some(999);
    assert!(message_valid(&m));
    m.header.number = 1000;
    assert!(!message_valid(&m));
    m.header.number = 0;
    m.header.reference = Some(1000);
    assert!(!message_valid(&m));
    m.header.reference = Some(0);
    assert!(message_valid(&m));
}

// REQ: OA-IFC-001
#[test]
fn a_flight_is_named_in_full_by_every_message_of_it() {
    for m in samples() {
        match m.body.kind() {
            Kind::Ack | Kind::Reject | Kind::LinkRequest | Kind::LinkAnswer | Kind::Alive => {
                assert_eq!(m.body.flight(), None)
            }
            _ => {
                let f = m.body.flight().unwrap();
                let text = text(&m);
                for part in ["DLH499", "2543", "KMSP", "KBWI"] {
                    assert!(text.contains(part), "{text} names {part}");
                }
                assert_eq!(f, dlh());
            }
        }
    }
}

fn refused(mut m: Message, edit: impl Fn(&mut Message)) -> bool {
    edit(&mut m);
    let mut buf = [0u8; WIRE_MAX];
    !message_valid(&m) && encode(&m, &mut buf) == Err(WireError::Invalid)
}

// REQ: OA-IFC-002
#[test]
fn a_facility_designator_is_four_characters_a_letter_first() {
    let base = samples()[1];
    assert!(message_valid(&base));
    for bad in [*b"kzmp", *b"1ZMP", *b"KZM\0", *b"KZ P", *b"KZM-"] {
        assert!(refused(base, |m| m.header.from = bad), "{bad:?}");
        assert!(refused(base, |m| m.header.to = bad), "{bad:?}");
    }
    // Digits are allowed after the first letter: a terminal facility needs an identifier too.
    let mut ok = base;
    ok.header.from = *b"A801";
    assert!(message_valid(&ok));
}

// REQ: OA-IFC-002
#[test]
fn an_aircraft_identification_is_two_to_seven_characters_a_letter_first() {
    let base = samples()[1];
    let set = |acid: &str| {
        let mut m = base;
        let mut f = dlh();
        f.acid = [0; 7];
        f.acid[..acid.len()].copy_from_slice(acid.as_bytes());
        m.body = handoff(f, "42");
        m
    };
    assert!(message_valid(&set("AB")));
    assert!(message_valid(&set("ABCDEFG")));
    for bad in ["A", "9ABC", "AB-1", "abc"] {
        assert!(!message_valid(&set(bad)), "{bad}");
    }
    let mut gap = base;
    let mut f = dlh();
    f.acid = *b"AB\0CD\0\0";
    gap.body = handoff(f, "42");
    assert!(!message_valid(&gap), "text after a zero byte");
}

// REQ: OA-IFC-002
#[test]
fn the_code_the_level_the_position_and_the_estimate_have_their_limits() {
    let base = samples()[1];
    let with = |code: u16, at: Place| {
        let mut f = dlh();
        f.code = code;
        let mut m = base;
        m.body = Body::HandoffInitiate {
            flight: f,
            id: id(),
            at,
            to: target("42"),
        };
        m
    };
    let p = place();
    assert!(message_valid(&with(0o7777, p)));
    assert!(!message_valid(&with(0o10000, p)));
    for (lat, lon, level, ok) in [
        (90_000_000, 180_000_000, 999, true),
        (-90_000_000, -180_000_000, 0, true),
        (90_000_001, 0, 0, false),
        (-90_000_001, 0, 0, false),
        (0, 180_000_001, 0, false),
        (0, -180_000_001, 0, false),
        (0, 0, 1000, false),
    ] {
        let at = Place {
            lat_udeg: lat,
            lon_udeg: lon,
            level_100ft: level,
        };
        assert_eq!(message_valid(&with(0, at)), ok, "{lat} {lon} {level}");
    }
    let plan = samples()[0];
    let est = |minutes: u16, level: u16| {
        let mut m = plan;
        if let Body::Plan {
            estimate_min,
            level_100ft,
            ..
        } = &mut m.body
        {
            *estimate_min = minutes;
            *level_100ft = level;
        }
        m
    };
    assert!(message_valid(&est(1439, 999)));
    assert!(!message_valid(&est(1440, 0)));
    assert!(!message_valid(&est(0, 1000)));
}

// REQ: OA-IFC-002
#[test]
fn the_type_the_boundary_fix_and_the_route_have_their_limits() {
    let plan = samples()[0];
    let edit = |f: &dyn Fn(&mut [u8; 4], &mut [u8; 5])| {
        let mut m = plan;
        if let Body::Plan {
            aircraft,
            boundary_fix,
            ..
        } = &mut m.body
        {
            f(aircraft, boundary_fix);
        }
        m
    };
    assert!(message_valid(&edit(&|a, _| *a = *b"A3\0\0")));
    assert!(
        !message_valid(&edit(&|a, _| *a = *b"A\0\0\0")),
        "one character"
    );
    assert!(
        !message_valid(&edit(&|a, _| *a = *b"3A20")),
        "a digit first"
    );
    assert!(message_valid(&edit(&|_, f| *f = *b"AB\0\0\0")));
    assert!(!message_valid(&edit(&|_, f| *f = *b"A\0\0\0\0")));
    assert!(!message_valid(&edit(&|_, f| *f = *b"ab\0\0\0")));
    assert!(Route::new(b"").is_none());
    assert!(Route::new(&[b'A'; 64]).is_some());
    assert!(Route::new(&[b'A'; 65]).is_none());
    assert!(
        Route::new(b"KMSP DCT").is_none(),
        "a space is not in the one-token form"
    );
    assert!(Route::new(b"kmsp").is_none());
    assert!(Route::new(b"A.B/C9").is_some());
}

// REQ: OA-IFC-002
#[test]
fn a_sector_is_two_characters_and_an_ack_may_route_to_none() {
    let base = samples()[1];
    for bad in [*b"a1", *b"A-", *b"A\0"] {
        assert!(
            refused(base, |m| m.body = handoff(dlh(), "42").with_sector(bad)),
            "{bad:?}"
        );
    }
    assert!(message_valid(&Message {
        header: header(1, Some(2)),
        body: Body::Ack {
            state: AckState::Alive,
            routed: None,
            id: None
        }
    }));
}

trait WithSector {
    fn with_sector(self, sector: [u8; 2]) -> Body;
}

impl WithSector for Body {
    fn with_sector(self, sector: [u8; 2]) -> Body {
        match self {
            Body::HandoffInitiate {
                flight,
                id,
                at,
                mut to,
            } => {
                to.sector = sector;
                Body::HandoffInitiate { flight, id, at, to }
            }
            other => other,
        }
    }
}

// REQ: OA-IFC-003
#[test]
fn every_field_of_every_message_has_a_row_in_wire_order_with_its_source() {
    for m in samples() {
        let kind = m.body.kind();
        let wire = text(&m);
        let tokens: Vec<&str> = wire
            .trim_start_matches('(')
            .trim_end_matches(')')
            .split(' ')
            .collect();
        let rows = fields_of(kind);
        assert_eq!(
            tokens.len(),
            1 + rows.len(),
            "{wire}: a row for each token after the mnemonic"
        );
        assert!(rows.iter().all(|r| r.kind == kind));
        assert_eq!(
            rows.iter().take(6).map(|r| r.field).collect::<Vec<_>>(),
            [
                "from",
                "to",
                "from connection",
                "to connection",
                "number",
                "reference"
            ]
        );
        let mut names: Vec<&str> = rows.iter().map(|r| r.field).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), rows.len(), "{kind:?}: one row for each field");
    }
}

// REQ: OA-IFC-003
#[test]
fn the_fields_no_public_source_states_are_marked_and_are_these() {
    let mut unsourced = Vec::new();
    for kind in Kind::ALL {
        for row in fields_of(kind) {
            match row.source {
                Source::Public(text) => assert!(
                    text.contains("NAS-IC-21009205 Rev G"),
                    "{kind:?} {}: a public source names its document and revision",
                    row.field
                ),
                Source::Ours(why) | Source::Unsourced(why) => {
                    assert!(why.len() > 20, "{kind:?} {}: a mark says why", row.field)
                }
            }
            if matches!(row.source, Source::Unsourced(_)) {
                unsourced.push(format!("{} {}", kind.mnemonic(), row.field));
            }
        }
    }
    // A new unsourced field is a decision: it has to be added here, and to the report.
    assert_eq!(
        unsourced,
        [
            "PAP code",
            "PRF code",
            "PCN acid",
            "PCN code",
            "PCN departure",
            "PCN destination",
            "ACK state"
        ]
    );
}

// REQ: OA-IFC-004
#[test]
fn what_decode_accepts_encode_gives_back_and_what_encode_makes_decode_reads() {
    for m in samples() {
        let b = bytes(&m);
        assert_eq!(decode(&b), Ok(m), "{}", text(&m));
        let mut buf = [0u8; WIRE_MAX];
        let n = encode(&decode(&b).unwrap(), &mut buf).unwrap();
        assert_eq!(&buf[..n], b.as_slice());
    }
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    for _ in 0..3000 {
        let m = rng.message();
        let b = bytes(&m);
        assert_eq!(decode(&b), Ok(m), "{}", String::from_utf8_lossy(&b));
    }
}

// REQ: OA-IFC-004
#[test]
fn the_wire_form_of_a_handoff_is_the_one_in_the_module_notes() {
    let m = Message {
        header: header(123, None),
        body: handoff(dlh(), "42"),
    };
    assert_eq!(
        text(&m),
        "(HOI KZMP KZDC 4294967296 4294967298 123 - DLH499 2543 KMSP KBWI KZMP 1 1 +45123456 -93123456 349 KZDC 42)"
    );
    let plan = samples()[0];
    assert_eq!(
        text(&plan),
        "(PLN KZMP KZDC 4294967296 4294967298 123 - DLH499 2543 KMSP KBWI B738 BUNTS 2345 350 KMSP.DCT.BUNTS.J80.KBWI)"
    );
    let ack = sample(Kind::Ack);
    assert_eq!(
        text(&ack),
        "(ACK KZMP KZDC 4294967296 4294967298 123 321 2 KZDC 42 KZMP 1 1)"
    );
    let none = Message {
        header: header(5, Some(6)),
        body: Body::Ack {
            state: AckState::Alive,
            routed: None,
            id: None,
        },
    };
    assert_eq!(
        text(&none),
        "(ACK KZMP KZDC 4294967296 4294967298 005 006 9 - - - - -)"
    );
    // Zero is written as +0 and a negative number never has -0.
    let zero = Message {
        header: header(0, None),
        body: Body::HandoffInitiate {
            flight: dlh(),
            id: id(),
            at: Place {
                lat_udeg: 0,
                lon_udeg: -1,
                level_100ft: 0,
            },
            to: Target {
                unit: THEM,
                sector: *b"00",
            },
        },
    };
    assert!(
        text(&zero).contains(" +0 -1 000 KZDC 00)"),
        "{}",
        text(&zero)
    );
}

fn error_of(frame: &str) -> WireError {
    decode(frame.as_bytes()).unwrap_err()
}

// REQ: OA-IFC-005
#[test]
fn a_frame_that_is_not_one_canonical_message_is_refused_and_not_repaired() {
    let good = "(HOI KZMP KZDC 4294967296 4294967298 123 - DLH499 2543 KMSP KBWI KZMP 1 1 +45123456 -93123456 349 KZDC 42)";
    assert!(decode(good.as_bytes()).is_ok());
    assert_eq!(error_of(""), WireError::Empty);
    assert_eq!(error_of(&good[1..]), WireError::Parentheses);
    assert_eq!(error_of(&good[..good.len() - 1]), WireError::Parentheses);
    assert_eq!(error_of(&format!(" {good}")), WireError::Parentheses);
    assert_eq!(
        error_of(&good.replace("HOI", "XYZ")),
        WireError::UnknownKind
    );
    assert_eq!(
        error_of(&good.replace("HOI", "hoi")),
        WireError::UnknownKind
    );
    assert_eq!(error_of(&good.replace(" 42)", ")")), WireError::TokenCount);
    assert_eq!(
        error_of(&good.replace(" 42)", " 42 42)")),
        WireError::TokenCount
    );
    // The token that is wrong is named (0 is the mnemonic).
    for (from, to, at) in [
        ("KZMP", "kzmp", 1),
        ("KZDC", "KZ", 2),
        (" 4294967296 ", " 04294967296 ", 3),
        (" 4294967298 ", " 4x ", 4),
        (" 123 ", " 1234 ", 5),
        (" - ", " 12 ", 6),
        ("DLH499", "D", 7),
        ("2543", "2583", 8),
        ("2543", "254", 8),
        (" 1 1 ", " 01 1 ", 12),
        (" 1 1 ", " 1 4294967296 ", 13),
        ("+45123456", "45123456", 14),
        ("+45123456", "+045123456", 14),
        ("-93123456", "-0", 15),
        ("349", "34", 16),
        ("KZDC 42)", "KZDC a2)", 18),
    ] {
        let frame = good.replacen(from, to, 1);
        assert_eq!(error_of(&frame), WireError::Token(at), "{frame}");
    }
    assert_eq!(
        error_of(&good.replace(" 349 ", "  349 ")),
        WireError::Token(16)
    );
    assert_eq!(
        error_of(&good.replace("+45123456", "+99000000")),
        WireError::Invalid
    );
    assert_eq!(
        error_of(&good.replace(" 349 ", " 999 ").replace("999", "1000")),
        WireError::Token(16)
    );
}

/// A statement of ours about the flight, answering nothing.
fn stated(gufi: u128, held: Held) -> Message {
    Message {
        header: header(123, None),
        body: Body::Holding {
            gufi,
            flight: dlh(),
            count: 7,
            held,
        },
    }
}

// REQ: OA-IFC-004, OA-IFC-032
#[test]
fn each_thing_a_side_can_hold_of_a_flight_has_its_own_wire_form() {
    const HEAD: &str = "(HLD KZMP KZDC 4294967296 4294967298 123 - ";
    let offer = |by, id| Some(Offer { by, id });
    for (gufi, holder, offer, tail) in [
        (
            0,
            Holder::NotHeld,
            None,
            "- DLH499 2543 KMSP KBWI 7 - - - -)",
        ),
        (
            0,
            Holder::Nobody,
            None,
            "- DLH499 2543 KMSP KBWI 7 0 - - -)",
        ),
        (
            0,
            Holder::Unlike,
            None,
            "- DLH499 2543 KMSP KBWI 7 1 - - -)",
        ),
        (
            0,
            Holder::Another,
            None,
            "- DLH499 2543 KMSP KBWI 7 2 - - -)",
        ),
        (
            0,
            Holder::LetGo,
            offer(US, None),
            "- DLH499 2543 KMSP KBWI 7 3 KZMP - -)",
        ),
        (
            0xAB,
            Holder::Unit(THEM),
            offer(THEM, None),
            "000000000000000000000000000000AB DLH499 2543 KMSP KBWI 7 KZDC KZDC - -)",
        ),
        (
            u128::MAX,
            Holder::Unit(US),
            offer(US, Some(id())),
            "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF DLH499 2543 KMSP KBWI 7 KZMP KZMP 1 1)",
        ),
    ] {
        let m = stated(gufi, Held { holder, offer });
        assert_eq!(text(&m), format!("{HEAD}{tail}"));
        assert_eq!(decode(&bytes(&m)), Ok(m));
    }
    // An offer is between the two facilities, and its identity is the offering one's.
    let elsewhere = HandoffId {
        unit: *b"CZWG",
        ..id()
    };
    for wrong in [
        offer(*b"CZWG", None),
        offer(*b"CZWG", Some(elsewhere)),
        offer(THEM, Some(id())),
    ] {
        let m = stated(
            0,
            Held {
                holder: Holder::Nobody,
                offer: wrong,
            },
        );
        assert!(!message_valid(&m), "{wrong:?}");
    }
    // Nor is a flight that is not held offered.
    for holder in [Holder::NotHeld, Holder::Unlike] {
        let offer = offer(US, Some(id()));
        assert!(!message_valid(&stated(0, Held { holder, offer })));
    }
    let frame = |gufi: &str, held: &str| format!("{HEAD}{gufi} DLH499 2543 KMSP KBWI 7 {held})");
    let short = "0".repeat(31) + "1";
    assert!(decode(frame(&short, "- - - -").as_bytes()).is_ok());
    for gufi in [
        "0",
        &"0".repeat(32),
        &"0".repeat(31),
        &("0".repeat(31) + "a"),
    ] {
        assert_eq!(
            error_of(&frame(gufi, "- - - -")),
            WireError::Token(7),
            "{gufi}"
        );
    }
    assert_eq!(error_of(&frame("-", "4 - - -")), WireError::Token(13));
    assert!(decode(frame("-", "0 KZMP 1 -").as_bytes()).is_err());
    assert!(decode(frame("-", "0 - 1 1").as_bytes()).is_err());
    assert_eq!(
        oa_ifc::peek_header(frame("-", "4 - - -").as_bytes()),
        None,
        "a statement that cannot be read is not answered"
    );
}

// REQ: OA-IFC-005
#[test]
fn a_reference_is_refused_where_the_kind_has_none_and_needed_where_it_must_have_one() {
    let frame = |kind: &str, rest: &str| format!("({kind} KZMP KZDC 4294967296 4294967298 {rest})");
    assert_eq!(error_of(&frame("LNQ", "001 002")), WireError::Token(6));
    assert_eq!(error_of(&frame("LNS", "001 -")), WireError::Token(6));
    assert!(decode(frame("LNS", "001 000").as_bytes()).is_ok());
    assert!(decode(frame("LNQ", "001 -").as_bytes()).is_ok());
    assert_eq!(
        error_of(&frame("REJ", "001 002 09 - - -")),
        WireError::Token(7)
    );
    assert_eq!(
        error_of(&frame("REJ", "001 002 00 - - -")),
        WireError::Token(7)
    );
    assert!(decode(frame("REJ", "001 002 08 - - -").as_bytes()).is_ok());
    assert_eq!(
        error_of(&frame("ACK", "001 002 0 - - - - -")),
        WireError::Token(7)
    );
    assert_eq!(
        error_of(&frame("ACK", "001 002 9 KZDC - - - -")),
        WireError::Token(9)
    );
    // A handoff's identity is three tokens or three `-`, not a mixture.
    assert_eq!(
        error_of(&frame("ACK", "001 002 9 - - KZMP - -")),
        WireError::Token(11)
    );
    // A connection of no start is no connection.
    assert_eq!(error_of("(LNQ KZMP KZDC 1 - 001 -)"), WireError::Invalid);
}

// REQ: OA-IFC-005
#[test]
fn no_one_byte_change_to_a_frame_gives_another_message_that_does_not_round_trip() {
    let mut accepted = 0u32;
    for m in samples() {
        let b = bytes(&m);
        for at in 0..b.len() {
            for replacement in [
                b' ', b'0', b'7', b'9', b'A', b'z', b'(', b')', b'-', b'+', 0, 0xFF,
            ] {
                let mut mutated = b.clone();
                mutated[at] = replacement;
                if let Ok(other) = decode(&mutated) {
                    accepted += 1;
                    assert_eq!(bytes(&other), mutated, "accepted but not canonical");
                }
            }
        }
    }
    assert!(accepted > 100, "the property is not vacuous");
}

// REQ: OA-IFC-006
#[test]
fn a_message_is_at_most_192_bytes_and_the_longest_one_fits() {
    let mut f = dlh();
    f.acid = *b"ABCDEFG";
    let route = Route::new(&[b'A'; 64]).unwrap();
    let wide_header = Header {
        from_generation: u64::MAX,
        to_generation: Some(u64::MAX),
        ..header(999, None)
    };
    let widest = HandoffId {
        unit: US,
        session: u32::MAX,
        counter: u32::MAX,
    };
    let plan = Message {
        header: wide_header,
        body: Body::Plan {
            flight: f,
            aircraft: *b"ABCD",
            boundary_fix: *b"ABCDE",
            estimate_min: 1439,
            level_100ft: 999,
            route,
        },
    };
    let n = bytes(&plan).len();
    assert!(n <= WIRE_MAX, "{n}");
    assert_eq!(WIRE_MAX, 192);
    assert_eq!(decode(&[b'('; WIRE_MAX + 1]), Err(WireError::TooLong));
    assert_eq!(decode(&[b'('; WIRE_MAX]), Err(WireError::Parentheses));
    let wide = Message {
        header: wide_header,
        body: Body::HandoffInitiate {
            flight: f,
            id: widest,
            at: Place {
                lat_udeg: -90_000_000,
                lon_udeg: -180_000_000,
                level_100ft: 999,
            },
            to: target("ZZ"),
        },
    };
    assert!(bytes(&wide).len() <= WIRE_MAX);
    let statement = Message {
        header: Header {
            reference: Some(999),
            ..wide_header
        },
        body: Body::Holding {
            gufi: u128::MAX,
            flight: f,
            count: u32::MAX,
            held: Held {
                holder: Holder::Unit(US),
                offer: Some(Offer {
                    by: US,
                    id: Some(widest),
                }),
            },
        },
    };
    assert!(bytes(&statement).len() <= WIRE_MAX);
    let mut rng = Rng(77);
    for _ in 0..2000 {
        assert!(bytes(&rng.message()).len() <= WIRE_MAX);
    }
}
