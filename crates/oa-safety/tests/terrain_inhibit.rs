//! The open-ended inhibitions of a net with no clock limit (row w4-27): one track for a named
//! case, an adapted volume by its id and the whole function. Every value is made up for the test.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_safety::geom::Vertex;
use oa_safety::inhibit::*;
use oa_safety::net::{net_status, state_table_new, NetId, NET_COUNT};

const S: i64 = 1_000_000_000;
const SQUARE: [Vertex; 4] = [
    (419_000_000, -881_000_000),
    (421_000_000, -881_000_000),
    (421_000_000, -879_000_000),
    (419_000_000, -879_000_000),
];
const INSIDE: (i32, i32) = (420_000_000, -880_000_000);

/// Terrain warning has no clock limit; conflict alert keeps a cap of an hour.
fn cfg() -> InhibitConfig {
    let mut c = inhibit_config_none();
    c.max_duration_ns = [Some(3600 * S); NET_COUNT];
    c.max_duration_ns[oa_safety::net::net_index(NetId::Msaw)] = Some(NO_DURATION_LIMIT);
    c
}

fn track_req<'a>(addr: u32, case: TrackCase) -> TrackInhibitRequest<'a> {
    TrackInhibitRequest {
        net: NetId::Msaw,
        addr,
        case,
        start_ns: 10 * S,
        reason: "VFR NO ALERTS",
        author: "P51",
    }
}

fn table_with_volumes() -> Box<InhibitTable> {
    let mut t = Box::new(inhibits_new());
    let v1 = AdaptedVolume::new(7, 0, 5000, &SQUARE).unwrap();
    let v2 = AdaptedVolume::new(9, 100, 3000, &SQUARE).unwrap();
    inhibits_set_volumes(&mut t, &[v1, v2]).unwrap();
    t
}

fn live(addr: u32, active: bool) -> TrackLive {
    TrackLive { addr, active }
}

fn sweep(t: &mut InhibitTable, now: i64, tracks: &[TrackLive]) -> Vec<TrackEnded> {
    let mut out = [TRACK_ENDED_EMPTY; TRACK_INHIBIT_CAP];
    let n = track_inhibits_sweep(t, now, tracks, &mut out);
    out[..n].to_vec()
}

// REQ: OA-MSAW-007
#[test]
fn a_track_inhibition_needs_a_net_with_no_clock_limit() {
    let mut t = inhibits_new();
    let r = TrackInhibitRequest {
        net: NetId::ConflictAlert,
        ..track_req(1, TrackCase::Vfr)
    };
    assert_eq!(
        track_inhibit_create(&mut t, &cfg(), &r, 10 * S),
        Err(InhibitError::NotOpenEnded)
    );
    assert_eq!(
        track_inhibit_create(
            &mut t,
            &inhibit_config_none(),
            &track_req(1, TrackCase::Vfr),
            10 * S
        ),
        Err(InhibitError::NoMaxConfigured)
    );
    assert!(track_inhibits_slice(&t).is_empty());
    let id = track_inhibit_create(&mut t, &cfg(), &track_req(1, TrackCase::Vfr), 10 * S).unwrap();
    assert_eq!(track_inhibits_slice(&t)[0].id, id);
    // One per track and net, not for address zero, not starting in the future.
    assert_eq!(
        track_inhibit_create(
            &mut t,
            &cfg(),
            &track_req(1, TrackCase::IfrCancelled),
            10 * S
        ),
        Err(InhibitError::TrackAlreadyInhibited)
    );
    assert_eq!(
        track_inhibit_create(&mut t, &cfg(), &track_req(0, TrackCase::Vfr), 10 * S),
        Err(InhibitError::BadTrackAddress)
    );
    assert_eq!(
        track_inhibit_create(&mut t, &cfg(), &track_req(2, TrackCase::Vfr), 10 * S - 1),
        Err(InhibitError::StartTooFar)
    );
}

// REQ: OA-MSAW-007
#[test]
fn the_cases_of_a_track_inhibition_are_a_closed_list() {
    for c in [
        TrackCase::Vfr,
        TrackCase::IfrCancelled,
        TrackCase::BelowMinKnown,
    ] {
        assert_eq!(TrackCase::parse(c.word()), Some(c));
    }
    for other in ["", "vfr", "VFR ", "NUISANCE", "PILOT_REQUEST", "ALL"] {
        assert_eq!(TrackCase::parse(other), None, "{other:?}");
    }
}

