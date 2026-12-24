#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

const S: i64 = 1_000_000_000;
const SQUARE: [Vertex; 4] = [
    (419_000_000, -881_000_000),
    (421_000_000, -881_000_000),
    (421_000_000, -879_000_000),
    (419_000_000, -879_000_000),
];

fn config() -> InhibitConfig {
    let mut max_duration_ns = [Some(3600 * S); NET_COUNT];
    // Terrain warnings may be inhibited for one track, and a whole net, only with no limit.
    max_duration_ns[NetId::Msaw as usize] = Some(NO_DURATION_LIMIT);
    max_duration_ns[NetId::AreaProximity as usize] = Some(NO_DURATION_LIMIT);
    InhibitConfig {
        max_duration_ns,
        max_start_ahead_ns: Some(3600 * S),
        max_extent_e7: Some(20_000_000),
        max_alert_suppression_ns: Some(3600 * S),
        allow_military_group_suppression: true,
    }
}

fn text() -> AlertControlText<'static> {
    AlertControlText {
        reason: "COORDINATED",
        author: "SUP A",
    }
}

fn bytes(t: &InhibitTable) -> Vec<u8> {
    let mut enc = Enc::new();
    inhibit_table_encode(t, &mut enc);
    enc.bytes
}

// The tables are boxed: several of them are too large for a test thread's stack.
fn read(bytes: &[u8]) -> Result<Box<InhibitTable>, CodecError> {
    let mut table = Box::new(inhibits_new());
    let mut dec = Dec::new(bytes);
    inhibit_table_decode(&mut table, &mut dec)?;
    dec.finish()?;
    Ok(table)
}

/// A table with one of everything held: inhibitions standing and due to end, controls, a
/// track inhibition, an acknowledged emergency, a whole-function inhibition and a logged
/// suppression.
fn busy() -> Box<InhibitTable> {
    let mut t = Box::new(inhibits_new());
    let cfg = config();
    let volume = AdaptedVolume::new(5, 0, 9000, &SQUARE).unwrap();
    inhibits_set_volumes(&mut t, &[volume]).unwrap();
    for end_ns in [130 * S, 3000 * S] {
        let area = InhibitRequest {
            net: NetId::Msaw,
            vertices: &SQUARE,
            alt_low_ft: 1000,
            alt_high_ft: 5000,
            start_ns: 100 * S,
            end_ns,
            reason: "RANGE 3 TEST FIRING",
            author: "SUP J SMITH",
        };
        inhibit_create(&mut t, &cfg, &area, 100 * S).unwrap();
    }
    for (end_ns, addr_b) in [(120 * S, 22), (900 * S, 33)] {
        let pair = PairSuppressRequest {
            addr_a: 11,
            addr_b,
            alert_start_ns: 90 * S,
            start_ns: 100 * S,
            end_ns,
            text: text(),
        };
        pair_suppress_create(&mut t, &cfg, &pair, 100 * S).unwrap();
    }
    let group = GroupSuppressRequest {
        members: &[44, 55, 66],
        start_ns: 100 * S,
        end_ns: 140 * S,
        purpose: GroupSuppressPurpose::MilitarySpecialOperation,
        text: text(),
    };
    group_suppress_create(&mut t, &cfg, &group, 100 * S).unwrap();
    let track = TrackInhibitRequest {
        net: NetId::Msaw,
        addr: 77,
        case: TrackCase::Vfr,
        start_ns: 100 * S,
        reason: "PILOT DECLINES",
        author: "R SIDE",
    };
    track_inhibit_create(&mut t, &cfg, &track, 100 * S).unwrap();
    let ack = EmergencyAckRequest {
        addr: 88,
        code: 0o7700,
        start_ns: 100 * S,
        reason: "HEARD",
        author: "R SIDE",
    };
    emergency_ack_create(&mut t, &ack, 100 * S).unwrap();
    let who = ("MAINT", "SUP A");
    function_inhibit_create(&mut t, &cfg, NetId::AreaProximity, who, 100 * S).unwrap();
    inhibit_suppress(
        &mut t,
        NetId::Msaw,
        420_000_000,
        -880_000_000,
        Some(2000),
        101 * S,
    );
    assert!(!suppressed_log(&t).is_empty());
    t
}

/// Everything the table answers and changes in one cycle at `second`.
fn step(t: &mut InhibitTable, second: i64) -> impl PartialEq + core::fmt::Debug {
    let now = second * S;
    let hidden = inhibit_suppress_track(
        t,
        NetId::Msaw,
        77,
        420_000_000,
        -880_000_000,
        Some(2000),
        now,
    );
    let expired = (inhibit_expire(t, now), alert_control_expire(t, now));
    let mut ended = [TRACK_ENDED_EMPTY; 4];
    let live = [TrackLive {
        addr: 77,
        active: second < 140,
    }];
    let tracks = track_inhibits_sweep(t, now, &live, &mut ended);
    let mut acks = [EMERGENCY_ACK_ENDED_EMPTY; 4];
    let code = if second < 150 { 0o7700 } else { 0o7600 };
    let ack = emergency_acks_sweep(t, now, &[(88, code)], &mut acks);
    let mut events = [EVENT_EMPTY; 4];
    let taken = if second % 9 == 0 {
        events_take(t, &mut events)
    } else {
        0
    };
    (
        hidden,
        expired,
        (tracks, ended, ack, acks, taken, events),
        (
            alert_controls_in_force(t, now),
            inhibits_in_force(t, NetId::Msaw, now),
        ),
    )
}

