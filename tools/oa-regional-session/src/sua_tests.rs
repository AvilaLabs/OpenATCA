//! Special use airspace status: area names, the area file, the command words and the log record.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input_log_codec::{Dec, Enc};
use crate::input_log_codec_ext::{decode_sua_command, encode_sua_command};
use crate::sua::{
    id_text, parse_file, parse_id, parse_sua, receipt_line, SuaArea, SuaCommand, SuaReceipt,
    SuaRequest, SuaSet, SuaStatus, MAX_FILE_BYTES, MAX_ID,
};

fn area(name: &str, status: SuaStatus, rings: Vec<Vec<(i32, i32)>>) -> SuaArea {
    SuaArea {
        id: parse_id(name).unwrap(),
        name: name.to_owned(),
        start: status,
        status,
        explicit: false,
        rings,
        volumes_left_out: 0,
    }
}

fn triangle(lat: i32) -> Vec<(i32, i32)> {
    vec![(lat, 0), (lat + 10, 0), (lat, 10)]
}

// Derivation: a name is a type letter R, P, W, A, M or U, a hyphen and a designation of capitals,
// digits and hyphens; the longest is MAX_ID (16) bytes and one more is refused, as are a lower
// case letter, another type letter, a missing designation and a space.
// REQ: OA-DSP-136
#[test]
fn an_area_name_is_a_type_letter_a_hyphen_and_a_designation() {
    assert_eq!(MAX_ID, 16);
    for ok in [
        "R-3401A",
        "M-BOARDMAN",
        "A-680",
        "W-1",
        "P-56",
        "U-1-2",
        "R-123456789012-4",
    ] {
        assert_eq!(id_text(&parse_id(ok).unwrap()), ok);
    }
    assert!(parse_id("R-12345678901234").is_ok());
    for bad in [
        "R-1234567890123456",
        "r-3401a",
        "X-1",
        "R-",
        "R3401A",
        "R-34 1",
        "",
        "R--",
    ] {
        if bad == "R--" {
            // A hyphen is a designation character: two bytes of designation is one hyphen.
            assert!(parse_id(bad).is_ok());
        } else {
            assert!(parse_id(bad).is_err(), "{bad:?}");
        }
    }
}

// Derivation: ALL, a bare name, a name and each of the three status words parse; # starts a
// comment; a third field, an unknown word, a bad name, no entry at all and a file one byte over
// MAX_FILE_BYTES are each refused naming the line.
// REQ: OA-DSP-136
#[test]
fn the_area_file_is_read_line_by_line_and_a_bad_line_is_named() {
    let ok = b"# areas\nALL\nR-3401A ACTIVE # now\nW-100 INACTIVE\nM-BOARDMAN UNKNOWN\nA-680\n";
    let config = parse_file(ok).unwrap();
    assert_eq!(config.sha256(), oa_sha256::sha256(ok));
    let bad = |text: &str| parse_file(text.as_bytes()).err().unwrap();
    assert!(bad("R-3401A ACTIVE EXTRA\n").contains("line 1"));
    assert!(bad("ALL\nR-3401A SOMETIMES\n").contains("line 2"));
    assert!(bad("\n\nx-1\n").contains("line 3"));
    assert!(bad("# nothing\n\n").contains("names no area"));
    assert!(bad("").contains("names no area"));
    assert!(parse_file(&vec![b'#'; MAX_FILE_BYTES])
        .unwrap_err()
        .contains("names no area"));
    assert!(parse_file(&vec![b'#'; MAX_FILE_BYTES + 1])
        .unwrap_err()
        .contains("over the 4096"));
    assert!(parse_file(&[b'R', b'-', 0xff])
        .unwrap_err()
        .contains("not UTF-8"));
}

// Derivation: the console takes `SUA name ACTIVE` and `SUA name INACTIVE` and nothing else of the
// verb (UNKNOWN is a start status, not a command); another first word is not a SUA line.
// REQ: OA-DSP-136
#[test]
fn only_the_two_documented_forms_are_a_sua_command() {
    let words = |line: &str| parse_sua(&line.split_whitespace().collect::<Vec<_>>());
    let on = words("SUA R-3401A ACTIVE").unwrap().unwrap();
    assert_eq!(on.request.status, SuaStatus::Active);
    assert_eq!(id_text(&on.request.id), "R-3401A");
    let off = words("SUA W-100 INACTIVE").unwrap().unwrap();
    assert_eq!(off.request.status, SuaStatus::Inactive);
    for bad in [
        "SUA",
        "SUA R-3401A",
        "SUA R-3401A UNKNOWN",
        "SUA R-3401A ACTIVE NOW",
        "SUA r-3401a ACTIVE",
        "SUA ACTIVE R-3401A",
    ] {
        assert!(words(bad).unwrap().is_err(), "{bad}");
    }
    assert!(words("SUAS").is_none());
    assert!(words("RANGE 5").is_none());
}