// REQ: OA-MSAW-007
#[test]
fn a_track_inhibition_has_no_end_time_and_is_in_force_from_its_start() {
    let mut t = inhibits_new();
    track_inhibit_create(&mut t, &cfg(), &track_req(1, TrackCase::Vfr), 10 * S).unwrap();
    // The suppression starts at the start instant and does not end by the clock.
    for (now, hidden) in [(10 * S - 1, false), (10 * S, true), (i64::MAX - 1, true)] {
        let s = inhibit_suppress_track(&mut t, NetId::Msaw, 1, 0, 0, Some(1000), now);
        assert_eq!(s.count, u32::from(hidden), "t = {now}");
    }
    let states = state_table_new(10 * S, 2 * S).unwrap();
    assert_eq!(
        net_status(&states, &t, NetId::Msaw, 11 * S).inhibitions,
        1,
        "the net reads as having an inhibition in force"
    );
    assert_eq!(inhibits_in_force(&t, NetId::Msaw, 10 * S - 1), 0);
}

// REQ: OA-MSAW-007
#[test]
fn a_track_drop_ends_exactly_that_inhibition() {
    let mut t = inhibits_new();
    let a = track_inhibit_create(&mut t, &cfg(), &track_req(1, TrackCase::Vfr), 10 * S).unwrap();
    let b = track_inhibit_create(&mut t, &cfg(), &track_req(2, TrackCase::Vfr), 10 * S).unwrap();
    // Both tracks held: nothing ends.
    assert!(sweep(&mut t, 11 * S, &[live(1, true), live(2, true)]).is_empty());
    // Track 1 is not held now: exactly its inhibition ends, with a TrackDropped event.
    let ended = sweep(&mut t, 12 * S, &[live(2, true)]);
    assert_eq!(ended.len(), 1);
    assert_eq!((ended[0].id, ended[0].addr), (a, 1));
    assert_eq!(ended[0].why, EventKind::TrackDropped);
    assert_eq!(text_of(&ended[0].author), "P51");
    assert_eq!(track_inhibits_slice(&t).len(), 1);
    assert_eq!(track_inhibits_slice(&t)[0].id, b);
    assert_eq!(
        track_inhibit_ends(&t),
        TrackEnds {
            dropped: 1,
            status_ended: 0
        }
    );
    let mut ev = [EVENT_ZERO; EVENT_CAP];
    let n = events_take(&mut t, &mut ev);
    let last = ev[n - 1];
    assert_eq!(
        (last.id, last.kind, last.time_ns),
        (a, EventKind::TrackDropped, 12 * S)
    );
    // It hides nothing now; the other track still is hidden.
    assert_eq!(
        inhibit_suppress_track(&mut t, NetId::Msaw, 1, 0, 0, Some(1), 13 * S).count,
        0
    );
    assert_eq!(
        inhibit_suppress_track(&mut t, NetId::Msaw, 2, 0, 0, Some(1), 13 * S).count,
        1
    );
}

const EVENT_ZERO: Event = Event {
    time_ns: 0,
    id: 0,
    kind: EventKind::Created,
    subject: Subject::Net(NetId::ConflictAlert),
    by: [0; AUTHOR_BYTES],
};

// REQ: OA-MSAW-007
#[test]
fn a_status_end_ends_exactly_that_inhibition_after_the_status_was_seen_active() {
    let mut t = inhibits_new();
    let a = track_inhibit_create(&mut t, &cfg(), &track_req(1, TrackCase::Vfr), 10 * S).unwrap();
    let b = track_inhibit_create(&mut t, &cfg(), &track_req(2, TrackCase::Vfr), 10 * S).unwrap();
    assert!(sweep(&mut t, 11 * S, &[live(1, true), live(2, true)]).is_empty());
    // Flight 1's status ends; flight 2 stays active.
    let ended = sweep(&mut t, 12 * S, &[live(1, false), live(2, true)]);
    assert_eq!(ended.len(), 1);
    assert_eq!((ended[0].id, ended[0].why), (a, EventKind::StatusEnded));
    assert_eq!(track_inhibits_slice(&t)[0].id, b);
    assert_eq!(
        track_inhibit_ends(&t),
        TrackEnds {
            dropped: 0,
            status_ended: 1
        }
    );
}

