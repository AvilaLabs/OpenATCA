#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::shell::{append, read_records};
use oa_audit_core::{
    details, genesis, os_user_principal, target, Checkpoint, Event, Role, TERMINAL_AWAY,
};
use std::path::{Path, PathBuf};

fn change(principal: u64, what: &str, time_ns: u64, said: &str) -> Event {
    let (target, target_len) = target(what.as_bytes()).unwrap();
    let (details, details_len) = details(said.as_bytes()).unwrap();
    Event {
        principal,
        role: Role::Operate,
        action: Action::SessionChange,
        target,
        target_len,
        time_ns,
        details,
        details_len,
    }
}

fn chain(name: &str, events: &[Event]) -> (PathBuf, Checkpoint) {
    let path = std::env::temp_dir().join(format!("oa-sessions-{name}-{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut at = genesis();
    for event in events {
        at = append(&path, at, *event).unwrap();
    }
    (path, at)
}

fn lines_of(path: &Path, at: Checkpoint) -> Vec<String> {
    let mut sessions = Sessions::default();
    read_records(path, at, &mut |record| sessions.push(&record)).unwrap();
    sessions.lines()
}

// REQ: OA-AUDIT-019
#[test]
fn a_chain_lists_what_its_session_did_and_says_when_no_end_is_recorded() {
    let events = [
        change(
            os_user_principal(1000),
            SESSION_START,
            5,
            "V1\nmodel\tSYNTHETIC\n",
        ),
        change(2, TERMINAL_AWAY, 6, "V1\n"),
        change(CONSOLE_PRINCIPAL, SESSION_END, 7, "V1\nreason\tidle\n"),
    ];
    let (path, at) = chain("ended", &events);
    let listed = [
        "session\t1\tSESSION START\toperating system user 1000\t5\tV1\tmodel=SYNTHETIC",
        "session\t2\tTERMINAL AWAY\tposition 2\t6\tV1",
        "session\t3\tSESSION END\tconsole\t7\tV1\treason=idle",
    ];
    assert_eq!(lines_of(&path, at), listed);
    std::fs::remove_file(&path).unwrap();

    let (path, at) = chain("open", &events[..2]);
    let lines = lines_of(&path, at);
    assert_eq!(lines[..2], listed[..2]);
    assert!(lines[2].starts_with("session_not_ended\t1\t"), "{lines:?}");
    assert_eq!(lines.len(), 3);
    std::fs::remove_file(&path).unwrap();
}

/// The chain of `events` with the action of its last record changed to `action`, hashed again when
/// `rehash`.
fn with_action(name: &str, events: &[Event], action: u8, rehash: bool) -> (PathBuf, Checkpoint) {
    let (path, _) = chain(name, events);
    let mut bytes = oa_sealed::read(&path).unwrap();
    let len = bytes.len();
    let own = u32::from_le_bytes(bytes[len - 4..].try_into().unwrap()) as usize;
    // The domain, the version, the sequence, the time, the principal and the role come before it.
    let at = len - own + crate::encoding::DOMAIN_V2.len() + 1 + 8 + 8 + 8 + 1;
    assert_eq!(bytes[at], Action::SessionChange as u8);
    bytes[at] = action;
    if rehash {
        let digest = oa_sha256::sha256(&bytes[len - own..len - 36]);
        bytes[len - 36..len - 4].copy_from_slice(&digest);
    }
    let tail = bytes[len - 36..len - 4].try_into().unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let count = events.len() as u64;
    (path, Checkpoint { count, tail })
}

// Derivation: a record of a later program is whole, so it is told from one that was altered: its
// hash is right. Both are refused, and only the altered one is called broken.
// REQ: OA-AUDIT-019
#[test]
fn a_whole_record_of_an_unknown_action_is_refused_by_name_and_an_altered_one_is_broken() {
    let events = [
        change(CONSOLE_PRINCIPAL, SESSION_START, 5, "V1\n"),
        change(1, SESSION_END, 7, "V1\n"),
    ];
    for (rehash, named) in [(true, true), (false, false)] {
        let (path, at) = with_action("unknown", &events, 200, rehash);
        let refused = read_records(&path, at, &mut |_| {}).unwrap_err();
        let said = unknown_kind(&refused);
        assert_eq!(said.is_some(), named, "{refused:?}");
        if let Some(said) = said {
            assert!(said.starts_with(
                "record 2 is whole and of a kind this program does not know (action 200)"
            ));
        }
        // Nothing is written behind a record that cannot be read.
        let before = oa_sealed::read(&path).unwrap();
        assert!(append(&path, at, change(1, SESSION_END, 8, "V1\n")).is_err());
        assert_eq!(oa_sealed::read(&path).unwrap(), before);
        std::fs::remove_file(&path).unwrap();
    }
}