// Derivation: a set of two areas is found by name, a name it lacks is not found and is refused by
// `set`, a status is returned as it was and changed, and only the active ones give outlines:
// after W-100 is set active both rings of it and the one ring of R-1 are drawn, then none once
// both are inactive. The counts follow the statuses.
// REQ: OA-DSP-136
#[test]
fn a_set_finds_areas_by_name_and_gives_the_outlines_of_the_active_ones() {
    let empty = SuaSet::default();
    assert_eq!(empty.totals(), (0, 0));
    assert!(empty.active_rings().next().is_none());
    let r1 = area("R-1", SuaStatus::Active, vec![triangle(0)]);
    let w100 = area(
        "W-100",
        SuaStatus::Unknown,
        vec![triangle(100), triangle(200)],
    );
    let mut set = SuaSet::from_areas(vec![w100, r1]);
    assert_eq!(set.totals(), (3, 9));
    assert_eq!(set.counts(), (1, 0, 1));
    assert_eq!(set.active_rings().count(), 1);
    let w = parse_id("W-100").unwrap();
    assert_eq!(set.find(&w).unwrap().status, SuaStatus::Unknown);
    assert_eq!(set.set(&w, SuaStatus::Active), Ok(SuaStatus::Unknown));
    assert_eq!(set.active_rings().count(), 3);
    assert_eq!(set.counts(), (2, 0, 0));
    let r1 = parse_id("R-1").unwrap();
    assert_eq!(set.set(&r1, SuaStatus::Inactive), Ok(SuaStatus::Active));
    assert_eq!(set.set(&w, SuaStatus::Inactive), Ok(SuaStatus::Active));
    assert_eq!(set.active_rings().count(), 0);
    assert_eq!(set.counts(), (0, 2, 0));
    let missing = parse_id("R-2").unwrap();
    assert!(set.find(&missing).is_none());
    assert!(set
        .set(&missing, SuaStatus::Active)
        .unwrap_err()
        .contains("R-2 is not an area"));
}

// Derivation: the console says the area, the status it was given and the one it had, and the audit
// number; the words are exact.
// REQ: OA-DSP-136
#[test]
fn a_taken_command_is_said_with_what_it_set_and_its_audit_number() {
    let receipt = SuaReceipt {
        audit_sequence: 7,
        id: parse_id("M-BOARDMAN").unwrap(),
        before: SuaStatus::Unknown,
        after: SuaStatus::Active,
        volumes_probed: 0,
        volumes_left_out: 0,
        volumes_without_area: 0,
        overrides_source: false,
    };
    assert_eq!(
        receipt_line(2, &receipt),
        "SUA UNIT 2 M-BOARDMAN ACTIVE (WAS UNKNOWN) AUDIT 7"
    );
    assert_eq!(SuaStatus::Inactive.word(), "INACTIVE");
    let partial = SuaReceipt {
        volumes_probed: 2,
        volumes_left_out: 3,
        ..receipt
    };
    assert_eq!(
        receipt_line(2, &partial),
        "SUA UNIT 2 M-BOARDMAN ACTIVE (WAS UNKNOWN) AUDIT 7 NO OUTLINE 3 PROBED 2"
    );
    // Each part of the line is its own count or mark, in this order.
    let all = SuaReceipt {
        volumes_without_area: 4,
        overrides_source: true,
        after: SuaStatus::Inactive,
        before: SuaStatus::Active,
        ..partial
    };
    assert_eq!(
        receipt_line(1, &all),
        "SUA UNIT 1 M-BOARDMAN INACTIVE (WAS ACTIVE) AUDIT 7 NO OUTLINE 3 PROBED 2 NO AREA 4 (OVERRIDES SOURCE)"
    );
    let only_no_area = SuaReceipt {
        volumes_without_area: 1,
        ..receipt
    };
    assert_eq!(
        receipt_line(2, &only_no_area),
        "SUA UNIT 2 M-BOARDMAN ACTIVE (WAS UNKNOWN) AUDIT 7 NO AREA 1"
    );
    let only_override = SuaReceipt {
        overrides_source: true,
        ..receipt
    };
    assert_eq!(
        receipt_line(2, &only_override),
        "SUA UNIT 2 M-BOARDMAN ACTIVE (WAS UNKNOWN) AUDIT 7 (OVERRIDES SOURCE)"
    );
}

// Derivation: every status code round trips and a code past the last is refused; a command
// round trips with its principal, time, name and status; a record cut short is refused.
// REQ: OA-DSP-136
#[test]
fn the_log_record_round_trips_and_refuses_what_it_did_not_write() {
    for status in [SuaStatus::Active, SuaStatus::Inactive, SuaStatus::Unknown] {
        assert_eq!(SuaStatus::from_code(status.code()), Some(status));
    }
    assert_eq!(SuaStatus::from_code(3), None);
    let command = SuaCommand {
        principal: 2,
        time_ns: 5_000_000_000,
        request: SuaRequest {
            id: parse_id("R-3401A").unwrap(),
            status: SuaStatus::Inactive,
        },
    };
    let mut enc = Enc::new();
    encode_sua_command(&mut enc, &command);
    let bytes = enc.bytes.clone();
    assert_eq!(bytes.len(), 8 + 8 + MAX_ID + 1);
    assert_eq!(decode_sua_command(&mut Dec::new(&bytes)).unwrap(), command);
    assert!(decode_sua_command(&mut Dec::new(&bytes[..bytes.len() - 1])).is_err());
    let mut bad = bytes.clone();
    *bad.last_mut().unwrap() = 9;
    assert!(decode_sua_command(&mut Dec::new(&bad)).is_err());
}