// REQ: OA-MSAW-007
#[test]
fn a_flight_never_seen_active_keeps_its_inhibition_until_its_track_drops() {
    let mut t = inhibits_new();
    let id = track_inhibit_create(
        &mut t,
        &cfg(),
        &track_req(1, TrackCase::IfrCancelled),
        10 * S,
    )
    .unwrap();
    // The clearance was cancelled before the inhibition: an inactive status is not an end.
    assert!(sweep(&mut t, 11 * S, &[live(1, false)]).is_empty());
    assert!(sweep(&mut t, 12 * S, &[live(1, false)]).is_empty());
    let ended = sweep(&mut t, 13 * S, &[]);
    assert_eq!((ended[0].id, ended[0].why), (id, EventKind::TrackDropped));
}

// REQ: OA-MSAW-007
#[test]
fn a_dropped_track_ends_its_inhibition_in_that_sweep_even_with_the_event_log_full() {
    let mut t = inhibits_new();
    let id = track_inhibit_create(&mut t, &cfg(), &track_req(1, TrackCase::Vfr), 10 * S).unwrap();
    // Fill the event log with other inhibits made and removed, until it refuses the next one.
    let mut n = 0u32;
    while let Ok(other) =
        track_inhibit_create(&mut t, &cfg(), &track_req(1000 + n, TrackCase::Vfr), 10 * S)
    {
        n += 1;
        if inhibit_remove(&mut t, other, "author", 10 * S).is_err() {
            break;
        }
        assert!(n < 10_000, "the log fills");
    }
    let before = events_overflow(&t);
    let ended = sweep(&mut t, 11 * S, &[]);
    // The inhibit the full log refused to remove has no track either, so it ends with the first.
    assert!(
        ended.len() <= 2 && ended.iter().any(|e| e.id == id),
        "ended in that sweep"
    );
    assert!(track_inhibits_slice(&t).is_empty());
    assert!(
        events_overflow(&t) == before + u64::try_from(ended.len()).unwrap(),
        "the end the full log could not hold is counted"
    );
}

// REQ: OA-MSAW-007
#[test]
fn a_sweep_that_cannot_log_an_end_leaves_the_inhibition_for_a_later_one() {
    let mut t = inhibits_new();
    let id = track_inhibit_create(&mut t, &cfg(), &track_req(1, TrackCase::Vfr), 10 * S).unwrap();
    // No room in the output: nothing ended, nothing lost.
    let mut none: [TrackEnded; 0] = [];
    assert_eq!(track_inhibits_sweep(&mut t, 11 * S, &[], &mut none), 0);
    assert_eq!(track_inhibits_slice(&t).len(), 1);
    let ended = sweep(&mut t, 12 * S, &[]);
    assert_eq!(ended[0].id, id);
}

// REQ: OA-MSAW-007
#[test]
fn a_track_inhibition_can_be_removed_at_any_time_by_its_id() {
    let mut t = inhibits_new();
    let id = track_inhibit_create(&mut t, &cfg(), &track_req(1, TrackCase::Vfr), 10 * S).unwrap();
    assert_eq!(
        inhibit_remove(&mut t, id + 1, "P52", 11 * S),
        Err(RemoveError::NotFound)
    );
    assert_eq!(inhibit_remove(&mut t, id, "P52", 11 * S), Ok(()));
    assert!(track_inhibits_slice(&t).is_empty());
    assert_eq!(
        inhibit_suppress_track(&mut t, NetId::Msaw, 1, 0, 0, Some(1), 12 * S).count,
        0
    );
    assert_eq!(
        inhibit_remove(&mut t, id, "P52", 11 * S),
        Err(RemoveError::NotFound)
    );
    let mut ev = [EVENT_ZERO; EVENT_CAP];
    let n = events_take(&mut t, &mut ev);
    assert_eq!(ev[n - 1].kind, EventKind::Removed);
    assert_eq!(text_of(&ev[n - 1].by), "P52");
}

