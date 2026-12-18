//! The acknowledgment of an emergency-code alert (row w2-69, OA-CA-086): one aircraft and the code of
//! its alert, made by a named principal, ended by removal or when the alert is gone. Every value is
//! made up for the test.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_safety::inhibit::*;
use oa_safety::net::NetId;

const S: i64 = 1_000_000_000;

fn req<'a>(addr: u32, code: u16) -> EmergencyAckRequest<'a> {
    EmergencyAckRequest {
        addr,
        code,
        start_ns: 10 * S,
        reason: "SEEN",
        author: "P51",
    }
}

fn ended() -> [EmergencyAckEnded; 4] {
    [EMERGENCY_ACK_ENDED_EMPTY; 4]
}

// Derivation: an acknowledgment is made for a valid address and one of the four emergency codes, by
// a named principal with a reason, not dated ahead of the clock, once for an aircraft; each refusal
// is counted in the table's refusals and leaves the table as it was; a creation is logged.
// REQ: OA-CA-086
#[test]
fn an_acknowledgment_is_made_once_for_an_aircraft_and_a_refusal_changes_nothing() {
    let mut t = inhibits_new();
    let id = emergency_ack_create(&mut t, &req(0xABCDEF, 0o7700), 10 * S).unwrap();
    let held = emergency_acks_slice(&t);
    assert_eq!(held.len(), 1);
    assert_eq!(
        (held[0].id, held[0].addr, held[0].code, held[0].start_ns),
        (id, 0xABCDEF, 0o7700, 10 * S)
    );
    assert_eq!(text_of(&held[0].author), "P51");
    let mut log = [EVENT_EMPTY_FOR_TEST; 8];
    let taken = events_take(&mut t, &mut log);
    assert_eq!((taken, log[0].kind, log[0].id), (1, EventKind::Created, id));
    let refused = |t: &mut InhibitTable, r: EmergencyAckRequest<'_>| {
        emergency_ack_create(t, &r, 10 * S).unwrap_err()
    };
    assert_eq!(
        refused(&mut t, req(0xABCDEF, 0o7600)),
        InhibitError::EmergencyAlreadyAcknowledged
    );
    assert_eq!(
        refused(&mut t, req(0, 0o7700)),
        InhibitError::BadTrackAddress
    );
    for code in [0, 0o1200, 0o7701, 0o7377] {
        assert_eq!(
            refused(&mut t, req(7, code)),
            InhibitError::BadEmergencyCode,
            "{code:o}"
        );
    }
    let ahead = EmergencyAckRequest {
        start_ns: 11 * S,
        ..req(7, 0o7700)
    };
    assert_eq!(refused(&mut t, ahead), InhibitError::StartTooFar);
    let no_reason = EmergencyAckRequest {
        reason: "",
        ..req(7, 0o7700)
    };
    assert_eq!(refused(&mut t, no_reason), InhibitError::EmptyReason);
    let no_author = EmergencyAckRequest {
        author: "",
        ..req(7, 0o7700)
    };
    assert_eq!(refused(&mut t, no_author), InhibitError::EmptyAuthor);
    assert_eq!(emergency_acks_slice(&t).len(), 1);
}

// Derivation: the table holds EMERGENCY_ACK_CAP acknowledgments and refuses the next; a removal by
// id ends one and frees the room; a removal of an id that is not one is not found (and an id of
// another control is not touched), and ids are not reused while held.
// REQ: OA-CA-086
#[test]
fn the_table_is_bounded_and_a_removal_ends_the_named_acknowledgment() {
    let mut t = inhibits_new();
    let mut ids = Vec::new();
    for n in 0..EMERGENCY_ACK_CAP {
        ids.push(emergency_ack_create(&mut t, &req(1 + n as u32, 0o7600), 10 * S).unwrap());
        // Keep the event log from filling: the shell drains it each cycle.
        events_take(&mut t, &mut [EVENT_EMPTY_FOR_TEST; 8]);
    }
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len());
    assert_eq!(
        emergency_ack_create(&mut t, &req(999, 0o7600), 10 * S),
        Err(InhibitError::EmergencyAckFull)
    );
    assert_eq!(inhibit_remove(&mut t, ids[3], "P52", 11 * S), Ok(()));
    assert_eq!(emergency_acks_slice(&t).len(), EMERGENCY_ACK_CAP - 1);
    assert_eq!(
        inhibit_remove(&mut t, ids[3], "P52", 11 * S),
        Err(RemoveError::NotFound)
    );
    assert!(emergency_ack_create(&mut t, &req(999, 0o7600), 11 * S).is_ok());
}