// REQ: OA-REG-153
#[test]
fn an_inhibition_table_read_back_goes_on_as_the_one_written() {
    let mut live = busy();
    let written = bytes(&live);
    let mut back = read(&written).unwrap();
    assert_eq!(bytes(&back), written);
    for second in 102..162 {
        assert_eq!(step(&mut back, second), step(&mut live, second), "{second}");
    }
    // Some of each ended on the way, and the second area inhibition still stands.
    assert_eq!(inhibits_slice(&live).len(), 1);
    assert_eq!(pair_suppressions(&live).len(), 1);
    assert!(group_suppressions(&live).is_empty());
    assert!(emergency_acks_slice(&live).is_empty());
    assert!(track_inhibits_slice(&live).is_empty());
    assert_eq!(bytes(&back), bytes(&live));
}

// REQ: OA-REG-153
#[test]
fn bad_inhibition_table_bytes_are_refused_by_name() {
    // An empty table holds eight lengths and its counters; the places below follow from that.
    let empty = bytes(&inhibits_new());
    for (at, field) in [
        (0, "inhibits.items"),
        (12, "inhibits.events"),
        (28, "inhibits.suppressed"),
        (76, "inhibits.pair_controls"),
        (84, "inhibits.group_controls"),
        (92, "inhibits.tracks"),
        (116, "inhibits.emergency_acks"),
        (124, "inhibits.volumes"),
    ] {
        let mut bad = empty.clone();
        // The second byte: a length of 65,280 and more, past every list.
        bad[at + 1] = 0xff;
        assert_eq!(read(&bad).err(), Some(CodecError::BadValue(field)));
    }
    // One row in one list: its bytes start after the length.
    let one = |change: &dyn Fn(&mut InhibitTable), at: usize, value: u8| {
        let mut t = inhibits_new();
        change(&mut t);
        let mut bad = bytes(&t);
        bad[at] = value;
        read(&bad).err()
    };
    let area: &dyn Fn(&mut InhibitTable) = &|t| t.len = 1;
    assert_eq!(
        one(area, 292, 33),
        Some(CodecError::BadValue("inhibits.polygon"))
    );
    assert_eq!(
        one(area, 349, 9),
        Some(CodecError::UnknownTag("inhibits.net", 9))
    );
    let event: &dyn Fn(&mut InhibitTable) = &|t| t.events_len = 1;
    assert_eq!(
        one(event, 32, 9),
        Some(CodecError::UnknownTag("inhibits.event_kind", 9))
    );
    assert_eq!(
        one(event, 33, 9),
        Some(CodecError::UnknownTag("inhibits.subject", 9))
    );
    let group: &dyn Fn(&mut InhibitTable) = &|t| t.group_controls_len = 1;
    assert_eq!(
        one(group, 112, 65),
        Some(CodecError::BadValue("inhibits.member_count"))
    );
    let track: &dyn Fn(&mut InhibitTable) = &|t| t.tracks_len = 1;
    assert_eq!(
        one(track, 173, 9),
        Some(CodecError::UnknownTag("inhibits.case", 9))
    );
    assert_eq!(
        read(&empty[..empty.len() - 1]).err(),
        Some(CodecError::Truncated)
    );
}

// REQ: OA-REG-153
#[test]
fn an_event_of_every_kind_is_read_back_as_written() {
    for kind in [
        EventKind::Created,
        EventKind::Expired,
        EventKind::Removed,
        EventKind::TrackDropped,
        EventKind::StatusEnded,
        EventKind::AlertEnded,
    ] {
        let event = Event {
            time_ns: 7 * S,
            id: 3,
            kind,
            subject: Subject::Net(NetId::Msaw),
            by: [b'A'; AUTHOR_BYTES],
        };
        let mut enc = Enc::new();
        event_encode(&event, &mut enc);
        assert_eq!(event_decode(&mut Dec::new(&enc.bytes)), Ok(event));
    }
}

// REQ: OA-REG-153
#[test]
fn the_records_of_ended_controls_are_read_back_as_written() {
    let track = TrackEnded {
        id: 3,
        addr: 0xABC123,
        net: NetId::Msaw,
        case: TrackCase::from_tag(1).unwrap(),
        author: [b'A'; AUTHOR_BYTES],
        why: EventKind::TrackDropped,
    };
    let mut enc = Enc::new();
    track_ended_encode(&track, &mut enc);
    assert_eq!(track_ended_decode(&mut Dec::new(&enc.bytes)), Ok(track));
    let ack = EmergencyAckEnded {
        id: 4,
        addr: 0xABC123,
        code: 0o7700,
        author: [b'B'; AUTHOR_BYTES],
        start_ns: 5 * S,
    };
    let mut enc = Enc::new();
    emergency_ack_ended_encode(&ack, &mut enc);
    assert_eq!(
        emergency_ack_ended_decode(&mut Dec::new(&enc.bytes)),
        Ok(ack)
    );
}

// REQ: OA-REG-153
#[test]
fn each_case_of_a_track_is_read_back_from_its_word_and_from_its_number() {
    for (case, word) in [
        (TrackCase::Vfr, "VFR"),
        (TrackCase::IfrCancelled, "IFR_CANCELLED"),
        (TrackCase::BelowMinKnown, "BELOW_MIN_KNOWN"),
    ] {
        assert_eq!(case.word(), word);
        assert_eq!(TrackCase::parse(word), Some(case));
        assert_eq!(TrackCase::from_tag(case.tag()), Some(case));
    }
    assert_eq!(TrackCase::parse("vfr"), None);
    assert_eq!(TrackCase::from_tag(0), None);
}
