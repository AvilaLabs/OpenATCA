//! The entry request in the session (row w2-73, OA-DIF-009 to OA-DIF-011): every grammar entry
//! reads into a request and back to the same action, a request is checked by the grammar's rules
//! with the grammar's texts, a claim is checked against the sign-in, the request is logged and
//! replays, and a log written before the record existed replays as it did.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::entry_request::{
    action_for, check_claim, parse_request, request_for, ARGUMENT_OUT_OF_RANGE, NO_CLAIM,
    POSITION_NOT_ACTOR, PRINCIPAL_NOT_SIGNED_IN,
};
use crate::input_log::{encode_input, replay_log, Evidence, InputLogWriter, LogInput};
use crate::operator::parse_action;
use crate::runtime::regional_adaptation_sha256;
use crate::scale_run::{centre_for, new_runtime, profile_for};
use oa_display_interface::{
    decode_request, encode_request, request_kind as k, Arg, EntryRequest, Text,
};

/// One line of every verb and form the two grammars read.
const LINES: &[&str] = &[
    "NEXT",
    "QUIT",
    "UNDO",
    "ENTER",
    "SELECT A43B91",
    "SELECT 0xabc101",
    "ACTOR 1",
    "ACTOR 2",
    "ASSIGNED 24000",
    "ASSIGNED -100",
    "UNASSIGNED",
    "INTERIM 11000",
    "CLEAR_INTERIM",
    "HO_OFFER 1",
    "HO_ACCEPT 2",
    "HO_TAKE 1",
    "HO_CANCEL 2",
    "PO_REQUEST 1",
    "PO_APPROVE 2",
    "PO_REFUSE 1",
    "PO_CANCEL 2",
    "PREVIEW ASSIGNED 31000",
    "PREVIEW HO_OFFER 2",
    "RBL ABC101 ABC102",
    "RBL ABC101 41.5,-87.25",
    "RBL 41.5,-87.25 -33.1234567,179.9999999",
    "HALO ABC101 5.5",
    "HALO ABC101 0.1",
    "HALO ABC101 100",
    "SEP ABC101 ABC102",
    "TRAIL 4",
    "TRAIL 0",
    "LOOK ZAU12",
    "LOOK ABCDEFGH",
    "CLEAR RBL",
    "CLEAR HALO",
    "CLEAR SEP",
    "CLEAR LOOK",
    "CLEAR ALL",
    "CA_SUPPRESS AC0001",
    "CA_RESTORE 7",
    "CA_GROUP 51 operate 30 ac0001,0xac0002 SPECIAL OP",
    "CA_GROUP 1 configure 1 1 R",
    "CA_INHIBIT 51 operate 60 1000 5000 41,-87/41,-86/42,-86 TEST AREA",
    "TERRAIN_INHIBIT 51 operate 3 VOLUME THREE",
    "TERRAIN_INHIBIT_AIRCRAFT 51 operate AC0001 VFR NO CLEARANCE",
    "TERRAIN_INHIBIT_AIRCRAFT 51 monitor AC0001 BELOW_MIN_KNOWN LOW ROUTE",
    "TERRAIN_INHIBIT_ALL 51 configure MAINTENANCE",
    "CA_REMOVE 51 operate pair 4 DONE",
    "CA_REMOVE 51 operate terrain-aircraft 9 DONE",
    "CA_REMOVE 51 operate terrain-all 1 DONE",
    "CA_REMOVE 51 operate emergency 2 DONE",
    "EMERGENCY_ACK 51 operate AC0001 7700 SEEN",
    "EMERGENCY_ACK 51 monitor 0xac0002 7400 SEEN BY CONTROLLER",
    "EMERGENCY",
    "EMERGENCY ac0001",
    "EMERGENCY_END 1 LANDED SAFE",
    "EMERGENCY_NATURE 1 SMOKE IN COCKPIT",
    "EMERGENCY_WISHES 1 LAND ORD RWY 4L",
    "EMERGENCY_FUEL 1 45",
    "EMERGENCY_PERSONS 1 3",
    "EMERGENCY_MOVE 1",
    "EMERGENCY_CHECKED 1",
    "EMERGENCY_PASSED 1",
    "EMERGENCY_TYPE 1 B738",
    "EMERGENCY_CLEAR 1 FUEL",
    "EMERGENCY_LIST 2",
    "SECTORS",
    "SECTORS UNDO",
    "SECTORS MOVE ZAU25,ZAU26 TO POS2",
    "SECTORS PLAN MOVE A1 TO ABCDEFG8",
    "CUTOVER ZAU25",
    "ROLLBACK ABCDEFG8",
    "HOLD FIX=ABC CRS=270 TURN=R LEG=60S",
    "HOLD FIX=ABC CRS=360 TURN=L LEG=2.5NM ALT=11000 EFC=1430",
    "HOLD AMEND FIX=XYZ CRS=1 TURN=L LEG=1S EFC=0000",
    "HOLD EFC 2359",
    "HOLD NOEFC",
    "HOLD CANCEL",
    "HOLDS",
    "HOLDS FIX=ABC",
    "SIGNIN 1 ALICE",
    "SIGNOUT 2",
    "RELIEF 1 BOB",
    "ACCEPT RELIEF 1 BOB",
    "CANCEL RELIEF 2",
    "BRIEF 1 3",
    "RANGE 60",
    "RANGE IN",
    "RANGE OUT",
    "CENTRE 41.5 -87.25",
    "CENTRE FIX ORD",
    "CENTRE BY 1.5 -2.25",
    "PROFILE 250 600",
    "SUA R-2508 ACTIVE",
    "SUA W-1 INACTIVE",
    "TRACK START",
    "TRACK START AT 41.5,-87.25",
    "TRACK START AT -33.1234567,179.9999999",
    "TRACK DROP",
    "TRACK SUSPEND",
    "TRACK COAST UAL12 41.5,-87.25 60 360",
    "TRACK FREE",
    "DEPARTURE RELEASE",
    "DEPARTURE WITHDRAW",
    "TRACK TAG UAL12 40000007",
    "TRACK TAG UAL12 ABC123",
    "TRACK TAG UAL12 AT 41.5,-87.25",
    "DEPARTURE HOLD 15",
    "DEPARTURE TIME 10",
    "DEPARTURE VOID 30",
    "NBR KZDC HANDOFF",
    "NBR KZDC HANDOFF 11",
    "NBR KZDC ACCEPT",
    "NBR KZDC RETRACT",
    "NBR KZDC POINTOUT 11",
    "NBR KZDC CANCEL",
    "NBR KZDC APPROVE",
    "NBR KZDC REFUSE",
    "ACQ NORTH ON",
    "ACQ A1 OFF",
];