// REQ: OA-MSAW-007
#[test]
fn an_inhibited_track_is_suppressed_and_recorded_with_its_address() {
    let mut t = inhibits_new();
    let id = track_inhibit_create(&mut t, &cfg(), &track_req(5, TrackCase::Vfr), 10 * S).unwrap();
    let s = inhibit_suppress_track(&mut t, NetId::Msaw, 5, INSIDE.0, INSIDE.1, None, 11 * S);
    assert_eq!((s.count, s.ids[0]), (1, id));
    let other = inhibit_suppress_track(&mut t, NetId::Msaw, 6, INSIDE.0, INSIDE.1, None, 11 * S);
    assert_eq!(other.count, 0);
    // Another net's alert for the same track is not hidden.
    let ca = inhibit_suppress_track(
        &mut t,
        NetId::ConflictAlert,
        5,
        INSIDE.0,
        INSIDE.1,
        None,
        11 * S,
    );
    assert_eq!(ca.count, 0);
    let log = suppressed_log(&t);
    assert_eq!(log.len(), 1);
    assert_eq!(
        (log[0].inhibition_id, log[0].addr_a, log[0].source),
        (id, 5, 3)
    );
}

// REQ: OA-MSAW-007
#[test]
fn an_adapted_volume_is_inhibited_by_its_id_and_an_unknown_id_is_refused() {
    let mut t = table_with_volumes();
    assert_eq!(volumes_slice(&t).len(), 2);
    let before = inhibits_refused_invalid(&t);
    assert_eq!(
        volume_inhibit_create(&mut t, &cfg(), NetId::Msaw, 8, ("RANGE", "P51"), 10 * S),
        Err(InhibitError::UnknownVolume)
    );
    assert_eq!(
        inhibits_refused_invalid(&t),
        before + 1,
        "a refusal is counted"
    );
    assert!(inhibits_slice(&t).is_empty());
    let id =
        volume_inhibit_create(&mut t, &cfg(), NetId::Msaw, 7, ("RANGE", "P51"), 10 * S).unwrap();
    let i = inhibits_slice(&t)[0];
    assert_eq!((i.id, i.volume, i.end_ns), (id, 7, OPEN_END));
    assert!(is_open_ended(&i));
    assert_eq!((i.alt_low_ft, i.alt_high_ft), (0, 5000));
    // It hides in its band and polygon, from its start, with no end.
    for (now, alt, hidden) in [
        (10 * S - 1, 1000, false),
        (10 * S, 1000, true),
        (i64::MAX - 1, 5000, true),
        (11 * S, 5001, false),
    ] {
        let s = inhibit_suppress(&mut t, NetId::Msaw, INSIDE.0, INSIDE.1, Some(alt), now);
        assert_eq!(s.count, u32::from(hidden), "t={now} alt={alt}");
    }
    // Once is enough; the other volume is a separate inhibition.
    assert_eq!(
        volume_inhibit_create(&mut t, &cfg(), NetId::Msaw, 7, ("RANGE", "P51"), 11 * S),
        Err(InhibitError::VolumeAlreadyInhibited)
    );
    volume_inhibit_create(&mut t, &cfg(), NetId::Msaw, 9, ("RANGE", "P51"), 11 * S).unwrap();
    // Removal ends it and the volume can be inhibited again.
    assert_eq!(inhibit_remove(&mut t, id, "P52", 12 * S), Ok(()));
    volume_inhibit_create(&mut t, &cfg(), NetId::Msaw, 7, ("RANGE", "P51"), 13 * S).unwrap();
}

// REQ: OA-MSAW-007
#[test]
fn a_volume_inhibition_needs_a_net_with_no_clock_limit() {
    let mut t = table_with_volumes();
    assert_eq!(
        volume_inhibit_create(&mut t, &cfg(), NetId::ConflictAlert, 7, ("X", "P1"), S),
        Err(InhibitError::NotOpenEnded)
    );
    assert_eq!(
        volume_inhibit_create(
            &mut t,
            &inhibit_config_none(),
            NetId::Msaw,
            7,
            ("X", "P1"),
            S
        ),
        Err(InhibitError::NoMaxConfigured)
    );
    assert_eq!(
        volume_inhibit_create(&mut t, &cfg(), NetId::Msaw, 7, ("", "P1"), S),
        Err(InhibitError::EmptyReason)
    );
    assert_eq!(
        volume_inhibit_create(&mut t, &cfg(), NetId::Msaw, 7, ("X", ""), S),
        Err(InhibitError::EmptyAuthor)
    );
}

