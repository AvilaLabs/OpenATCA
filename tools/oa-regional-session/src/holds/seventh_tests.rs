//! The audit text of each hold command, and the flight numbers a hold takes and keeps.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::alert_control::AlertControlAudit;
use oa_flight::key_gufi;
use oa_hold::{Config, Efc, Leg, Turn};

const S: i64 = 1_000_000_000;
const REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\tmonitor\n";

fn fields(efc: Efc) -> HoldFields {
    HoldFields {
        fix: *b"KUBBS\0\0\0",
        course_deg: 270,
        turn: Turn::Right,
        leg: Leg::TimeS(60),
        altitude_ft: Some(5000),
        efc,
    }
}

fn cmd(time_s: i64, request: HoldRequest) -> HoldCommand {
    HoldCommand {
        principal: 1,
        time_ns: time_s * S,
        request,
    }
}

fn enter(gufi: u128, time_s: i64, efc: Efc) -> HoldCommand {
    cmd(
        time_s,
        HoldRequest::Enter {
            flight: key_gufi(gufi),
            fields: fields(efc),
        },
    )
}

fn amend(gufi: u128, time_s: i64, version: u64) -> HoldCommand {
    cmd(
        time_s,
        HoldRequest::Amend {
            flight: key_gufi(gufi),
            version,
            fields: fields(Efc::NotStated),
        },
    )
}

// REQ: OA-FLT-061
#[test]
fn the_audit_text_of_every_hold_command_names_its_operation() {
    let flight = key_gufi(1);
    let requests = [
        (
            "enter",
            HoldRequest::Enter {
                flight,
                fields: fields(Efc::NotStated),
            },
        ),
        (
            "amend",
            HoldRequest::Amend {
                flight,
                version: 1,
                fields: fields(Efc::NotStated),
            },
        ),
        (
            "revise-efc",
            HoldRequest::ReviseEfc {
                flight,
                version: 1,
                efc_ns: 5,
            },
        ),
        (
            "withdraw-efc",
            HoldRequest::WithdrawEfc { flight, version: 1 },
        ),
        ("cancel", HoldRequest::Cancel { flight, version: 1 }),
    ];
    for (op, request) in requests {
        let command = cmd(10, request);
        let event = audit_event(oa_audit_core::Role::Operate, &command, 10, Err("why")).unwrap();
        let text = std::str::from_utf8(&event.details[..usize::from(event.details_len)]).unwrap();
        assert!(
            text.starts_with(&format!("HOLD-V1\nop\t{op}\nprincipal\t1\nflight_gufi\t")),
            "{op}: {text}"
        );
        assert!(text.ends_with("result\trefused\nrefusal\twhy\n"), "{op}");
    }
}

fn audit(tag: &str) -> AlertControlAudit {
    let dir = std::env::temp_dir().join(format!("oa-holds-seventh-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    AlertControlAudit {
        audit_log: dir.join("entry.audit"),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_audit_core::parse_principal_registry(REGISTRY).unwrap(),
    }
}

// Derivation: flights 1 and 2 are given numbers 1 and 2. Amending flight 1 and refusing an entry
// give no number and take no row; the next flight is number 3 and the table holds three rows.
// REQ: OA-FLT-061
#[test]
fn only_an_accepted_entry_takes_a_flight_number_and_a_row() {
    let mut a = audit("numbers");
    let lookup = |_: &FlightKey| Some(*b"ABC101\0\0");
    let mut session = Some(
        HoldSession::new(Config {
            efc_warn_ns: 600 * S,
            max_efc_ahead_ns: 7200 * S,
        })
        .unwrap(),
    );
    let mut go = |c: HoldCommand, session: &mut Option<Box<HoldSession>>| {
        run(session, None, &lookup, &mut a, &c, &mut 0)
    };
    let state = |session: &Option<Box<HoldSession>>| {
        let s = &session.as_ref().unwrap().state;
        (s.len, s.next_handle)
    };
    // An entry the library refuses (an EFC too far ahead) leaves nothing behind.
    let far = enter(1, 10, Efc::At((10 + 7200) * S + 1));
    assert!(go(far, &mut session).is_err());
    assert_eq!(state(&session), (0, 1));
    assert_eq!(
        go(enter(1, 11, Efc::NotStated), &mut session)
            .unwrap()
            .handle,
        1
    );
    assert_eq!(state(&session), (1, 2));
    assert_eq!(
        go(enter(2, 12, Efc::NotStated), &mut session)
            .unwrap()
            .handle,
        2
    );
    assert_eq!(state(&session), (2, 3));
    // An amend names the flight's number and adds no row.
    let amended = go(amend(1, 13, 1), &mut session).unwrap();
    assert_eq!(amended.handle, 1);
    assert_eq!(state(&session), (2, 3));
    assert_eq!(
        go(enter(3, 14, Efc::NotStated), &mut session)
            .unwrap()
            .handle,
        3
    );
    assert_eq!(state(&session), (3, 4));
}