fn name(s: &str) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[..s.len()].copy_from_slice(s.as_bytes());
    out
}

// REQ: OA-DIF-009
#[test]
fn every_entry_of_the_grammar_reads_into_a_request_and_back_to_the_same_action() {
    for (at, line) in LINES.iter().enumerate() {
        let action = parse_action(line).unwrap_or_else(|e| panic!("{line}: {e}"));
        let request = request_for(&action, at as u64 + 1, 1, name("ALICE"));
        let mut bytes = Vec::new();
        encode_request(&request, &mut bytes).unwrap_or_else(|e| panic!("{line}: {e:?}"));
        let decoded = decode_request(&bytes).unwrap();
        assert_eq!(decoded, request, "{line}");
        assert_eq!(action_for(&decoded).unwrap(), action, "{line}");
        // The reference console's own reading of the line is that request.
        let typed = parse_request(line, at as u64 + 1, 1, name("ALICE")).unwrap();
        assert_eq!(typed, request, "{line}");
    }
}

// REQ: OA-DIF-009
#[test]
fn a_request_with_a_value_the_grammar_refuses_is_refused_by_the_grammars_own_text() {
    // Each line is one the grammar refuses; the request made of its nearest well-formed neighbour
    // with the one value changed is refused with the same text.
    type Edit = fn(&mut EntryRequest);
    let cases: &[(&str, &str, Edit)] = &[
        ("SELECT 0", "SELECT A43B91", |r| r.args = vec![Arg::U32(0)]),
        ("SELECT 2000000", "SELECT A43B91", |r| {
            r.args = vec![Arg::U32(0x0200_0000)]
        }),
        ("ACTOR 3", "ACTOR 1", |r| r.args = vec![Arg::U32(3)]),
        ("ACTOR 0", "ACTOR 1", |r| r.args = vec![Arg::U32(0)]),
        ("HO_OFFER 3", "HO_OFFER 1", |r| r.args = vec![Arg::U32(3)]),
        ("PO_CANCEL 0", "PO_CANCEL 1", |r| r.args = vec![Arg::U32(0)]),
        ("HALO ABC101 0", "HALO ABC101 1", |r| {
            r.args[1] = Arg::U32(0)
        }),
        ("HALO ABC101 100.1", "HALO ABC101 1", |r| {
            r.args[1] = Arg::U32(1001)
        }),
        ("SEP ABC101 0", "SEP ABC101 ABC102", |r| {
            r.args[1] = Arg::U32(0)
        }),
        ("LOOK abc", "LOOK ABC", |r| {
            r.args = vec![Arg::Name(name("abc"))]
        }),
        ("RBL 91,0 ABC101", "RBL 90,0 ABC101", |r| {
            r.args[0] = Arg::Point {
                lat_e7: 910_000_000,
                lon_e7: 0,
            }
        }),
        ("CA_SUPPRESS 0", "CA_SUPPRESS AC0001", |r| {
            r.args = vec![Arg::U32(0)]
        }),
        (
            "CA_GROUP 1 operate 0 1 R",
            "CA_GROUP 1 operate 1 1 R",
            |r| r.args[3] = Arg::U32(0),
        ),
        (
            "CA_GROUP 1 operate 1 0 R",
            "CA_GROUP 1 operate 1 1 R",
            |r| r.args[4] = Arg::U32(0),
        ),
        (
            "TERRAIN_INHIBIT 1 operate 0 R",
            "TERRAIN_INHIBIT 1 operate 1 R",
            |r| r.args[3] = Arg::U32(0),
        ),
        (
            "TERRAIN_INHIBIT_ALL 1 operate",
            "TERRAIN_INHIBIT_ALL 1 operate R",
            |r| r.args[2] = Arg::Text(Text::EMPTY),
        ),
        ("HOLD EFC 2400", "HOLD EFC 2359", |r| {
            r.args[0] = Arg::U8(24)
        }),
        ("HOLD EFC 1260", "HOLD EFC 2359", |r| {
            r.args[1] = Arg::U8(60)
        }),
        ("SIGNIN 3 ALICE", "SIGNIN 1 ALICE", |r| {
            r.args[0] = Arg::U32(3)
        }),
        ("SIGNOUT 0", "SIGNOUT 1", |r| r.args[0] = Arg::U32(0)),
        ("BRIEF 1 0", "BRIEF 1 1", |r| r.args[1] = Arg::U32(0)),
        ("PROFILE 70000 600", "PROFILE 250 600", |r| {
            r.args[0] = Arg::U32(70_000)
        }),
    ];
    for (bad_line, good_line, edit) in cases {
        let expected = parse_action(bad_line).expect_err(bad_line);
        let mut request = parse_request(good_line, 1, 0, [0; 8]).unwrap();
        edit(&mut request);
        assert_eq!(action_for(&request).unwrap_err(), expected, "{bad_line}");
    }
    // An empty name for a quick look has the grammar's text for a name that is not one.
    let mut look = parse_request("LOOK ABC", 1, 0, [0; 8]).unwrap();
    look.args = vec![Arg::Name([0; 8])];
    assert_eq!(
        action_for(&look).unwrap_err(),
        "LOOK needs one to eight uppercase letters or digits"
    );
    // A value no grammar text states has the request's own text.
    let mut role = parse_request("CA_GROUP 1 operate 1 1 R", 1, 0, [0; 8]).unwrap();
    role.args[1] = Arg::U8(9);
    assert_eq!(
        action_for(&role).unwrap_err(),
        "role must be monitor, operate or configure"
    );
    let mut step = parse_request("RANGE IN", 1, 0, [0; 8]).unwrap();
    step.args[0] = Arg::U8(2);
    assert_eq!(action_for(&step).unwrap_err(), ARGUMENT_OUT_OF_RANGE);
}