// REQ: OA-MSAW-007
#[test]
fn the_volumes_are_taken_once_and_whole() {
    let v = |id| AdaptedVolume::new(id, 0, 1, &SQUARE).unwrap();
    let mut t = inhibits_new();
    assert_eq!(
        inhibits_set_volumes(&mut t, &[v(1), v(2), v(1)]),
        Err(VolumeError::RepeatedId(1))
    );
    assert!(volumes_slice(&t).is_empty());
    let many: Vec<AdaptedVolume> = (1..=u32::try_from(MAX_ADAPTED_VOLUMES).unwrap() + 1)
        .map(v)
        .collect();
    assert_eq!(
        inhibits_set_volumes(&mut t, &many),
        Err(VolumeError::TooMany)
    );
    assert_eq!(
        inhibits_set_volumes(&mut t, &many[..MAX_ADAPTED_VOLUMES]),
        Ok(())
    );
    assert_eq!(
        inhibits_set_volumes(&mut t, &[v(99)]),
        Err(VolumeError::AlreadySet)
    );
    assert_eq!(
        AdaptedVolume::new(0, 0, 1, &SQUARE),
        Err(VolumeError::ZeroId)
    );
    assert_eq!(
        AdaptedVolume::new(1, 2, 1, &SQUARE),
        Err(VolumeError::BadBand)
    );
    assert!(matches!(
        AdaptedVolume::new(1, 0, 1, &SQUARE[..2]),
        Err(VolumeError::BadPolygon(_))
    ));
}

// REQ: OA-MSAW-007
#[test]
fn a_whole_function_inhibition_hides_every_alert_of_its_net_until_removed() {
    let mut t = inhibits_new();
    let id = function_inhibit_create(&mut t, &cfg(), NetId::Msaw, ("RADAR OUTAGE", "P53"), 10 * S)
        .unwrap();
    assert_eq!(function_inhibits_slice(&t).count(), 1);
    for (addr, alt, now, hidden) in [
        (1, Some(100), 10 * S, true),
        (2, None, 11 * S, true),
        (3, Some(99_000), i64::MAX - 1, true),
        (4, Some(100), 10 * S - 1, false),
    ] {
        let s = inhibit_suppress_track(&mut t, NetId::Msaw, addr, 0, 0, alt, now);
        assert_eq!(s.count, u32::from(hidden), "addr {addr}");
    }
    // Another net is untouched, and a second inhibition of the net is refused.
    assert_eq!(
        inhibit_suppress_track(&mut t, NetId::ConflictAlert, 1, 0, 0, Some(1), 11 * S).count,
        0
    );
    assert_eq!(
        function_inhibit_create(&mut t, &cfg(), NetId::Msaw, ("AGAIN", "P53"), 11 * S),
        Err(InhibitError::FunctionAlreadyInhibited)
    );
    assert_eq!(
        function_inhibit_create(&mut t, &cfg(), NetId::ConflictAlert, ("X", "P53"), 11 * S),
        Err(InhibitError::NotOpenEnded)
    );
    let states = state_table_new(10 * S, 2 * S).unwrap();
    assert_eq!(net_status(&states, &t, NetId::Msaw, 11 * S).inhibitions, 1);
    assert_eq!(inhibit_remove(&mut t, id, "P53", 12 * S), Ok(()));
    assert_eq!(function_inhibits_slice(&t).count(), 0);
    assert_eq!(
        inhibit_suppress_track(&mut t, NetId::Msaw, 1, 0, 0, Some(1), 13 * S).count,
        0
    );
    let log = suppressed_log(&t);
    assert!(log.iter().all(|e| e.source == 4 && e.inhibition_id == id));
}

