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
        limits: None,
        volumes_left_out: 0,
        schedule: None,
        from_schedule: false,
        hold: None,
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

const MIN: i64 = 60_000_000_000;
/// 2026-12-10 00:00 UTC in nanoseconds.
const DAY: i64 = 1_796_860_800 * 1_000_000_000;

fn scheduled(name: &str, window: (u16, u16)) -> SuaArea {
    SuaArea {
        schedule: Some(window),
        ..area(name, SuaStatus::Unknown, vec![triangle(0)])
    }
}

// Derivation: SCHEDULE is two different four-digit UTC times, hours below 24 and minutes below 60,
// joined by a hyphen; EXPIRE is a whole number of minutes from 1 to a week and may be given once;
// a SCHEDULE line alone carries its area.
// REQ: OA-DSP-136
#[test]
fn the_area_file_reads_schedule_and_expire_lines_and_names_a_bad_one() {
    assert!(parse_file(b"R-3401A SCHEDULE 0800-1700\nEXPIRE 90\n").is_ok());
    assert!(parse_file(b"R-3401A SCHEDULE 2200-0600\n").is_ok());
    for (text, line) in [
        ("R-1 SCHEDULE 0800-0800\n", 1),
        ("R-1 SCHEDULE 2400-0100\n", 1),
        ("R-1 SCHEDULE 0860-0900\n", 1),
        ("R-1 SCHEDULE 800-900\n", 1),
        ("ALL\nR-1 SCHEDULE 0800\n", 2),
        ("ALL\nEXPIRE 0\n", 2),
        ("ALL\nEXPIRE 10081\n", 2),
        ("ALL\nEXPIRE 5 6\n", 2),
        ("ALL\nEXPIRE 5\nEXPIRE 6\n", 3),
    ] {
        let error = parse_file(text.as_bytes()).err().unwrap();
        assert!(
            error.starts_with(&format!("SUA file line {line}:"))
                || error.contains(&format!("line {line}")),
            "{text:?}: {error}"
        );
    }
    assert!(parse_file(b"EXPIRE 5\n").is_err());
}

// Derivation: a scheduled area nobody has held is active inside its window (from the first minute,
// to but not including the last) and inactive outside it, across midnight too.
// REQ: OA-DSP-136
#[test]
fn a_scheduled_area_follows_its_window_in_utc() {
    let mut set = SuaSet::from_areas(vec![
        scheduled("R-1", (8 * 60, 17 * 60)),
        scheduled("R-2", (22 * 60, 6 * 60)),
    ]);
    let status = |set: &SuaSet, name: &str| set.find(&parse_id(name).unwrap()).unwrap().status;
    for (minute, day, night) in [
        (7 * 60 + 59, SuaStatus::Inactive, SuaStatus::Inactive),
        (8 * 60, SuaStatus::Active, SuaStatus::Inactive),
        (16 * 60 + 59, SuaStatus::Active, SuaStatus::Inactive),
        (17 * 60, SuaStatus::Inactive, SuaStatus::Inactive),
        (22 * 60, SuaStatus::Inactive, SuaStatus::Active),
        (23 * 60 + 59, SuaStatus::Inactive, SuaStatus::Active),
        (0, SuaStatus::Inactive, SuaStatus::Active),
        (6 * 60 - 1, SuaStatus::Inactive, SuaStatus::Active),
        (6 * 60, SuaStatus::Inactive, SuaStatus::Inactive),
    ] {
        assert!(set.advance(DAY + i64::from(minute) * MIN).is_empty());
        assert_eq!(status(&set, "R-1"), day, "R-1 at minute {minute}");
        assert_eq!(status(&set, "R-2"), night, "R-2 at minute {minute}");
    }
}