const SQUARE: &str = "40.0,-88.0/42.0,-88.0/42.0,-86.0/40.0,-86.0";

/// The typed line and the request made of its template with one value set: both are read, and read
/// to the same action or refused by the same text.
fn same_rule(typed: &str, template: &str, edit: impl FnOnce(&mut EntryRequest)) {
    same_rule_with(typed, parse_action(typed), template, edit);
}

/// As [`same_rule`], with the grammar's reading of `typed` given (a line past the console's limit
/// of bytes is read by the sector grammar alone).
fn same_rule_with(
    typed: &str,
    read: Result<crate::operator::Action, String>,
    template: &str,
    edit: impl FnOnce(&mut EntryRequest),
) {
    let mut request = parse_request(template, 1, 0, [0; 8]).unwrap();
    edit(&mut request);
    // The request goes over the wire first. A request the codec cannot carry is refused before the
    // engine sees it, and the grammar refuses the same entry.
    let mut bytes = Vec::new();
    if encode_request(&request, &mut bytes).is_err() {
        assert!(
            read.is_err(),
            "{typed}: the wire refuses what the grammar takes"
        );
        return;
    }
    let request = decode_request(&bytes).unwrap();
    assert_eq!(
        read,
        action_for(&request),
        "{typed}: the grammar and the entry point read it differently"
    );
}

// Derivation: each rule of the console grammar that a value of a request meets is run on the value
// either side of its edge, once typed and once as a request made from a neighbouring entry with
// that one value changed. The two read to the same action, or are refused by the same text; the
// sign-in lines of ACCEPT and CANCEL name their own verb in the refusal, which the grammar always
// did.
// REQ: OA-DIF-009, OA-DIF-012
#[test]
fn every_boundary_value_of_an_aircraft_entry_is_accepted_or_refused_alike_typed_and_as_a_request() {
    for (typed, v) in [
        ("SELECT 1", 1u32),
        ("SELECT 1FFFFFF", 0x01ff_ffff),
        ("SELECT 2000000", 0x0200_0000),
        ("SELECT 0", 0),
    ] {
        same_rule(typed, "SELECT A43B91", |r| r.args = vec![Arg::U32(v)]);
    }
    for (typed, v) in [
        ("ACTOR 0", 0u32),
        ("ACTOR 1", 1),
        ("ACTOR 2", 2),
        ("ACTOR 3", 3),
    ] {
        same_rule(typed, "ACTOR 1", |r| r.args = vec![Arg::U32(v)]);
    }
    for (typed, v) in [
        ("HO_OFFER 0", 0u32),
        ("HO_OFFER 1", 1),
        ("HO_OFFER 2", 2),
        ("HO_OFFER 3", 3),
    ] {
        same_rule(typed, "HO_OFFER 1", |r| r.args = vec![Arg::U32(v)]);
    }
    for (typed, v) in [
        ("HALO ABC101 0", 0u32),
        ("HALO ABC101 0.1", 1),
        ("HALO ABC101 100", 1000),
        ("HALO ABC101 100.1", 1001),
    ] {
        same_rule(typed, "HALO ABC101 1", |r| r.args[1] = Arg::U32(v));
    }
    for (typed, lat, lon) in [
        ("RBL 90,180 ABC101", 900_000_000, 1_800_000_000),
        ("RBL -90,-180 ABC101", -900_000_000, -1_800_000_000),
        ("RBL 90.0000001,0 ABC101", 900_000_001, 0),
        ("RBL 0,180.0000001 ABC101", 0, 1_800_000_001),
        ("RBL -90.0000001,0 ABC101", -900_000_001, 0),
    ] {
        same_rule(typed, "RBL 1,1 ABC101", |r| {
            r.args[0] = Arg::Point {
                lat_e7: lat,
                lon_e7: lon,
            }
        });
    }
    for (typed, v) in [
        ("RBL 1FFFFFF ABC101", 0x01ff_ffffu32),
        ("RBL 2000000 ABC101", 0x0200_0000),
    ] {
        same_rule(typed, "RBL 1 ABC101", |r| r.args[0] = Arg::U32(v));
    }
}