// REQ: OA-SAF-011
#[test]
fn identifiers_are_shared_by_every_kind_of_inhibition() {
    let mut t = table_with_volumes();
    let a = track_inhibit_create(&mut t, &cfg(), &track_req(1, TrackCase::Vfr), 10 * S).unwrap();
    let b = volume_inhibit_create(&mut t, &cfg(), NetId::Msaw, 7, ("X", "P1"), 10 * S).unwrap();
    let c = function_inhibit_create(&mut t, &cfg(), NetId::Msaw, ("X", "P1"), 10 * S).unwrap();
    assert!(a != b && b != c && a != c);
}

/// Two nets with no clock limit: terrain warning and conflict alert.
fn cfg_two() -> InhibitConfig {
    let mut c = cfg();
    c.max_duration_ns[oa_safety::net::net_index(NetId::ConflictAlert)] = Some(NO_DURATION_LIMIT);
    c.max_start_ahead_ns = Some(0);
    c.max_extent_e7 = Some(20_000_000);
    c
}

/// An area inhibition of terrain warning over the square, with an end.
fn area(t: &mut InhibitTable) -> Result<u32, InhibitError> {
    let r = InhibitRequest {
        net: NetId::Msaw,
        vertices: &SQUARE,
        alt_low_ft: 0,
        alt_high_ft: 5000,
        start_ns: 10 * S,
        end_ns: 20 * S,
        reason: "RANGE",
        author: "P51",
    };
    inhibit_create(t, &cfg_two(), &r, 10 * S)
}

/// Makes and removes acknowledgments until the event log is exactly full.
fn fill_events(t: &mut InhibitTable) {
    let r = |addr| EmergencyAckRequest {
        addr,
        code: 0o7700,
        start_ns: 10 * S,
        reason: "SEEN",
        author: "P51",
    };
    while events_len(t) < EVENT_CAP {
        let id = emergency_ack_create(t, &r(0xAAAAAA), 10 * S).unwrap();
        if events_len(t) < EVENT_CAP {
            inhibit_remove(t, id, "P51", 10 * S).unwrap();
        }
    }
}

// Derivation: the number of a case is the one a log holds, so it reads back as the same case, and
// a number that names none is refused.
// REQ: OA-MSAW-007
#[test]
fn the_number_of_a_case_reads_back_as_the_case_and_no_other_number_is_one() {
    for (c, n) in [
        (TrackCase::Vfr, 1),
        (TrackCase::IfrCancelled, 2),
        (TrackCase::BelowMinKnown, 3),
    ] {
        assert_eq!(c.tag(), n);
        assert_eq!(TrackCase::from_tag(n), Some(c));
    }
    for n in [0, 4, u8::MAX] {
        assert_eq!(TrackCase::from_tag(n), None);
    }
}

// Derivation: one track, one volume and the function are each inhibited on two nets; each net counts
// its own only, from the start and not a nanosecond before.
// REQ: OA-MSAW-007
#[test]
fn an_open_ended_inhibition_counts_on_its_own_net_only() {
    let mut t = table_with_volumes();
    let c = cfg_two();
    let mut track = track_req(1, TrackCase::Vfr);
    for net in [NetId::Msaw, NetId::ConflictAlert] {
        track.net = net;
        track_inhibit_create(&mut t, &c, &track, 10 * S).unwrap();
        volume_inhibit_create(&mut t, &c, net, 7, ("RANGE", "P51"), 10 * S).unwrap();
        function_inhibit_create(&mut t, &c, net, ("OUTAGE", "P51"), 10 * S).unwrap();
        assert_eq!(inhibits_in_force(&t, net, 10 * S), 3);
        assert_eq!(inhibits_in_force(&t, net, 10 * S - 1), 0);
    }
    assert_eq!(inhibits_in_force(&t, NetId::Msaw, 10 * S), 3);
}