// Derivation: a controller's INACTIVE inside a window is held to the window's end, EXPIRE minutes
// from the entry hold it for less when that is earlier, and at the time the area is back to the
// state its schedule gives and the expiry says whose entry it was. Outside the window the INACTIVE
// is held to the window's start, where the schedule makes the area active.
// REQ: OA-DSP-136
#[test]
fn an_inactive_expires_at_the_window_end_or_expire_whichever_is_first() {
    let id = parse_id("R-1").unwrap();
    let window = (8 * 60, 17 * 60);
    // Inside, at 16:00: the window ends in 60 minutes.
    let mut set = SuaSet::from_areas(vec![scheduled("R-1", window)]);
    set.advance(DAY + 16 * 60 * MIN);
    set.set_held(&id, SuaStatus::Inactive, DAY + 16 * 60 * MIN, 2)
        .unwrap();
    assert!(set.advance(DAY + (16 * 60 + 59) * MIN).is_empty());
    assert_eq!(set.find(&id).unwrap().status, SuaStatus::Inactive);
    let expired = set.advance(DAY + 17 * 60 * MIN);
    assert_eq!(expired.len(), 1);
    assert_eq!(
        (expired[0].principal, expired[0].time_ns),
        (2, DAY + 17 * 60 * MIN)
    );
    // The window is over at 17:00: the schedule gives inactive.
    assert_eq!(expired[0].after, SuaStatus::Inactive);
    // With EXPIRE 30 the 30 minutes win over the 60.
    let mut set = SuaSet::from_areas(vec![scheduled("R-1", window)]).with_expire(30);
    set.advance(DAY + 16 * 60 * MIN);
    set.set_held(&id, SuaStatus::Inactive, DAY + 16 * 60 * MIN, 1)
        .unwrap();
    assert!(set.advance(DAY + (16 * 60 + 29) * MIN).is_empty());
    let expired = set.advance(DAY + (16 * 60 + 30) * MIN);
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].after, SuaStatus::Active);
    assert_eq!(set.find(&id).unwrap().status, SuaStatus::Active);
    // Outside, at 06:00: held to 08:00, where the window makes the area active.
    let mut set = SuaSet::from_areas(vec![scheduled("R-1", window)]);
    set.advance(DAY + 6 * 60 * MIN);
    set.set_held(&id, SuaStatus::Inactive, DAY + 6 * 60 * MIN, 1)
        .unwrap();
    let expired = set.advance(DAY + 8 * 60 * MIN);
    assert_eq!((expired.len(), expired[0].after), (1, SuaStatus::Active));
    // Active is never held.
    let mut set = SuaSet::from_areas(vec![scheduled("R-1", window)]);
    set.set_held(&id, SuaStatus::Active, DAY + 6 * 60 * MIN, 1)
        .unwrap();
    assert!(set.advance(DAY + 30 * 60 * MIN).is_empty());
    assert_eq!(set.find(&id).unwrap().status, SuaStatus::Active);
}

// Derivation: with no schedule, EXPIRE alone returns the area to unknown after its minutes; with
// neither the INACTIVE never expires, and the start says so for each part-time area (a continuous
// area, and every area when EXPIRE is given, are not named).
// REQ: OA-DSP-136
#[test]
fn without_a_schedule_expire_returns_to_unknown_and_without_either_nothing_expires() {
    let id = parse_id("R-1").unwrap();
    let mut set = SuaSet::from_areas(vec![
        area("R-1", SuaStatus::Unknown, vec![triangle(0)]),
        area("R-2", SuaStatus::Active, vec![triangle(0)]),
    ]);
    assert_eq!(
        set.no_expiry_lines(),
        ["SUA R-1 is part-time with no schedule and no EXPIRE: an INACTIVE set on it never expires"]
    );
    set.set_held(&id, SuaStatus::Inactive, DAY, 1).unwrap();
    assert!(set.advance(DAY + 1000 * 60 * MIN).is_empty());
    assert_eq!(set.find(&id).unwrap().status, SuaStatus::Inactive);
    let mut set = SuaSet::from_areas(vec![area("R-1", SuaStatus::Unknown, vec![triangle(0)])])
        .with_expire(10);
    assert!(set.no_expiry_lines().is_empty());
    set.set_held(&id, SuaStatus::Inactive, DAY, 1).unwrap();
    let expired = set.advance(DAY + 10 * MIN);
    assert_eq!((expired.len(), expired[0].after), (1, SuaStatus::Unknown));
    assert_eq!(set.find(&id).unwrap().status, SuaStatus::Unknown);
}

// Derivation: the largest record the family writes is a command on an area with the longest name
// (MAX_ID, 16 bytes) by unit 2, and as a refusal the longest refusal text, or an expiry. A row of
// the outbox holds every one of them.
// REQ: OA-REG-116
#[test]
fn the_largest_command_the_family_accepts_fits_a_row_of_the_outbox() {
    let a = crate::alert_control::AlertControlAudit {
        audit_log: std::path::PathBuf::from("/nonexistent/never-opened.log"),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_audit_core::parse_principal_registry(
            b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\toperate\n",
        )
        .unwrap(),
    };
    let command = SuaCommand {
        principal: 2,
        time_ns: i64::MAX,
        request: SuaRequest {
            id: parse_id("R-123456789012-4").unwrap(),
            status: SuaStatus::Inactive,
        },
    };
    let event = crate::sua::refusal_event(&a, &command, &"x".repeat(400)).unwrap();
    assert!(crate::entry_pending::Queued::from_event(&event, Some(u64::MAX), None).is_ok());
}