// REQ: OA-DIF-012
#[test]
fn every_boundary_value_of_a_hold_or_sector_entry_is_accepted_or_refused_alike_typed_and_as_a_request(
) {
    // Hold fields: course, turn, leg and time of day.
    let hold = "HOLD FIX=KUBBS CRS=270 TURN=R LEG=60S";
    for (typed, v) in [
        ("HOLD FIX=KUBBS CRS=0 TURN=R LEG=60S", 0u32),
        ("HOLD FIX=KUBBS CRS=1 TURN=R LEG=60S", 1),
        ("HOLD FIX=KUBBS CRS=360 TURN=R LEG=60S", 360),
        ("HOLD FIX=KUBBS CRS=361 TURN=R LEG=60S", 361),
    ] {
        same_rule(typed, hold, |r| r.args[1] = Arg::U32(v));
    }
    same_rule("HOLD FIX=KUBBS CRS=270 TURN=L LEG=60S", hold, |r| {
        r.args[2] = Arg::U8(1)
    });
    same_rule("HOLD FIX=KUBBS CRS=270 TURN=X LEG=60S", hold, |r| {
        r.args[2] = Arg::U8(2)
    });
    same_rule("HOLD FIX=KUBBS CRS=270 TURN=R LEG=60X", hold, |r| {
        r.args[3] = Arg::U8(2)
    });
    same_rule("HOLD FIX=KUBBS CRS=270 TURN=R LEG=65535S", hold, |r| {
        r.args[4] = Arg::U32(65_535)
    });
    same_rule("HOLD FIX=KUBBS CRS=270 TURN=R LEG=2.5NM", hold, |r| {
        r.args[3] = Arg::U8(1);
        r.args[4] = Arg::U32(25);
    });
    for (typed, h, m) in [
        ("HOLD EFC 0000", 0u8, 0u8),
        ("HOLD EFC 2359", 23, 59),
        ("HOLD EFC 2400", 24, 0),
        ("HOLD EFC 2360", 23, 60),
    ] {
        same_rule(typed, "HOLD EFC 1200", |r| {
            r.args = vec![Arg::U8(h), Arg::U8(m)]
        });
    }
    same_rule(
        "HOLD FIX=KUBBS CRS=270 TURN=R LEG=60S EFC=2400",
        hold,
        |r| {
            r.args[7] = Arg::U8(1);
            r.args[8] = Arg::U8(24);
        },
    );
    // Sectors: the count a move may name.
    let names = |n: usize| (0..n).map(|i| format!("S{i}")).collect::<Vec<_>>();
    for n in [1, 128, 129] {
        // The line is past the console's 128 bytes; the sector grammar reads it alone.
        let typed = format!("SECTORS MOVE {} TO P", names(n).join(","));
        let fields: Vec<&str> = typed.split_ascii_whitespace().collect();
        let read = crate::sector_console::parse_sectors(&fields)
            .unwrap()
            .map(crate::operator::Action::Sectors);
        same_rule_with(&typed, read, "SECTORS MOVE A TO P", |r| {
            r.args = vec![Arg::Name(name("P"))];
            r.args.extend(names(n).iter().map(|s| Arg::Name(name(s))));
        });
    }
}

// REQ: OA-DIF-012
#[test]
fn every_boundary_value_of_a_sign_in_or_view_entry_is_accepted_or_refused_alike_typed_and_as_a_request(
) {
    // Sign-in: the unit of each entry that names one, and the page of the brief.
    for unit in [0u32, 1, 2, 3] {
        for (verb, template) in [
            ("SIGNIN", "SIGNIN 1 ALICE"),
            ("RELIEF", "RELIEF 1 ALICE"),
            ("ACCEPT RELIEF", "ACCEPT RELIEF 1 ALICE"),
        ] {
            same_rule(&format!("{verb} {unit} ALICE"), template, |r| {
                r.args[0] = Arg::U32(unit)
            });
        }
        same_rule(&format!("SIGNOUT {unit}"), "SIGNOUT 1", |r| {
            r.args[0] = Arg::U32(unit)
        });
        same_rule(&format!("CANCEL RELIEF {unit}"), "CANCEL RELIEF 1", |r| {
            r.args[0] = Arg::U32(unit)
        });
        same_rule(&format!("BRIEF {unit} 1"), "BRIEF 1 1", |r| {
            r.args[0] = Arg::U32(unit)
        });
    }
    for page in [0u32, 1, 2] {
        same_rule(&format!("BRIEF 1 {page}"), "BRIEF 1 1", |r| {
            r.args[1] = Arg::U32(page)
        });
    }
    // Profile: the two sizes of a 16-bit field.
    for (typed, pitch) in [
        ("PROFILE 65535 600", 65_535u32),
        ("PROFILE 65536 600", 65_536),
    ] {
        same_rule(typed, "PROFILE 250 600", |r| r.args[0] = Arg::U32(pitch));
    }
    for (typed, d) in [
        ("PROFILE 250 65535", 65_535u32),
        ("PROFILE 250 65536", 65_536),
    ] {
        same_rule(typed, "PROFILE 250 600", |r| r.args[1] = Arg::U32(d));
    }
}