// Derivation: the per-track table holds TRACK_INHIBIT_CAP and the area table INHIBIT_CAP; the next
// track and the next volume are refused and counted, and what the tables hold stays.
// REQ: OA-MSAW-007
#[test]
fn a_track_or_a_volume_past_its_table_is_refused_and_counted() {
    let mut t = table_with_volumes();
    for k in 0..TRACK_INHIBIT_CAP as u32 {
        track_inhibit_create(&mut t, &cfg(), &track_req(1 + k, TrackCase::Vfr), 10 * S).unwrap();
    }
    assert_eq!(
        track_inhibit_create(&mut t, &cfg(), &track_req(999, TrackCase::Vfr), 10 * S),
        Err(InhibitError::TrackTableFull)
    );
    assert_eq!(track_inhibits_slice(&t).len(), TRACK_INHIBIT_CAP);
    for _ in 0..INHIBIT_CAP {
        area(&mut t).unwrap();
    }
    assert_eq!(
        volume_inhibit_create(&mut t, &cfg(), NetId::Msaw, 7, ("RANGE", "P51"), 10 * S),
        Err(InhibitError::TableFull)
    );
    assert_eq!(inhibits_slice(&t).len(), INHIBIT_CAP);
    assert_eq!(inhibits_refused_full(&t), 2);
    // The areas fill the list of ids; the track's inhibition still hides and is still logged.
    let s = inhibit_suppress_track(
        &mut t,
        NetId::Msaw,
        1,
        INSIDE.0,
        INSIDE.1,
        Some(1000),
        11 * S,
    );
    assert_eq!(s.count as usize, INHIBIT_CAP);
    let last = suppressed_log(&t)[INHIBIT_CAP];
    assert_eq!((last.source, last.addr_a), (3, 1));
}

// Derivation: with the event log full nothing that needs a record is made or removed: each is
// refused, the four makings are counted, and what the table held stays in force.
// REQ: OA-SAF-013, OA-MSAW-007, OA-CA-086
#[test]
fn a_full_event_log_refuses_every_open_ended_control_and_its_removal() {
    let mut t = table_with_volumes();
    let function =
        function_inhibit_create(&mut t, &cfg_two(), NetId::Msaw, ("OUTAGE", "P51"), 10 * S)
            .unwrap();
    fill_events(&mut t);
    let ack = emergency_acks_slice(&t).first().map(|a| a.id);
    let full = Err(InhibitError::EventLogFull);
    assert_eq!(
        track_inhibit_create(&mut t, &cfg(), &track_req(1, TrackCase::Vfr), 10 * S),
        full
    );
    assert_eq!(
        volume_inhibit_create(&mut t, &cfg(), NetId::Msaw, 7, ("RANGE", "P51"), 10 * S),
        full
    );
    assert_eq!(
        function_inhibit_create(
            &mut t,
            &cfg_two(),
            NetId::ConflictAlert,
            ("OUTAGE", "P51"),
            10 * S
        ),
        full
    );
    let other = EmergencyAckRequest {
        addr: 0xBBBBBB,
        code: 0o7700,
        start_ns: 10 * S,
        reason: "SEEN",
        author: "P51",
    };
    assert_eq!(emergency_ack_create(&mut t, &other, 10 * S), full);
    assert_eq!(inhibits_refused_event_full(&t), 4);
    assert_eq!(
        inhibit_remove(&mut t, function, "P51", 11 * S),
        Err(RemoveError::EventLogFull)
    );
    assert_eq!(function_inhibits_slice(&t).count(), 1);
    assert_eq!(
        inhibit_remove(&mut t, 9_999, "P51", 11 * S),
        Err(RemoveError::NotFound)
    );
    // One event was the function's, so the filling ends with an acknowledgment made.
    let ack = ack.unwrap();
    assert_eq!(
        inhibit_remove(&mut t, ack, "P51", 11 * S),
        Err(RemoveError::EventLogFull)
    );
    assert_eq!(emergency_acks_slice(&t).len(), 1);
    assert_eq!(events_overflow(&t), 0);
}

// REQ: OA-MSAW-007
#[test]
fn a_volume_with_no_id_is_refused_with_its_whole_list() {
    let mut t = inhibits_new();
    let good = AdaptedVolume::new(7, 0, 5000, &SQUARE).unwrap();
    let nameless = AdaptedVolume { id: 0, ..good };
    assert_eq!(
        inhibits_set_volumes(&mut t, &[good, nameless]),
        Err(VolumeError::ZeroId)
    );
    assert!(volumes_slice(&t).is_empty());
}