// Derivation: the sweep ends an acknowledgment whose (address, code) the frame no longer lists as
// an emergency alert: the code left the emergency value, the code changed to another emergency, or
// the track dropped. It keeps one still listed, writes what ended for the audit chain and logs one
// event of kind AlertEnded; so the aircraft under another code, or returning later, is not silenced.
// REQ: OA-CA-086
#[test]
fn an_acknowledgment_ends_when_its_alert_is_gone_and_not_before() {
    let mut t = inhibits_new();
    let a = emergency_ack_create(&mut t, &req(1, 0o7700), 10 * S).unwrap();
    let b = emergency_ack_create(&mut t, &req(2, 0o7600), 10 * S).unwrap();
    let c = emergency_ack_create(&mut t, &req(3, 0o7500), 10 * S).unwrap();
    events_take(&mut t, &mut [EVENT_EMPTY_FOR_TEST; 8]);
    let mut out = ended();
    // All three alerts stand.
    let live = [(1, 0o7700), (2, 0o7600), (3, 0o7500)];
    assert_eq!(emergency_acks_sweep(&mut t, 20 * S, &live, &mut out), 0);
    // 1 changed its code, 2 is gone, 3 still stands.
    let live = [(1, 0o7500), (3, 0o7500)];
    assert_eq!(emergency_acks_sweep(&mut t, 21 * S, &live, &mut out), 2);
    assert_eq!(
        out[..2]
            .iter()
            .map(|e| (e.id, e.addr, e.code))
            .collect::<Vec<_>>(),
        [(a, 1, 0o7700), (b, 2, 0o7600)]
    );
    assert_eq!(text_of(&out[0].author), "P51");
    assert_eq!(emergency_acks_slice(&t).len(), 1);
    assert_eq!(emergency_acks_slice(&t)[0].id, c);
    let mut log = [EVENT_EMPTY_FOR_TEST; 8];
    let taken = events_take(&mut t, &mut log);
    assert_eq!(taken, 2);
    assert!(log[..2]
        .iter()
        .all(|e| e.kind == EventKind::AlertEnded && e.time_ns == 21 * S));
    // The aircraft under its new code is acknowledged afresh, not by the old acknowledgment.
    assert!(emergency_ack_create(&mut t, &req(1, 0o7500), 22 * S).is_ok());
    // A sweep with room for fewer ends than there are leaves the rest for the next.
    let mut one = [EMERGENCY_ACK_ENDED_EMPTY; 1];
    assert_eq!(emergency_acks_sweep(&mut t, 23 * S, &[], &mut one), 1);
    assert_eq!(emergency_acks_slice(&t).len(), 1);
    assert_eq!(emergency_acks_sweep(&mut t, 24 * S, &[], &mut one), 1);
    assert!(emergency_acks_slice(&t).is_empty());
}

const EVENT_EMPTY_FOR_TEST: Event = Event {
    time_ns: 0,
    id: 0,
    kind: EventKind::Created,
    subject: Subject::Net(NetId::ConflictAlert),
    by: [0; AUTHOR_BYTES],
};

// Derivation: the three events an emergency acknowledgment makes (its creation, its removal and the
// end the sweep finds) are about the emergency code, not about a net: a reader that picks the events
// of the conflict-alert net out of the log finds only an area inhibit's, whose events name that
// net. No event of an acknowledgment has a net at all.
// REQ: OA-CA-086
#[test]
fn an_emergency_acknowledgments_events_are_never_a_conflict_alerts() {
    let mut t = inhibits_new();
    let a = emergency_ack_create(&mut t, &req(1, 0o7700), 10 * S).unwrap();
    let cfg = InhibitConfig {
        max_duration_ns: [Some(3600 * S); oa_safety::net::NET_COUNT],
        max_start_ahead_ns: Some(3600 * S),
        max_extent_e7: Some(20_000_000),
        ..inhibit_config_none()
    };
    let square = [
        (419_000_000, -881_000_000),
        (421_000_000, -881_000_000),
        (421_000_000, -879_000_000),
        (419_000_000, -879_000_000),
    ];
    let area = inhibit_create(
        &mut t,
        &cfg,
        &InhibitRequest {
            net: NetId::ConflictAlert,
            vertices: &square,
            alt_low_ft: 1000,
            alt_high_ft: 5000,
            start_ns: 10 * S,
            end_ns: 20 * S,
            reason: "R",
            author: "P51",
        },
        10 * S,
    )
    .unwrap();
    inhibit_remove(&mut t, a, "P51", 12 * S).unwrap();
    let b = emergency_ack_create(&mut t, &req(2, 0o7600), 13 * S).unwrap();
    let mut out = [EMERGENCY_ACK_ENDED_EMPTY; 4];
    assert_eq!(emergency_acks_sweep(&mut t, 14 * S, &[], &mut out), 1);
    let mut log = [EVENT_EMPTY_FOR_TEST; 8];
    let taken = events_take(&mut t, &mut log);
    let events = &log[..taken];
    let mine: Vec<_> = events
        .iter()
        .filter(|e| e.subject == Subject::EmergencyCode)
        .map(|e| (e.id, e.kind))
        .collect();
    assert_eq!(
        mine,
        [
            (a, EventKind::Created),
            (a, EventKind::Removed),
            (b, EventKind::Created),
            (b, EventKind::AlertEnded)
        ]
    );
    let conflict: Vec<_> = events
        .iter()
        .filter(|e| e.subject.net() == Some(NetId::ConflictAlert))
        .map(|e| e.id)
        .collect();
    assert_eq!(
        conflict,
        [area],
        "only the area inhibit's event names the net"
    );
    assert!(events
        .iter()
        .filter(|e| e.subject == Subject::EmergencyCode)
        .all(|e| e.subject.net().is_none()));
}