// REQ: OA-DIF-012
#[test]
fn an_emergency_code_of_other_than_four_octal_digits_is_refused_alike_typed_and_as_a_request() {
    // A code of other than four octal digits is refused by the typed line and by the request alike.
    for (typed, code) in [
        ("EMERGENCY_ACK 1 operate ABC101 7700 EXERCISE", None),
        (
            "EMERGENCY_ACK 1 operate ABC101 770 EXERCISE",
            Some(0o770 + 0o10000),
        ),
        ("EMERGENCY_ACK 1 operate ABC101 7800 EXERCISE", Some(7800)),
        (
            "EMERGENCY_ACK 1 operate ABC101 17700 EXERCISE",
            Some(0o17700),
        ),
    ] {
        same_rule(typed, "EMERGENCY_ACK 1 operate ABC101 7700 EXERCISE", |r| {
            if let Some(code) = code {
                r.args[4] = Arg::U32(code);
            }
        });
    }
}

// REQ: OA-DIF-012
#[test]
fn every_boundary_value_of_a_control_entry_is_accepted_or_refused_alike_typed_and_as_a_request() {
    // A status that is neither word, and a role that is none of the three.
    same_rule("SUA R-2508 BOGUS", "SUA R-2508 ACTIVE", |r| {
        r.args[1] = Arg::U8(2)
    });
    same_rule("SUA R-2508 INACTIVE", "SUA R-2508 ACTIVE", |r| {
        r.args[1] = Arg::U8(1)
    });
    let group = "CA_GROUP 1 operate 60 ABC101,ABC102 EXERCISE";
    for (word, code) in [
        ("monitor", 1u8),
        ("operate", 2),
        ("configure", 3),
        ("root", 0),
        ("root", 4),
    ] {
        same_rule(
            &format!("CA_GROUP 1 {word} 60 ABC101,ABC102 EXERCISE"),
            group,
            |r| r.args[1] = Arg::U8(code),
        );
    }
    // Control entries: seconds, reason length, member address, member count and vertices.
    for (typed, v) in [
        ("CA_GROUP 1 operate 0 ABC101,ABC102 EXERCISE", 0u32),
        ("CA_GROUP 1 operate 1 ABC101,ABC102 EXERCISE", 1),
        (
            "CA_GROUP 1 operate 4294967295 ABC101,ABC102 EXERCISE",
            u32::MAX,
        ),
    ] {
        same_rule(typed, group, |r| r.args[3] = Arg::U32(v));
    }
    let long = "X".repeat(32);
    same_rule(
        &format!("CA_GROUP 1 operate 60 ABC101,ABC102 {long}"),
        group,
        |r| r.args[2] = Arg::Text(Text::from_str_clipped(&long).0),
    );
    same_rule("CA_GROUP 1 operate 60 ABC101,ABC102", group, |r| {
        r.args[2] = Arg::Text(Text::EMPTY)
    });
    for (typed, v) in [
        ("CA_GROUP 1 operate 60 1FFFFFF EXERCISE", 0x01ff_ffffu32),
        ("CA_GROUP 1 operate 60 2000000 EXERCISE", 0x0200_0000),
        ("CA_GROUP 1 operate 60 1,0 EXERCISE", 0),
    ] {
        same_rule(typed, group, |r| {
            r.args[4] = Arg::U32(v);
            r.args.truncate(5);
        });
    }
    for n in [
        oa_safety::inhibit::GROUP_TRACK_CAP,
        oa_safety::inhibit::GROUP_TRACK_CAP + 1,
    ] {
        let members: Vec<u32> = (1..=u32::try_from(n).unwrap()).collect();
        let list: Vec<String> = members.iter().map(|m| format!("{m:X}")).collect();
        same_rule(
            &format!("CA_GROUP 1 operate 60 {} EXERCISE", list.join(",")),
            group,
            |r| {
                r.args.truncate(4);
                r.args.extend(members.iter().map(|m| Arg::U32(*m)));
            },
        );
    }
    let area = format!("CA_INHIBIT 1 operate 60 0 1000 {SQUARE} EXERCISE");
    for n in [
        oa_safety::geom::MAX_VERTICES,
        oa_safety::geom::MAX_VERTICES + 1,
    ] {
        let points: Vec<String> = (0..n).map(|i| format!("{i}.5,1.0")).collect();
        same_rule(
            &format!(
                "CA_INHIBIT 1 operate 60 0 1000 {} EXERCISE",
                points.join("/")
            ),
            &area,
            |r| {
                r.args.truncate(6);
                r.args.extend((0..n).map(|i| Arg::Point {
                    lat_e7: i32::try_from(i).unwrap() * 10_000_000 + 5_000_000,
                    lon_e7: 10_000_000,
                }));
            },
        );
    }
    for (typed, lat, lon) in [
        ("90,180", 900_000_000, 1_800_000_000),
        ("90.0000001,0", 900_000_001, 0),
        ("0,-180.0000001", 0, -1_800_000_001),
    ] {
        same_rule(
            &format!("CA_INHIBIT 1 operate 60 0 1000 {typed} EXERCISE"),
            &area,
            |r| {
                r.args.truncate(6);
                r.args.push(Arg::Point {
                    lat_e7: lat,
                    lon_e7: lon,
                });
            },
        );
    }
    for (typed, v) in [
        ("TERRAIN_INHIBIT 1 operate 0 EXERCISE", 0u32),
        ("TERRAIN_INHIBIT 1 operate 1 EXERCISE", 1),
    ] {
        same_rule(typed, "TERRAIN_INHIBIT 1 operate 5 EXERCISE", |r| {
            r.args[3] = Arg::U32(v)
        });
    }
    for (typed, case) in [
        (
            "TERRAIN_INHIBIT_AIRCRAFT 1 operate ABC101 VFR EXERCISE",
            None,
        ),
        (
            "TERRAIN_INHIBIT_AIRCRAFT 1 operate ABC101 BOGUS EXERCISE",
            Some(99u8),
        ),
    ] {
        same_rule(
            typed,
            "TERRAIN_INHIBIT_AIRCRAFT 1 operate ABC101 VFR EXERCISE",
            |r| {
                if let Some(tag) = case {
                    r.args[4] = Arg::U8(tag);
                }
            },
        );
    }
    same_rule(
        "CA_REMOVE 1 operate bogus 1 EXERCISE",
        "CA_REMOVE 1 operate pair 1 EXERCISE",
        |r| r.args[3] = Arg::U8(99),
    );
}

