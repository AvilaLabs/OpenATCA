#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;

fn change(change: Change, principal: u64) -> SessionChange {
    SessionChange {
        change,
        principal,
        time_ns: 5_000_000_000,
        stamp: Stamp {
            wall_ms: 7,
            monotonic_ns: 8,
        },
        details: "SESSION-CHANGE-V1\nposition\tnone set\n".into(),
    }
}

// Derivation: a replay writes the record from the log alone, so each field comes back as it was. A
// code or a position this program does not know is refused, not read as another.
// REQ: OA-AUDIT-019, OA-REG-077
#[test]
fn a_session_record_comes_back_from_the_log_as_it_was_and_an_unknown_one_is_refused() {
    for (code, what, target) in Change::ALL {
        let was = change(what, 2);
        let mut enc = Enc::new();
        assert_eq!(encode(&mut enc, &was).unwrap(), KIND);
        let bytes = enc.bytes;
        assert_eq!(bytes[0], code);
        assert_eq!(decode(&mut Dec::new(&bytes)).unwrap(), was);
        let event = was.event().unwrap();
        assert_eq!(
            &event.target[..usize::from(event.target_len)],
            target.as_bytes()
        );
        for (at, value) in [(0, 10), (1, 3)] {
            let mut bad = bytes.clone();
            bad[at] = value;
            assert!(decode(&mut Dec::new(&bad)).is_err(), "byte {at}");
        }
    }
}

// Derivation: only a start names a user of the operating system; a record of another change that
// does is refused, and the console may be named by all of them.
// REQ: OA-AUDIT-019
#[test]
fn only_a_start_names_a_user_of_the_operating_system() {
    for (_, what, _) in Change::ALL {
        let user = oa_audit_core::os_user_principal(1000);
        for (principal, taken) in [(user, what == Change::Start), (CONSOLE_PRINCIPAL, true)] {
            let was = change(what, principal);
            let mut enc = Enc::new();
            encode(&mut enc, &was).unwrap();
            let read = decode(&mut Dec::new(&enc.bytes));
            assert_eq!(read.is_ok(), taken, "{what:?}");
            assert_eq!(was.event().unwrap().principal, principal);
        }
    }
}