// REQ: OA-DIF-009
#[test]
fn a_preview_flag_makes_a_preview_of_an_intent_and_a_refusal_of_anything_else() {
    let preview = parse_request("PREVIEW HO_OFFER 2", 3, 0, [0; 8]).unwrap();
    assert_eq!(preview.flags, 1);
    assert_eq!(
        action_for(&preview).unwrap(),
        parse_action("PREVIEW HO_OFFER 2").unwrap()
    );
    let mut not_intent = parse_request("SELECT A43B91", 3, 0, [0; 8]).unwrap();
    not_intent.flags = 1;
    assert!(encode_request(&not_intent, &mut Vec::new()).is_err());
}

fn holder(unit: u32) -> Option<[u8; 8]> {
    (unit == 1).then(|| name("ALICE"))
}

fn select_claiming(position: u32, principal: [u8; 8]) -> EntryRequest {
    EntryRequest {
        display_seq: 1,
        kind: k::SELECT,
        flags: 0,
        position,
        principal,
        args: vec![Arg::U32(0xABC101)],
    }
}

// REQ: OA-DIF-009
#[test]
fn a_claim_is_checked_against_the_actor_and_the_sign_in() {
    let claim = |position, principal, actor, signin| {
        check_claim(&select_claiming(position, principal), actor, signin, holder)
    };
    // No claim passes, with or without sign-in and an actor.
    assert_eq!(claim(0, [0; 8], None, false), Ok(()));
    assert_eq!(claim(0, [0; 8], Some(1), true), Ok(()));
    // The actor's own position, with the controller signed in there.
    assert_eq!(claim(1, name("ALICE"), Some(1), true), Ok(()));
    assert_eq!(claim(1, [0; 8], Some(1), false), Ok(()));
    // Another controller at the position, or none signed in there.
    assert_eq!(
        claim(1, name("BOB"), Some(1), true),
        Err(PRINCIPAL_NOT_SIGNED_IN)
    );
    assert_eq!(
        claim(1, [0; 8], Some(1), true),
        Err(PRINCIPAL_NOT_SIGNED_IN)
    );
    assert_eq!(
        claim(2, name("ALICE"), Some(2), true),
        Err(PRINCIPAL_NOT_SIGNED_IN)
    );
    // A position that is not the actor's, or when there is no actor.
    assert_eq!(claim(2, [0; 8], Some(1), false), Err(POSITION_NOT_ACTOR));
    assert_eq!(claim(1, [0; 8], None, false), Err(POSITION_NOT_ACTOR));
    // A principal that cannot be confirmed: no position, or no registry.
    assert_eq!(
        claim(0, name("ALICE"), Some(1), true),
        Err(PRINCIPAL_NOT_SIGNED_IN)
    );
    assert_eq!(
        claim(1, name("ALICE"), Some(1), false),
        Err(PRINCIPAL_NOT_SIGNED_IN)
    );
    // The entries that say who holds a position, or are the session's own, claim nothing.
    for kind in [
        k::NEXT,
        k::QUIT,
        k::ACTOR,
        k::SIGN_IN,
        k::SIGN_OUT,
        k::RELIEF,
        k::RELIEF_ACCEPT,
        k::RELIEF_CANCEL,
        k::RELIEF_BRIEF,
    ] {
        let mut request = select_claiming(2, name("BOB"));
        request.kind = kind;
        assert_eq!(check_claim(&request, None, true, holder), Ok(()), "{kind}");
    }
}

// Derivation: where controllers sign in, a request that states no position is taken only when it
// changes nothing but what is shown, so an entry nobody stands behind is refused whatever the ACTOR
// is; with no registry nobody signs in and it passes. Every kind the request format has is one or
// the other, or is of those that claim nothing.
// REQ: OA-DIF-009, OA-FLT-066
#[test]
fn where_controllers_sign_in_only_what_shows_something_is_taken_with_no_claim() {
    let mut open = Vec::new();
    for kind in 0..=200 {
        let mut request = select_claiming(0, [0; 8]);
        request.kind = kind;
        for actor in [None, Some(1)] {
            assert_eq!(check_claim(&request, actor, false, holder), Ok(()));
        }
        let taken = check_claim(&request, Some(1), true, holder);
        assert_eq!(check_claim(&request, None, true, holder), taken);
        match taken {
            Ok(()) => open.push(kind),
            Err(reason) => assert_eq!(reason, NO_CLAIM, "{kind}"),
        }
    }
    let shows = [
        (k::CTL_LINE..=k::CTL_CLEAR).collect::<Vec<_>>(),
        vec![
            k::SECTORS_LIST,
            k::SECTORS_PLAN,
            k::HOLD_LIST,
            k::HOLD_STACK,
        ],
    ]
    .concat();
    let holds_no_position = (k::SIGN_IN..=k::RELIEF_BRIEF).collect::<Vec<_>>();
    let mut expected = vec![k::NEXT, k::SELECT, k::ACTOR, k::QUIT, k::EMERGENCY_LIST];
    expected.extend(shows);
    expected.extend(holds_no_position);
    expected.sort_unstable();
    assert_eq!(open, expected);
}

fn adaptation() -> [u8; 32] {
    regional_adaptation_sha256(&runtime())
}

fn runtime() -> crate::runtime::RegionalRuntime {
    new_runtime(
        centre_for(crate::scale_load::LoadVariant::Conus),
        profile_for(true),
        false,
    )
    .unwrap()
}

// REQ: OA-DIF-010
#[test]
fn the_request_record_is_logged_replays_and_changes_no_state() {
    let mut request = parse_request("SELECT A43B91", 41, 1, name("ALICE")).unwrap();
    let mut bytes = Vec::new();
    encode_request(&request, &mut bytes).unwrap();
    let input = LogInput::EntryRequest(bytes.clone());
    // The record round trips through the log codec.
    let (kind, body) = encode_input(&input).unwrap();
    assert_eq!((kind, body.as_slice()), (40, bytes.as_slice()));
    assert_eq!(crate::input_log::decode_input(kind, &body).unwrap(), input);
    // It replays: the evidence names the request, and the same log without it reaches the same
    // state evidence for what follows.
    let mut with = InputLogWriter::new(Vec::new(), adaptation(), 10, 1 << 24).unwrap();
    let mut without = InputLogWriter::new(Vec::new(), adaptation(), 10, 1 << 24).unwrap();
    with.append(&input).unwrap();
    for log in [&mut with, &mut without] {
        log.append(&LogInput::Deselect).unwrap();
    }
    let with = replay_log(&mut runtime(), with.sink()).unwrap();
    let without = replay_log(&mut runtime(), without.sink()).unwrap();
    assert!(matches!(&with[0], Evidence::Done(text) if text == "entry request 41 kind 2"));
    assert_eq!(with[1..], without[..]);
    // A request record that is not a request is refused by the reason the decoder gives.
    request.args.clear();
    let mut bad = bytes;
    bad[0] = b'X';
    let mut log = InputLogWriter::new(Vec::new(), adaptation(), 10, 1 << 24).unwrap();
    log.append(&LogInput::EntryRequest(bad)).unwrap();
    let replayed = replay_log(&mut runtime(), log.sink()).unwrap();
    assert!(
        matches!(&replayed[0], Evidence::Refused(r) if r == "entry request refused: request_bad_magic")
    );
}

/// A log of the record kinds that existed before the request record, written as main writes them:
/// the console's row text, a selection, a deselection and a take armed and cancelled.
// REQ: OA-DIF-010
#[test]
fn a_log_written_before_the_request_record_replays_to_the_same_state() {
    let inputs = [
        LogInput::Console("INPUT ASSIGNED 15000".into()),
        LogInput::Deselect,
        LogInput::Console("ACCEPTED".into()),
        LogInput::ClearSelection,
        LogInput::TakeCancel,
    ];
    let mut writer = InputLogWriter::new(Vec::new(), adaptation(), 100, 1 << 24).unwrap();
    for input in &inputs {
        writer.append(input).unwrap();
    }
    let bytes = writer.sink().clone();
    // The records are the bytes main wrote: kind 5 and the text, kinds 3, 4 and 9 and no body.
    let digest = oa_sha256::to_hex(&oa_sha256::sha256(&bytes));
    assert_eq!(
        digest, OLD_LOG_SHA256,
        "the old record kinds encode as they did"
    );
    let evidence = replay_log(&mut runtime(), &bytes).unwrap();
    assert_eq!(evidence.len(), inputs.len());
    // Replaying the same log on a second runtime reaches the same evidence.
    assert_eq!(replay_log(&mut runtime(), &bytes).unwrap(), evidence);
}

const OLD_LOG_SHA256: &str = "0ace3a41700079882ffb179b7142603c172e49f958f3cf80969d11b8e14cae9b";

// REQ: OA-DIF-012, OA-DIF-036
#[test]
fn every_boundary_value_of_a_track_entry_is_accepted_or_refused_alike_typed_and_as_a_request() {
    // The point of a start: either side of the globe's edge, and a name with no point.
    for (typed, lat, lon) in [
        ("TRACK START AT 90,180", 900_000_000, 1_800_000_000),
        ("TRACK START AT 90.0000001,0", 900_000_001, 0),
        ("TRACK START AT 0,180.0000001", 0, 1_800_000_001),
        ("TRACK START AT -90,-180", -900_000_000, -1_800_000_000),
    ] {
        same_rule(typed, "TRACK START AT 41.5,-87.25", |r| {
            r.args[0] = Arg::Point {
                lat_e7: lat,
                lon_e7: lon,
            }
        });
    }
    // The age and speed of a coast, and the minutes of a release time: either side of each bound.
    for (typed, age, speed) in [
        ("TRACK COAST UAL12 41.5,-87.25 0 360", 0, 360),
        ("TRACK COAST UAL12 41.5,-87.25 7200 360", 7200, 360),
        ("TRACK COAST UAL12 41.5,-87.25 7201 360", 7201, 360),
        ("TRACK COAST UAL12 41.5,-87.25 60 1", 60, 1),
        ("TRACK COAST UAL12 41.5,-87.25 60 0", 60, 0),
        ("TRACK COAST UAL12 41.5,-87.25 60 700", 60, 700),
        ("TRACK COAST UAL12 41.5,-87.25 60 701", 60, 701),
    ] {
        same_rule(typed, "TRACK COAST UAL12 41.5,-87.25 60 360", |r| {
            r.args[2] = Arg::U32(age);
            r.args[3] = Arg::U32(speed);
        });
    }
    // The key of a tag: the edges of an aircraft address and of a radar handle.
    for (typed, key) in [
        ("TRACK TAG UAL12 0", 0),
        ("TRACK TAG UAL12 1", 1),
        ("TRACK TAG UAL12 FFFFFF", 0x00FF_FFFF),
        ("TRACK TAG UAL12 1000000", 0x0100_0000),
        ("TRACK TAG UAL12 3FFFFFFF", 0x3FFF_FFFF),
        ("TRACK TAG UAL12 40000000", 0x4000_0000),
        ("TRACK TAG UAL12 7FFFFFFF", 0x7FFF_FFFF),
        ("TRACK TAG UAL12 80000000", 0x8000_0000),
    ] {
        same_rule(typed, "TRACK TAG UAL12 40000007", |r| {
            r.args[1] = Arg::U32(key)
        });
    }
    for (typed, minutes) in [
        ("DEPARTURE TIME 0", 0),
        ("DEPARTURE TIME 1", 1),
        ("DEPARTURE TIME 1440", 1440),
        ("DEPARTURE TIME 1441", 1441),
    ] {
        same_rule(typed, "DEPARTURE TIME 10", |r| {
            r.args[0] = Arg::U32(minutes)
        });
    }
    for (typed, minutes) in [
        ("DEPARTURE HOLD 0", 0),
        ("DEPARTURE HOLD 1440", 1440),
        ("DEPARTURE HOLD 1441", 1441),
    ] {
        same_rule(typed, "DEPARTURE HOLD 15", |r| {
            r.args[0] = Arg::U32(minutes)
        });
    }
    // The state of an area: the two codes and the one past them.
    for (typed, code) in [
        ("ACQ NORTH ON", 0u8),
        ("ACQ NORTH OFF", 1),
        ("ACQ NORTH MAYBE", 2),
    ] {
        same_rule(typed, "ACQ NORTH ON", |r| r.args[1] = Arg::U8(code));
    }
    // The name of an area: eight letters or digits, and one past them or a lower case letter.
    for (typed, id) in [
        ("ACQ ABCDEFGH ON", "ABCDEFGH"),
        ("ACQ ABCDEFGHI ON", "ABCDEFGHI"),
        ("ACQ north ON", "north"),
    ] {
        let mut request = parse_request("ACQ NORTH ON", 1, 0, [0; 8]).unwrap();
        let mut named = [0u8; 8];
        for (to, from) in named.iter_mut().zip(id.bytes()) {
            *to = from;
        }
        request.args[0] = Arg::Name(named);
        let read = parse_action(typed);
        if id.len() <= 8 {
            let mut bytes = Vec::new();
            encode_request(&request, &mut bytes).unwrap();
            assert_eq!(
                read,
                action_for(&decode_request(&bytes).unwrap()),
                "{typed}"
            );
        } else {
            assert!(read.is_err(), "{typed}");
        }
    }
}
